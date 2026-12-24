//! Zero-dependency LZ77/LZSS block compression with strict decompression bounds
//! and pre-compressed magic header detection.

use cbx_domain::StorageError;

/// Maximum decompressed blob payload size accepted (128 MiB) to guard against malformed frames.
const MAX_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;
const HASH_BITS: usize = 12;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 4;
const MAX_MATCH: usize = 131; // 4 + 127
const MAX_OFFSET: usize = u16::MAX as usize;
const MAX_LITERAL_RUN: usize = 128; // 1 + 127

/// Zero-dependency pure-Rust LZSS/LZ77 block compressor.
///
/// Frame layout:
/// - 4-byte little-endian `orig_len: u32`
/// - Sequence of tokens:
///   - `0x00..=0x7F`: literal run of `(tag + 1)` raw bytes
///   - `0x80..=0xFF`: back-reference match of length `((tag & 0x7F) + 4)` followed by
///     2-byte little-endian `offset: u16` (`1..=65535`)
pub fn compress_lz77(input: &[u8]) -> Option<Vec<u8>> {
    let orig_len = u32::try_from(input.len()).ok()?;
    let mut out = Vec::with_capacity(input.len().min(4096) + 8);
    out.extend_from_slice(&orig_len.to_le_bytes());

    if input.is_empty() {
        return Some(out);
    }
    if input.len() < MIN_MATCH {
        emit_literals(&mut out, input);
        return Some(out);
    }

    let mut table = [u32::MAX; HASH_SIZE];
    let mut pos = 0usize;
    let mut lit_start = 0usize;
    let limit = input.len().saturating_sub(MIN_MATCH);

    while pos <= limit {
        let h = hash4(input, pos);
        let prev = table[h];
        table[h] = pos as u32;

        let mut best_len = 0usize;
        let mut best_offset = 0usize;

        if prev != u32::MAX {
            let cand = prev as usize;
            if let Some(dist) = pos.checked_sub(cand)
                && (1..=MAX_OFFSET).contains(&dist)
            {
                let max_l = MAX_MATCH.min(input.len() - pos);
                let mut mlen = 0usize;
                while mlen < max_l && input[cand + mlen] == input[pos + mlen] {
                    mlen += 1;
                }
                if mlen >= MIN_MATCH {
                    best_len = mlen;
                    best_offset = dist;
                }
            }
        }

        if best_len >= MIN_MATCH {
            emit_literals(&mut out, &input[lit_start..pos]);
            let tag = 0x80u8 | ((best_len - MIN_MATCH) as u8);
            out.push(tag);
            out.extend_from_slice(&(best_offset as u16).to_le_bytes());

            // Index skipped positions modestly to improve compression on repetitive text.
            let next_pos = pos + best_len;
            let mut idx = pos + 1;
            while idx < next_pos && idx <= limit {
                table[hash4(input, idx)] = idx as u32;
                idx += 1;
            }
            pos = next_pos;
            lit_start = pos;
        } else {
            pos += 1;
        }
    }

    if lit_start < input.len() {
        emit_literals(&mut out, &input[lit_start..]);
    }

    Some(out)
}

/// Decompresses a frame produced by [`compress_lz77`] with strict bounds checks.
pub fn decompress_lz77(frame: &[u8]) -> Result<Vec<u8>, StorageError> {
    if frame.len() < 4 {
        return Err(StorageError::blob_io(
            "compressed blob frame truncated".to_owned(),
        ));
    }
    let orig_len = u32::from_le_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    if orig_len > MAX_DECOMPRESSED_BYTES {
        return Err(StorageError::blob_io(
            "compressed blob exceeds maximum allowed size".to_owned(),
        ));
    }

    let mut out = Vec::with_capacity(orig_len.min(1024 * 1024));
    let mut cursor = 4usize;

    while cursor < frame.len() {
        let tag = frame[cursor];
        cursor += 1;

        if tag & 0x80 == 0 {
            let lit_len = (tag as usize) + 1;
            let end = cursor
                .checked_add(lit_len)
                .ok_or_else(|| StorageError::blob_io("literal length overflow".to_owned()))?;
            if end > frame.len() {
                return Err(StorageError::blob_io(
                    "compressed blob literal run truncated".to_owned(),
                ));
            }
            if out.len().saturating_add(lit_len) > orig_len {
                return Err(StorageError::blob_io(
                    "compressed blob literal run exceeds expected length".to_owned(),
                ));
            }
            out.extend_from_slice(&frame[cursor..end]);
            cursor = end;
        } else {
            let match_len = ((tag & 0x7F) as usize) + MIN_MATCH;
            if cursor + 2 > frame.len() {
                return Err(StorageError::blob_io(
                    "compressed blob match offset truncated".to_owned(),
                ));
            }
            let offset = u16::from_le_bytes([frame[cursor], frame[cursor + 1]]) as usize;
            cursor += 2;
            if offset == 0 || offset > out.len() {
                return Err(StorageError::blob_io(
                    "compressed blob match offset out of range".to_owned(),
                ));
            }
            if out.len().saturating_add(match_len) > orig_len {
                return Err(StorageError::blob_io(
                    "compressed blob match exceeds expected length".to_owned(),
                ));
            }
            let start = out.len() - offset;
            for i in 0..match_len {
                let b = out[start + i];
                out.push(b);
            }
        }
    }

    if out.len() != orig_len {
        return Err(StorageError::blob_io(format!(
            "compressed blob length mismatch: expected {orig_len}, got {}",
            out.len()
        )));
    }

    Ok(out)
}

/// Returns `true` when `bytes` starts with an already-compressed binary format magic header.
pub fn is_likely_precompressed(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\x89PNG\r\n\x1A\n")
        || bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
        || bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"\x1F\x8B")
        || bytes.starts_with(b"\x28\xB5\x2F\xFD")
        || bytes.starts_with(b"%PDF")
}

#[inline]
fn hash4(input: &[u8], pos: usize) -> usize {
    let v = u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]]);
    ((v.wrapping_mul(2_654_435_761)) >> (32 - HASH_BITS)) as usize
}

fn emit_literals(out: &mut Vec<u8>, mut slice: &[u8]) {
    while !slice.is_empty() {
        let chunk_len = slice.len().min(MAX_LITERAL_RUN);
        out.push((chunk_len - 1) as u8);
        out.extend_from_slice(&slice[..chunk_len]);
        slice = &slice[chunk_len..];
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec as prop_vec;
    use proptest::prelude::any;
    use proptest::test_runner::{Config, TestCaseError, TestRunner};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn lz77_roundtrips_repetitive_json_and_shrinks_significantly() -> TestResult {
        let mut payload = String::new();
        for i in 0..80 {
            payload.push_str(&format!(
                "{{\"id\":{i},\"service\":\"clipboardx\",\"status\":\"encrypted\",\"kind\":\"text\"}}\n"
            ));
        }
        let raw = payload.as_bytes();
        let compressed = compress_lz77(raw).ok_or("compress_lz77 returned None")?;
        assert!(
            compressed.len() < raw.len() / 2,
            "expected >50% compression on repetitive JSON: {} -> {}",
            raw.len(),
            compressed.len()
        );
        let restored = decompress_lz77(&compressed)?;
        assert_eq!(restored, raw);
        Ok(())
    }

    #[test]
    fn lz77_handles_empty_incompressible_and_overlapping_rle() -> TestResult {
        let empty = compress_lz77(b"").ok_or("compress empty failed")?;
        assert_eq!(decompress_lz77(&empty)?, b"");

        for short in [
            &b"a"[..],
            &b"ab"[..],
            &b"abc"[..],
            &b"abcd"[..],
            &b"abcde"[..],
        ] {
            let comp = compress_lz77(short).ok_or("compress short failed")?;
            assert_eq!(decompress_lz77(&comp)?, short);
        }

        let rle = vec![b'A'; 4096];
        let comp_rle = compress_lz77(&rle).ok_or("compress rle failed")?;
        assert!(comp_rle.len() < 200);
        assert_eq!(decompress_lz77(&comp_rle)?, rle);

        let pseudo_random: Vec<u8> = (0u32..1024)
            .map(|x| x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223) as u8)
            .collect();
        let comp_rand = compress_lz77(&pseudo_random).ok_or("compress random failed")?;
        assert_eq!(decompress_lz77(&comp_rand)?, pseudo_random);
        Ok(())
    }

    #[test]
    fn lz77_rejects_corrupted_frames_cleanly() {
        assert!(decompress_lz77(&[1, 2]).is_err());
        // Corrupt match offset 0.
        assert!(decompress_lz77(&[10, 0, 0, 0, 0x80, 0, 0]).is_err());
        // Oversized claimed output length (> 128 MiB).
        assert!(decompress_lz77(&[0xFF, 0xFF, 0xFF, 0x7F]).is_err());
    }

    #[test]
    fn proptest_lz77_roundtrips_arbitrary_byte_sequences() -> TestResult {
        let mut config = Config::with_cases(256);
        config.failure_persistence = None;
        let mut runner = TestRunner::new(config);

        runner
            .run(&prop_vec(any::<u8>(), 0..4096), |input| {
                let frame = compress_lz77(&input)
                    .ok_or_else(|| TestCaseError::fail("compress_lz77 returned None"))?;
                let restored = decompress_lz77(&frame)
                    .map_err(|err| TestCaseError::fail(format!("decompress failed: {err}")))?;
                if restored != input {
                    return Err(TestCaseError::fail("decompressed payload mismatch"));
                }
                Ok(())
            })
            .map_err(|err| std::io::Error::other(err.to_string()))?;

        // Also exercise structured low-alphabet inputs that heavily trigger back-references.
        let mut low_alpha_cfg = Config::with_cases(128);
        low_alpha_cfg.failure_persistence = None;
        let mut runner_low_alpha = TestRunner::new(low_alpha_cfg);
        runner_low_alpha
            .run(&prop_vec(0u8..8u8, 0..4096), |input| {
                let frame = compress_lz77(&input)
                    .ok_or_else(|| TestCaseError::fail("compress_lz77 returned None"))?;
                let restored = decompress_lz77(&frame)
                    .map_err(|err| TestCaseError::fail(format!("decompress failed: {err}")))?;
                if restored != input {
                    return Err(TestCaseError::fail(
                        "low-alphabet decompressed payload mismatch",
                    ));
                }
                Ok(())
            })
            .map_err(|err| std::io::Error::other(err.to_string()))?;

        Ok(())
    }
}
