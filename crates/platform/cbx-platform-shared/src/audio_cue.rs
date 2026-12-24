//! Pure-safe, zero-dependency in-memory RIFF/WAVE acoustic cue synthesizer and burst throttle.
//!
//! Synthesizes crisp, Paste-inspired 44.1 kHz 16-bit mono PCM sound cues (lazily initialized on
//! first playback via [`OnceLock`] so default silent installations allocate zero audio buffers).
//! Prepends a sub-audible `-84 dBFS` wakeup dither pilot so aggressive power-managed Windows
//! audio codecs (Intel Smart Sound Technology, HDMI, Bluetooth A2DP) exit D3 idle sleep before
//! the audible note onset, and enforces a lock-free `75ms` inter-cue cooldown.

use std::f32::consts::TAU;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use cbx_domain::SoundCue;

/// Standard CD-grade PCM sample rate (`44,100 Hz`) supported universally by WinMM, AppKit, and PipeWire/ALSA.
pub const AUDIO_CUE_SAMPLE_RATE_HZ: u32 = 44_100;
/// Minimum elapsed wall-clock milliseconds required between consecutive acoustic cue dispatches.
pub const AUDIO_CUE_COOLDOWN_MS: u64 = 75;
/// Sub-audible wakeup pilot duration (`45ms`) preventing hardware silence detectors from clipping note attack.
pub const AUDIO_CUE_WAKEUP_PILOT_MS: u32 = 45;

const WAV_HEADER_BYTES: usize = 44;
const TAIL_GUARD_MS: u32 = 20;

/// Lock-free monotonic cooldown gate coalescing rapid consecutive sound cue requests.
#[derive(Debug, Default)]
pub struct AudioCueThrottle {
    last_emit_ms: AtomicU64,
}

impl AudioCueThrottle {
    pub const fn new() -> Self {
        Self {
            last_emit_ms: AtomicU64::new(0),
        }
    }

    /// Attempts to claim a playback slot at `now_ms`, enforcing [`AUDIO_CUE_COOLDOWN_MS`].
    pub fn try_acquire_at(&self, now_ms: u64) -> bool {
        let safe_now = now_ms.max(1);
        let mut prev = self.last_emit_ms.load(Ordering::Acquire);
        loop {
            if prev != 0 && safe_now.saturating_sub(prev) < AUDIO_CUE_COOLDOWN_MS {
                return false;
            }
            match self.last_emit_ms.compare_exchange_weak(
                prev,
                safe_now,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => prev = actual,
            }
        }
    }

    /// Evaluates [`Self::try_acquire_at`] against the current wall-clock millisecond timestamp.
    pub fn try_acquire_now(&self) -> bool {
        static MONOTONIC_ORIGIN: OnceLock<Instant> = OnceLock::new();
        let now_ms = u64::try_from(
            MONOTONIC_ORIGIN
                .get_or_init(Instant::now)
                .elapsed()
                .as_millis(),
        )
        .unwrap_or(u64::MAX)
        .max(1);
        self.try_acquire_at(now_ms)
    }
}

/// Process-wide shared cooldown gate shared by all OS `SystemBackend::play_sound_cue` implementations.
pub fn try_acquire_global_audio_cue_slot() -> bool {
    static GLOBAL_THROTTLE: AudioCueThrottle = AudioCueThrottle::new();
    GLOBAL_THROTTLE.try_acquire_now()
}

/// Returns the static in-memory 16-bit mono RIFF/WAVE byte buffer for `cue`.
pub fn sound_cue_wav_bytes(cue: SoundCue) -> &'static [u8] {
    static COPY_WAV: OnceLock<Vec<u8>> = OnceLock::new();
    static PASTE_WAV: OnceLock<Vec<u8>> = OnceLock::new();

    match cue {
        SoundCue::CopyCaptured => COPY_WAV.get_or_init(synthesize_copy_cue_wav).as_slice(),
        SoundCue::PasteDispatched => PASTE_WAV.get_or_init(synthesize_paste_cue_wav).as_slice(),
    }
}

/// Returns the raw 16-bit little-endian mono PCM payload (`44,100 Hz`) without the 44-byte RIFF header.
pub fn sound_cue_pcm_bytes(cue: SoundCue) -> &'static [u8] {
    let wav = sound_cue_wav_bytes(cue);
    if wav.len() > WAV_HEADER_BYTES {
        &wav[WAV_HEADER_BYTES..]
    } else {
        &[]
    }
}

/// Smooth raised-cosine attack + exponential decay + raised-cosine tail fade-out envelope
/// guaranteeing exact `0.0` endpoints at sample `0` and `total_samples - 1` (zero DC click).
fn soft_percussive_envelope(sample_idx: usize, total_samples: usize, decay_rate: f32) -> f32 {
    if total_samples <= 2 || sample_idx == 0 || sample_idx + 1 >= total_samples {
        return 0.0;
    }
    let sr = AUDIO_CUE_SAMPLE_RATE_HZ as f32;
    let t = sample_idx as f32 / sr;
    let attack_samples = ((0.0025 * sr) as usize).max(2);
    let tail_samples = ((0.0035 * sr) as usize).max(2);

    let attack = if sample_idx < attack_samples {
        let phase = sample_idx as f32 / attack_samples as f32;
        0.5 * (1.0 - (std::f32::consts::PI * phase).cos())
    } else {
        1.0
    };
    let remaining = total_samples - 1 - sample_idx;
    let release = if remaining < tail_samples {
        let phase = remaining as f32 / tail_samples as f32;
        0.5 * (1.0 - (std::f32::consts::PI * phase).cos())
    } else {
        1.0
    };
    attack * (-decay_rate * t).exp() * release
}

fn ms_to_samples(ms: u32) -> usize {
    ((ms as usize * AUDIO_CUE_SAMPLE_RATE_HZ as usize) / 1_000).max(16)
}

/// Appends a zero-DC, sub-audible (`±2` LSB, `-84 dBFS`) alternating pilot buffer that wakes
/// digital codec silence detectors without producing audible hiss or click artifacts.
fn append_subaudible_wakeup_pilot(pcm: &mut Vec<i16>) {
    let pilot_samples = ms_to_samples(AUDIO_CUE_WAKEUP_PILOT_MS);
    pcm.push(0);
    for idx in 1..pilot_samples.saturating_sub(1) {
        let dither = if idx % 2 == 0 { 2_i16 } else { -2_i16 };
        pcm.push(dither);
    }
    pcm.push(0);
}

fn append_tail_silence_guard(pcm: &mut Vec<i16>) {
    let tail_samples = ms_to_samples(TAIL_GUARD_MS);
    pcm.resize(pcm.len() + tail_samples, 0);
}

/// Synthesizes a crisp two-tone ascending fifth bubble chime (`880 Hz -> 1,318.5 Hz`) for `CopyCaptured`.
fn synthesize_copy_cue_wav() -> Vec<u8> {
    let first_note = ms_to_samples(28);
    let second_note = ms_to_samples(52);
    let active_samples = first_note + second_note;
    let sr = AUDIO_CUE_SAMPLE_RATE_HZ as f32;
    let mut pcm = Vec::with_capacity(
        ms_to_samples(AUDIO_CUE_WAKEUP_PILOT_MS) + active_samples + ms_to_samples(TAIL_GUARD_MS),
    );
    append_subaudible_wakeup_pilot(&mut pcm);

    let mut phase = 0.0_f32;
    for i in 0..active_samples {
        let (freq, env) = if i < first_note {
            (880.0_f32, soft_percussive_envelope(i, first_note, 52.0))
        } else {
            (
                1318.5_f32,
                soft_percussive_envelope(i - first_note, second_note, 42.0),
            )
        };
        let sample = env * 0.42 * (phase.sin() + 0.16 * (2.0 * phase).sin());
        pcm.push(quantize_i16_pcm(sample));
        phase = (phase + TAU * freq / sr).rem_euclid(TAU);
    }
    append_tail_silence_guard(&mut pcm);
    encode_mono_pcm16_wav(&pcm, AUDIO_CUE_SAMPLE_RATE_HZ)
}

/// Synthesizes a warm, distinct ascending fourth confirmation chime (`1,174.66 Hz -> 1,567.98 Hz`)
/// for `PasteDispatched`.
fn synthesize_paste_cue_wav() -> Vec<u8> {
    let first_note = ms_to_samples(26);
    let second_note = ms_to_samples(58);
    let active_samples = first_note + second_note;
    let sr = AUDIO_CUE_SAMPLE_RATE_HZ as f32;
    let mut pcm = Vec::with_capacity(
        ms_to_samples(AUDIO_CUE_WAKEUP_PILOT_MS) + active_samples + ms_to_samples(TAIL_GUARD_MS),
    );
    append_subaudible_wakeup_pilot(&mut pcm);

    let mut phase = 0.0_f32;
    for i in 0..active_samples {
        let (freq, env) = if i < first_note {
            (1174.66_f32, soft_percussive_envelope(i, first_note, 48.0))
        } else {
            (
                1567.98_f32,
                soft_percussive_envelope(i - first_note, second_note, 38.0),
            )
        };
        let sample = env * 0.44 * (phase.sin() + 0.14 * (2.0 * phase).sin());
        pcm.push(quantize_i16_pcm(sample));
        phase = (phase + TAU * freq / sr).rem_euclid(TAU);
    }
    append_tail_silence_guard(&mut pcm);
    encode_mono_pcm16_wav(&pcm, AUDIO_CUE_SAMPLE_RATE_HZ)
}

#[inline]
fn quantize_i16_pcm(sample: f32) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-0.98, 0.98)
    } else {
        0.0
    };
    (clamped * f32::from(i16::MAX)).round() as i16
}

fn encode_mono_pcm16_wav(samples: &[i16], sample_rate_hz: u32) -> Vec<u8> {
    let data_bytes_len = samples.len().saturating_mul(2);
    let data_u32 = u32::try_from(data_bytes_len).unwrap_or(u32::MAX);
    let riff_chunk_size = 36_u32.saturating_add(data_u32);
    let byte_rate = sample_rate_hz.saturating_mul(2);

    let mut out = Vec::with_capacity(WAV_HEADER_BYTES + data_bytes_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // AudioFormat = 1 (Linear PCM)
    out.extend_from_slice(&1_u16.to_le_bytes()); // NumChannels = 1 (Mono)
    out.extend_from_slice(&sample_rate_hz.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // BlockAlign = 2 bytes
    out.extend_from_slice(&16_u16.to_le_bytes()); // BitsPerSample = 16
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_u32.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthesized_cues_produce_valid_click_free_riff_pcm16_wav_headers_and_distinct_timbres() {
        let copy_wav = sound_cue_wav_bytes(SoundCue::CopyCaptured);
        let paste_wav = sound_cue_wav_bytes(SoundCue::PasteDispatched);
        assert_ne!(copy_wav, paste_wav);

        for cue in [SoundCue::CopyCaptured, SoundCue::PasteDispatched] {
            let wav = sound_cue_wav_bytes(cue);
            let pcm = sound_cue_pcm_bytes(cue);
            assert!(wav.len() > WAV_HEADER_BYTES + 4_096);
            assert!(
                wav.len() < 16_384,
                "micro-cue must remain compact (< 16 KiB)"
            );
            assert_eq!(pcm, &wav[WAV_HEADER_BYTES..]);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[12..16], b"fmt ");
            assert_eq!(&wav[36..40], b"data");

            let riff_size = u32::from_le_bytes([wav[4], wav[5], wav[6], wav[7]]) as usize;
            let data_size = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;
            assert_eq!(riff_size + 8, wav.len());
            assert_eq!(WAV_HEADER_BYTES + data_size, wav.len());
            assert_eq!(data_size % 2, 0);

            // First and last samples must be strictly zero to prevent DC pop/click artifacts.
            let first_sample = i16::from_le_bytes([wav[44], wav[45]]);
            let last_sample = i16::from_le_bytes([wav[wav.len() - 2], wav[wav.len() - 1]]);
            assert_eq!(first_sample, 0);
            assert_eq!(last_sample, 0);

            let samples: Vec<i16> = pcm
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&[lo, hi]| i16::from_le_bytes([lo, hi]))
                .collect();
            let pilot_len = ms_to_samples(AUDIO_CUE_WAKEUP_PILOT_MS);
            assert!(samples.len() > pilot_len + 1_000);

            // Counterexample guard: wakeup pilot wakes digital silence gates (`!= 0`) while staying
            // strictly sub-audible (`<= 2` LSB) so the main chime attack is never clipped by D3 wake.
            let pilot_slice = &samples[..pilot_len];
            assert!(pilot_slice.iter().any(|&s| s != 0));
            assert!(pilot_slice.iter().all(|&s| s.unsigned_abs() <= 2));

            let active_slice = &samples[pilot_len..];
            let has_audible_peak = active_slice.iter().any(|&s| s.unsigned_abs() > 8_000);
            assert!(
                has_audible_peak,
                "synthesized cue must carry clear audible energy after wakeup pilot"
            );
        }
    }

    #[test]
    fn property_audio_cue_throttle_enforces_cooldown_across_monotonic_and_burst_timestamps() {
        let throttle = AudioCueThrottle::new();
        assert!(throttle.try_acquire_at(1_000));
        for delta in 0..AUDIO_CUE_COOLDOWN_MS {
            assert!(
                !throttle.try_acquire_at(1_000 + delta),
                "burst within {delta}ms must be coalesced"
            );
        }
        assert!(throttle.try_acquire_at(1_000 + AUDIO_CUE_COOLDOWN_MS));
        assert!(!throttle.try_acquire_at(1_000 + AUDIO_CUE_COOLDOWN_MS + 10));
        assert!(throttle.try_acquire_at(1_000 + AUDIO_CUE_COOLDOWN_MS * 2));
    }
}
