//! Property-based tests for IPC v2 framing, secret redaction, DEK hex codecs, and panic safety.

use std::io::Cursor;

use cbx_ipc::ipc::{
    DaemonCommand, DaemonNotice, DaemonToWorkerMsg, IpcFrameRead, WORKER_IPC_PROTOCOL_VERSION,
    WorkerToDaemonMsg, ZeroizedString, decode_dek_hex, decode_ipc_frame, encode_dek_hex,
    encode_ipc_frame, read_next_ipc_frame,
};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

fn no_magic_prefix_noise() -> impl Strategy<Value = String> {
    "[ -~]{1,32}".prop_filter("noise must not contain a wire prefix", |noise| {
        !noise.contains("CBX_IPC_V1:")
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Arbitrary printable UTF-8 payloads and surrounding same-line or newline-delimited noise
    /// must never prevent a valid frame from being read back intact.
    #[test]
    fn property_noise_around_valid_frames_survives_frame_reader(
        label in "[ -~]{0,64}",
        leading_noise in no_magic_prefix_noise(),
        trailing_noise in no_magic_prefix_noise(),
    ) {
        let msg = WorkerToDaemonMsg::Command {
            req_id: 7,
            command: DaemonCommand::AutoPasteChecked {
                target: None,
                label: label.clone(),
            },
        };
        let encoded = encode_ipc_frame(&msg).unwrap_or_default();

        // Same-line leading noise before the magic prefix is scanned past.
        let mut wire = Vec::new();
        wire.extend_from_slice(leading_noise.as_bytes());
        wire.extend_from_slice(encoded.as_bytes());
        wire.extend_from_slice(trailing_noise.as_bytes());
        wire.push(b'\n');

        let mut cursor = Cursor::new(wire);
        let mut scratch = Vec::new();
        prop_assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Frame(msg.clone()))
        );
        prop_assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::IgnoredNoise)
        );
        prop_assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Eof)
        );
        prop_assert!(scratch.is_empty());

        // Newline-terminated leading noise is dropped as a separate record before the frame.
        let mut line_wire = Vec::new();
        line_wire.extend_from_slice(leading_noise.as_bytes());
        line_wire.push(b'\n');
        line_wire.extend_from_slice(encoded.as_bytes());
        let mut line_cursor = Cursor::new(line_wire);
        prop_assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut line_cursor, &mut scratch).ok(),
            Some(IpcFrameRead::IgnoredNoise)
        );
        prop_assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut line_cursor, &mut scratch).ok(),
            Some(IpcFrameRead::Frame(msg))
        );
        prop_assert!(scratch.is_empty());
    }

    /// Arbitrary printable strings roundtrip through `ZeroizedString` while Debug remains redacted.
    #[test]
    fn property_zeroized_string_roundtrips_without_debug_leak(secret in "[ -~]{0,128}") {
        let zs = ZeroizedString::new(secret.clone());
        prop_assert_eq!(zs.as_str(), secret.as_str());
        prop_assert_eq!(&*zs, secret.as_str());
        prop_assert_eq!(format!("{zs:?}"), "\"<redacted>\"");
        prop_assert!(zs == ZeroizedString::from(secret.clone()));
        prop_assert!(zs == ZeroizedString::from(secret.as_str()));

        let encoded = serde_json::to_string(&zs).unwrap_or_default();
        let decoded = serde_json::from_str::<ZeroizedString>(&encoded).unwrap_or_default();
        prop_assert_eq!(decoded.as_str(), secret.as_str());
    }

    /// Random 32-byte DEKs roundtrip through 64-character lowercase hex and accept uppercase input.
    #[test]
    fn property_dek_hex_roundtrips_lowercase_and_accepts_uppercase(
        dek in proptest::array::uniform32(any::<u8>()),
    ) {
        let hex = encode_dek_hex(&dek);
        prop_assert_eq!(hex.len(), 64);
        prop_assert!(hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        let decoded_lower = decode_dek_hex(&hex);
        prop_assert_eq!(decoded_lower.as_deref(), Some(&dek));
        let upper = hex.to_ascii_uppercase();
        let decoded_upper = decode_dek_hex(&upper);
        prop_assert_eq!(decoded_upper.as_deref(), Some(&dek));
    }

    /// Representative worker/daemon message frames roundtrip through both direct text decode and
    /// the byte-level frame reader.
    #[test]
    fn property_representative_frames_roundtrip(
        req_id in any::<u64>(),
        text in "[ -~]{0,48}",
        flag in any::<bool>(),
        remaining in 0usize..4096,
    ) {
        let worker_msgs = vec![
            WorkerToDaemonMsg::Command {
                req_id,
                command: DaemonCommand::WriteConfidentialText {
                    secret: ZeroizedString::new(text.clone()),
                },
            },
            WorkerToDaemonMsg::Command {
                req_id,
                command: DaemonCommand::SetPaused { paused: flag },
            },
            WorkerToDaemonMsg::Command {
                req_id,
                command: DaemonCommand::AutoPasteChecked {
                    target: None,
                    label: text.clone(),
                },
            },
            WorkerToDaemonMsg::Notice {
                notice: DaemonNotice::Ready {
                    app_version: text.clone(),
                    protocol_version: WORKER_IPC_PROTOCOL_VERSION,
                },
            },
            WorkerToDaemonMsg::Notice {
                notice: DaemonNotice::PasteQueueChanged { remaining },
            },
            WorkerToDaemonMsg::QueryVaultDek { req_id },
        ];
        for msg in worker_msgs {
            let encoded = encode_ipc_frame(&msg).unwrap_or_default();
            prop_assert_eq!(decode_ipc_frame::<WorkerToDaemonMsg>(&encoded), Some(msg.clone()));
            let mut cursor = Cursor::new(encoded.as_bytes().to_vec());
            let mut scratch = Vec::new();
            prop_assert_eq!(
                read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
                Some(IpcFrameRead::Frame(msg.clone()))
            );
            prop_assert_eq!(
                read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
                Some(IpcFrameRead::Eof)
            );
            prop_assert!(scratch.is_empty());
        }

        let daemon_msgs = vec![
            DaemonToWorkerMsg::Ack {
                req_id,
                ok: flag,
                error: flag.then(|| text.clone()),
            },
            DaemonToWorkerMsg::HotkeyIssue {
                message: flag.then_some(text.clone()),
            },
            DaemonToWorkerMsg::QueueClipCaptured {
                item_id: req_id as i64,
            },
            DaemonToWorkerMsg::PausedChanged { paused: flag },
        ];
        for msg in daemon_msgs {
            let encoded = encode_ipc_frame(&msg).unwrap_or_default();
            prop_assert_eq!(decode_ipc_frame::<DaemonToWorkerMsg>(&encoded), Some(msg.clone()));
            let mut cursor = Cursor::new(encoded.as_bytes().to_vec());
            let mut scratch = Vec::new();
            prop_assert_eq!(
                read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
                Some(IpcFrameRead::Frame(msg))
            );
            prop_assert_eq!(
                read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
                Some(IpcFrameRead::Eof)
            );
            prop_assert!(scratch.is_empty());
        }
    }

    /// Arbitrary raw bytes (including invalid UTF-8, NULs, and unbounded lines) never panic.
    #[test]
    fn property_arbitrary_noise_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..512),
    ) {
        let total = bytes.len();
        let mut cursor = Cursor::new(bytes);
        let mut scratch = Vec::new();
        let mut saw_eof = false;
        for _ in 0..=total {
            let frame = read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch)
                .map_err(|err| TestCaseError::fail(format!("unexpected IO error: {err}")))?;
            match frame {
                IpcFrameRead::Eof => {
                    saw_eof = true;
                    break;
                }
                IpcFrameRead::Frame(_) | IpcFrameRead::IgnoredNoise => {}
            }
        }
        prop_assert!(saw_eof, "reader must reach EOF on an in-memory byte stream");
        prop_assert!(scratch.is_empty());
    }
}
