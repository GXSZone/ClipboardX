//! Magic-prefixed line-delimited JSON-RPC framing over anonymous parent/child stdio pipes
//! coordinating the zero-GPU thin background daemon and ephemeral GPUI UI worker process.

use std::fmt;
use std::io::{self, BufRead};
use std::ops::Deref;

use cbx_domain::{
    AutofillAction, ClipboardPayload, ClipboardWriteBatch, ForegroundWindowToken, SettingsTab,
    VaultCategory, VaultSecretDetail,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize, Zeroizing};

/// Sensitive UTF-8 string wrapper that zeroes heap bytes on drop and redacts `Debug` formatting.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ZeroizedString(Zeroizing<String>);

impl ZeroizedString {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn from_zeroizing(value: Zeroizing<String>) -> Self {
        Self(value)
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl Deref for ZeroizedString {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.0.as_str()
    }
}

impl From<String> for ZeroizedString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for ZeroizedString {
    fn from(value: &str) -> Self {
        Self::new(value.to_owned())
    }
}

impl fmt::Debug for ZeroizedString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("\"<redacted>\"")
    }
}

impl Serialize for ZeroizedString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.0.as_str())
    }
}

impl<'de> Deserialize<'de> for ZeroizedString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// Magic frame prefix ensuring stray C-library or GPU driver stdout noise is safely ignored.
pub const IPC_FRAME_PREFIX: &str = "CBX_IPC_V1:";

/// Messages sent from the resident thin daemon to the ephemeral UI worker via child `stdin`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonToWorkerMsg {
    Ack {
        req_id: u64,
        ok: bool,
        error: Option<String>,
    },
    VaultDekReply {
        req_id: u64,
        dek_hex: Option<ZeroizedString>,
        #[serde(default)]
        remaining_ttl_ms: Option<u64>,
    },
    VaultLocked,
    ShowPanel,
    TogglePanel,
    TogglePanelReleased,
    ToggleCompact,
    AdvancePasteQueue,
    QueueClipCaptured {
        item_id: i64,
    },
    HotkeyIssue {
        message: Option<String>,
    },
    OpenSettings {
        tab: Option<SettingsTab>,
    },
    HistoryUpdated,
    PausedChanged {
        paused: bool,
    },
    IgnoreNextCopyChanged {
        armed: bool,
    },
    Shutdown,
}

/// Wire protocol version exchanged in [`DaemonNotice::Ready`] so the resident thin daemon
/// can verify version/protocol parity with the UI worker before reclaiming `.old` update backups.
pub const WORKER_IPC_PROTOCOL_VERSION: u32 = 2;

/// Returns whether a worker's `Ready` handshake matches the running daemon's application version
/// and IPC protocol version. Empty versions (legacy peers) or mismatched binaries return `false`
/// so `.old` update backups remain on disk for recovery.
pub fn worker_ready_matches_daemon(
    worker_app_version: &str,
    worker_protocol_version: u32,
    daemon_app_version: &str,
    daemon_protocol_version: u32,
) -> bool {
    !worker_app_version.is_empty()
        && worker_app_version == daemon_app_version
        && worker_protocol_version == daemon_protocol_version
}

/// Request-response commands sent from the ephemeral UI worker to the resident thin daemon that
/// always require a correlated [`DaemonToWorkerMsg::Ack`] reply before the UI commits local state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DaemonCommand {
    WriteClipboardBatch {
        batch: ClipboardWriteBatch,
    },
    WriteClipboardPayload {
        payload: ClipboardPayload,
    },
    WriteConfidentialText {
        secret: ZeroizedString,
    },
    /// Synchronously executes foreground verification and auto-paste, acknowledging success or
    /// failure back to the UI worker so sequential paste queue advancement never outruns delivery.
    AutoPasteChecked {
        target: Option<ForegroundWindowToken>,
        label: String,
    },
    ReloadConfig {
        #[serde(default)]
        required_hotkey_slot: Option<String>,
    },
    SetPaused {
        paused: bool,
    },
    ArmIgnoreNextCopy,
    /// Synchronous FIFO flush barrier acknowledged only after the daemon has processed all
    /// preceding frames from this worker (including fire-and-forget paste/autofill/config ops).
    SyncBarrier,
    /// Synchronous zero-flicker handoff before an ephemeral UI worker exits after deep standby:
    /// the daemon shows the native standby capsule (when `show_native_capsule` is true) at the
    /// exact previous visual bounds before acknowledging so the worker can exit seamlessly.
    PrepareStandbyHandoff {
        show_native_capsule: bool,
        capsule_bounds: Option<(i32, i32, i32, i32)>,
        is_dark: bool,
    },
    /// Synchronizes continuous copy-capture sequential paste queue recording with the daemon.
    SetPasteQueueRecording {
        enabled: bool,
    },
    /// Synchronously asks the resident thin daemon to exit cleanly so an external self-updater
    /// can replace binaries and relaunch without single-instance lock or file-handle contention.
    QuitForUpdate,
    /// Synchronously arms a post-lock-release relaunch on the resident thin daemon (with an
    /// optional swapped target executable/AppImage path) and exits the daemon loop cleanly.
    RelaunchDaemon {
        target_exe: Option<String>,
    },
}

/// One-way notifications sent from the ephemeral UI worker to the resident thin daemon that do
/// not carry a correlated acknowledgement identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum DaemonNotice {
    Ready {
        #[serde(default)]
        app_version: String,
        #[serde(default)]
        protocol_version: u32,
    },
    AutoPaste {
        target: Option<ForegroundWindowToken>,
        label: String,
    },
    VaultAutofill {
        target: Option<ForegroundWindowToken>,
        username: ZeroizedString,
        password: ZeroizedString,
        totp_code: Option<ZeroizedString>,
        auto_submit: bool,
        action_code: u8,
        restore_clipboard: bool,
    },
    CacheVaultDek {
        dek_hex: ZeroizedString,
    },
    /// Renews the daemon vault DEK idle timeout strictly on explicit user vault interaction.
    TouchVaultActivity,
    LockVaultSession,
    /// Updates the remaining sequential paste-queue badge displayed on the native standby capsule.
    PasteQueueChanged {
        remaining: usize,
    },
    QuitDaemon,
}

/// Top-level wire envelope sent from the ephemeral UI worker to the resident thin daemon via
/// child `stdout`, separating ACK-mandatory commands from one-way notifications at the type level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerToDaemonMsg {
    Command { req_id: u64, command: DaemonCommand },
    QueryVaultDek { req_id: u64 },
    Notice { notice: DaemonNotice },
}

/// Hard ceiling (32 MiB) for a single newline-delimited IPC frame so malformed or newline-free
/// streams can never trigger unbounded memory growth in the resident thin daemon.
pub const MAX_IPC_FRAME_BYTES: usize = 32 * 1024 * 1024;

/// Outcome of reading a single newline-delimited record from a dual-process IPC byte stream.
#[derive(Debug, PartialEq, Eq)]
pub enum IpcFrameRead<T> {
    /// Decoded magic-prefixed JSON-RPC message.
    Frame(T),
    /// Non-framed C/GPU/driver stdout noise (including arbitrary non-UTF-8 bytes) or an oversized
    /// record discarded cleanly without severing the IPC pipe.
    IgnoredNoise,
    /// Clean pipe EOF.
    Eof,
}

fn find_magic_prefix(haystack: &[u8]) -> Option<usize> {
    let needle = IPC_FRAME_PREFIX.as_bytes();
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn decode_ipc_bytes<T: for<'de> Deserialize<'de>>(raw_line: &[u8]) -> Option<T> {
    let start = find_magic_prefix(raw_line)?;
    let framed = &raw_line[start..];
    let text = std::str::from_utf8(framed).ok()?;
    decode_ipc_frame(text)
}

/// Reads the next newline-delimited IPC record from `reader` as raw bytes (never using
/// `BufRead::read_line(&mut String)`), surviving arbitrary non-UTF-8 bytes emitted by native
/// graphics/IM libraries, enforcing [`MAX_IPC_FRAME_BYTES`], and zeroizing `scratch` before return.
pub fn read_next_ipc_frame<R, T>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
) -> io::Result<IpcFrameRead<T>>
where
    R: BufRead,
    T: for<'de> Deserialize<'de>,
{
    read_next_ipc_frame_with_limit(reader, scratch, MAX_IPC_FRAME_BYTES)
}

fn read_next_ipc_frame_with_limit<R, T>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
    max_frame_bytes: usize,
) -> io::Result<IpcFrameRead<T>>
where
    R: BufRead,
    T: for<'de> Deserialize<'de>,
{
    scratch.zeroize();
    scratch.clear();
    let mut oversized = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => {
                scratch.zeroize();
                scratch.clear();
                return Err(err);
            }
        };

        if available.is_empty() {
            if !oversized && !scratch.is_empty() {
                let parsed = decode_ipc_bytes::<T>(scratch);
                scratch.zeroize();
                scratch.clear();
                return Ok(match parsed {
                    Some(msg) => IpcFrameRead::Frame(msg),
                    None => IpcFrameRead::IgnoredNoise,
                });
            }
            scratch.zeroize();
            scratch.clear();
            return Ok(if oversized {
                IpcFrameRead::IgnoredNoise
            } else {
                IpcFrameRead::Eof
            });
        }

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let chunk = &available[..nl_pos];
            if !oversized {
                if scratch.len().saturating_add(chunk.len()) <= max_frame_bytes {
                    scratch.extend_from_slice(chunk);
                } else {
                    oversized = true;
                    scratch.zeroize();
                    scratch.clear();
                }
            }
            reader.consume(nl_pos + 1);

            if oversized {
                scratch.zeroize();
                scratch.clear();
                return Ok(IpcFrameRead::IgnoredNoise);
            }
            let parsed = decode_ipc_bytes::<T>(scratch);
            scratch.zeroize();
            scratch.clear();
            return Ok(match parsed {
                Some(msg) => IpcFrameRead::Frame(msg),
                None => IpcFrameRead::IgnoredNoise,
            });
        }

        let chunk_len = available.len();
        if !oversized {
            if scratch.len().saturating_add(chunk_len) <= max_frame_bytes {
                scratch.extend_from_slice(available);
            } else {
                oversized = true;
                scratch.zeroize();
                scratch.clear();
            }
        }
        reader.consume(chunk_len);
    }
}

/// Encodes an IPC message into a single newline-terminated magic-prefixed zeroizing frame.
pub fn encode_ipc_frame<T: Serialize>(msg: &T) -> Result<Zeroizing<String>, serde_json::Error> {
    let json = Zeroizing::new(serde_json::to_string(msg)?);
    let mut frame = Zeroizing::new(String::with_capacity(
        IPC_FRAME_PREFIX.len() + json.len() + 1,
    ));
    frame.push_str(IPC_FRAME_PREFIX);
    frame.push_str(&json);
    frame.push('\n');
    Ok(frame)
}

/// Decodes a line from an IPC pipe, returning `None` for non-framed noise lines.
pub fn decode_ipc_frame<T: for<'de> Deserialize<'de>>(line: &str) -> Option<T> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let payload = trimmed.strip_prefix(IPC_FRAME_PREFIX)?;
    serde_json::from_str(payload).ok()
}

/// Encodes a 32-byte vault DEK into a zeroizing 64-character lowercase hex string.
pub fn encode_dek_hex(dek: &[u8; 32]) -> Zeroizing<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Zeroizing::new(String::with_capacity(64));
    for &b in dek {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decodes a 64-character hex string into a zeroizing 32-byte vault DEK.
pub fn decode_dek_hex(raw: &str) -> Option<Zeroizing<[u8; 32]>> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let mut dek = Zeroizing::new([0u8; 32]);
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    for (idx, chunk) in bytes.as_chunks::<2>().0.iter().enumerate() {
        let hi = hex_val(chunk[0])?;
        let lo = hex_val(chunk[1])?;
        dek[idx] = (hi << 4) | lo;
    }
    Some(dek)
}

/// Encodes an [`AutofillAction`] variant into a compact wire opcode.
pub const fn encode_autofill_action(action: AutofillAction) -> u8 {
    match action {
        AutofillAction::FullSequence => 0,
        AutofillAction::UsernameOnly => 1,
        AutofillAction::PasswordOnly => 2,
    }
}

/// Decodes a wire opcode back into [`AutofillAction`].
pub const fn decode_autofill_action(code: u8) -> AutofillAction {
    match code {
        1 => AutofillAction::UsernameOnly,
        2 => AutofillAction::PasswordOnly,
        _ => AutofillAction::FullSequence,
    }
}

/// Builds a transient [`VaultSecretDetail`] for daemon-side serial autofill execution.
pub fn build_transient_autofill_secret(
    username: ZeroizedString,
    password: ZeroizedString,
    totp_secret: Option<ZeroizedString>,
    auto_submit: bool,
) -> VaultSecretDetail {
    VaultSecretDetail {
        id: cbx_domain::VaultEntryId(0),
        title: String::new(),
        username: username.as_str().to_owned(),
        password: password.as_str().to_owned(),
        login_url: String::new(),
        category: VaultCategory::Common,
        totp_secret: totp_secret.map_or_else(String::new, |s| s.as_str().to_owned()),
        note: String::new(),
        auto_submit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_codec_roundtrips_messages_and_ignores_driver_stdout_noise() {
        let msg = WorkerToDaemonMsg::Command {
            req_id: 42,
            command: DaemonCommand::WriteConfidentialText {
                secret: ZeroizedString::from("top-secret"),
            },
        };
        assert!(!format!("{msg:?}").contains("top-secret"));
        let encoded = encode_ipc_frame(&msg).unwrap_or_default();
        assert!(encoded.starts_with(IPC_FRAME_PREFIX));
        assert!(encoded.ends_with('\n'));
        assert_eq!(decode_ipc_frame::<WorkerToDaemonMsg>(&encoded), Some(msg));

        let handoff = WorkerToDaemonMsg::Command {
            req_id: 99,
            command: DaemonCommand::PrepareStandbyHandoff {
                show_native_capsule: true,
                capsule_bounds: Some((1872, 520, 38, 58)),
                is_dark: true,
            },
        };
        let encoded_handoff = encode_ipc_frame(&handoff).unwrap_or_default();
        assert_eq!(
            decode_ipc_frame::<WorkerToDaemonMsg>(&encoded_handoff),
            Some(handoff)
        );

        let queue_msg = WorkerToDaemonMsg::Notice {
            notice: DaemonNotice::PasteQueueChanged { remaining: 5 },
        };
        let encoded_queue = encode_ipc_frame(&queue_msg).unwrap_or_default();
        assert_eq!(
            decode_ipc_frame::<WorkerToDaemonMsg>(&encoded_queue),
            Some(queue_msg)
        );

        let rec_msg = WorkerToDaemonMsg::Command {
            req_id: 9,
            command: DaemonCommand::SetPasteQueueRecording { enabled: true },
        };
        let encoded_rec = encode_ipc_frame(&rec_msg).unwrap_or_default();
        assert_eq!(
            decode_ipc_frame::<WorkerToDaemonMsg>(&encoded_rec),
            Some(rec_msg)
        );

        for daemon_msg in [
            DaemonToWorkerMsg::ToggleCompact,
            DaemonToWorkerMsg::TogglePanelReleased,
            DaemonToWorkerMsg::AdvancePasteQueue,
            DaemonToWorkerMsg::QueueClipCaptured { item_id: 42 },
            DaemonToWorkerMsg::HotkeyIssue {
                message: Some("Alt+V (in use)".to_owned()),
            },
            DaemonToWorkerMsg::HotkeyIssue { message: None },
        ] {
            let encoded = encode_ipc_frame(&daemon_msg).unwrap_or_default();
            assert_eq!(
                decode_ipc_frame::<DaemonToWorkerMsg>(&encoded),
                Some(daemon_msg)
            );
        }

        // Stray Vulkan/Mesa driver lines without the magic prefix are safely dropped.
        assert_eq!(
            decode_ipc_frame::<WorkerToDaemonMsg>("MESA-INTEL: warning: something\n"),
            None
        );
        assert_eq!(
            decode_ipc_frame::<DaemonToWorkerMsg>("CBX_IPC_V1:{invalid json}\n"),
            None
        );
    }

    #[test]
    fn autofill_action_opcodes_roundtrip_all_variants() {
        for action in [
            AutofillAction::FullSequence,
            AutofillAction::UsernameOnly,
            AutofillAction::PasswordOnly,
        ] {
            assert_eq!(
                decode_autofill_action(encode_autofill_action(action)),
                action
            );
        }
    }

    #[test]
    fn property_dek_hex_roundtrips_all_byte_patterns_and_rejects_malformed_inputs() {
        for seed in 0u8..=255 {
            let mut raw = [0u8; 32];
            for (idx, slot) in raw.iter_mut().enumerate() {
                *slot = seed.wrapping_mul(37).wrapping_add(idx as u8);
            }
            let hex = encode_dek_hex(&raw);
            assert_eq!(hex.len(), 64);
            let decoded = decode_dek_hex(&hex);
            assert_eq!(decoded.as_deref(), Some(&raw));
        }

        for bad in [
            "",
            "abcd",
            &"zz".repeat(32),
            &"00".repeat(31),
            &"00".repeat(33),
        ] {
            assert!(decode_dek_hex(bad).is_none());
        }
    }

    #[test]
    fn counterexample_byte_frame_reader_survives_non_utf8_c_driver_noise_and_unterminated_prefix() {
        let ready_msg = WorkerToDaemonMsg::Notice {
            notice: DaemonNotice::Ready {
                app_version: env!("CARGO_PKG_VERSION").to_owned(),
                protocol_version: WORKER_IPC_PROTOCOL_VERSION,
            },
        };
        let valid_ready = encode_ipc_frame(&ready_msg).unwrap_or_default();
        let valid_relaunch = encode_ipc_frame(&WorkerToDaemonMsg::Command {
            req_id: 7,
            command: DaemonCommand::RelaunchDaemon {
                target_exe: Some("/opt/ClipboardX.AppImage".to_owned()),
            },
        })
        .unwrap_or_default();

        // Stream mixes:
        // 1) Pure invalid UTF-8 line (0xFF 0xFE 0x80) which killed BufRead::read_line with InvalidData!
        // 2) Unterminated invalid UTF-8 bytes immediately preceding a real CBX_IPC1: frame on the same line!
        // 3) Valid second frame followed by EOF.
        let mut wire: Vec<u8> = Vec::new();
        wire.extend_from_slice(b"\xff\xfe\x80mesa-non-utf8-driver-warning\n");
        wire.extend_from_slice(b"\xc3\x28gtk-im-noise");
        wire.extend_from_slice(valid_ready.as_bytes());
        wire.extend_from_slice(valid_relaunch.as_bytes());

        let mut cursor = std::io::Cursor::new(wire);
        let mut scratch = Vec::new();

        assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::IgnoredNoise)
        );
        assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Frame(ready_msg))
        );
        assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Frame(WorkerToDaemonMsg::Command {
                req_id: 7,
                command: DaemonCommand::RelaunchDaemon {
                    target_exe: Some("/opt/ClipboardX.AppImage".to_owned()),
                },
            }))
        );
        assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Eof)
        );
        assert!(scratch.is_empty());
    }

    #[test]
    fn counterexample_worker_ready_handshake_rejects_mismatched_and_legacy_versions() {
        assert!(worker_ready_matches_daemon(
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION,
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION
        ));
        assert!(!worker_ready_matches_daemon(
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION,
            "0.8.22",
            WORKER_IPC_PROTOCOL_VERSION
        ));
        assert!(!worker_ready_matches_daemon(
            "",
            0,
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION
        ));
        assert!(!worker_ready_matches_daemon(
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION + 1,
            "0.8.23",
            WORKER_IPC_PROTOCOL_VERSION
        ));
    }

    #[test]
    fn boundary_frame_limit_accepts_exact_limit_and_discards_oversized_without_losing_next_frame() {
        assert_eq!(MAX_IPC_FRAME_BYTES, 32 * 1024 * 1024);

        let msg = WorkerToDaemonMsg::Command {
            req_id: 11,
            command: DaemonCommand::SyncBarrier,
        };
        let encoded = encode_ipc_frame(&msg).unwrap_or_default();
        let frame_len = encoded.len().saturating_sub(1);
        assert!(frame_len > 0);

        let mut exact_cursor = std::io::Cursor::new(encoded.as_bytes().to_vec());
        let mut scratch = Vec::new();
        assert_eq!(
            read_next_ipc_frame_with_limit::<_, WorkerToDaemonMsg>(
                &mut exact_cursor,
                &mut scratch,
                frame_len
            )
            .ok(),
            Some(IpcFrameRead::Frame(msg.clone()))
        );
        assert!(scratch.is_empty());

        let mut over_cursor = std::io::Cursor::new(encoded.as_bytes().to_vec());
        assert_eq!(
            read_next_ipc_frame_with_limit::<_, WorkerToDaemonMsg>(
                &mut over_cursor,
                &mut scratch,
                frame_len.saturating_sub(1)
            )
            .ok(),
            Some(IpcFrameRead::IgnoredNoise)
        );
        assert!(scratch.is_empty());

        let mut wire = Vec::new();
        wire.extend_from_slice(IPC_FRAME_PREFIX.as_bytes());
        wire.extend_from_slice(&vec![b'x'; frame_len]);
        wire.push(b'\n');
        wire.extend_from_slice(encoded.as_bytes());

        let mut cursor = std::io::Cursor::new(wire);
        assert_eq!(
            read_next_ipc_frame_with_limit::<_, WorkerToDaemonMsg>(
                &mut cursor,
                &mut scratch,
                frame_len
            )
            .ok(),
            Some(IpcFrameRead::IgnoredNoise)
        );
        assert_eq!(
            read_next_ipc_frame_with_limit::<_, WorkerToDaemonMsg>(
                &mut cursor,
                &mut scratch,
                frame_len
            )
            .ok(),
            Some(IpcFrameRead::Frame(msg))
        );
        assert_eq!(
            read_next_ipc_frame_with_limit::<_, WorkerToDaemonMsg>(
                &mut cursor,
                &mut scratch,
                frame_len
            )
            .ok(),
            Some(IpcFrameRead::Eof)
        );
        assert!(scratch.is_empty());
    }
}
