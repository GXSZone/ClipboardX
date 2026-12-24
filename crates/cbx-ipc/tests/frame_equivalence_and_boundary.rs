//! Equivalence-class, boundary, and counterexample coverage for IPC framing and codecs.

use std::io::Cursor;

use cbx_domain::{AutofillAction, VaultCategory};
use cbx_ipc::ipc::{
    DaemonNotice, DaemonToWorkerMsg, IPC_FRAME_PREFIX, IpcFrameRead, MAX_IPC_FRAME_BYTES,
    WORKER_IPC_PROTOCOL_VERSION, WorkerToDaemonMsg, ZeroizedString,
    build_transient_autofill_secret, decode_autofill_action, decode_dek_hex, decode_ipc_frame,
    encode_autofill_action, encode_dek_hex, encode_ipc_frame, read_next_ipc_frame,
    worker_ready_matches_daemon,
};

fn sample_ready_message() -> WorkerToDaemonMsg {
    WorkerToDaemonMsg::Notice {
        notice: DaemonNotice::Ready {
            app_version: "0.8.23".to_owned(),
            protocol_version: WORKER_IPC_PROTOCOL_VERSION,
        },
    }
}

#[test]
fn constants_lock_wire_protocol_version_prefix_and_frame_limit() {
    assert_eq!(WORKER_IPC_PROTOCOL_VERSION, 2);
    assert_eq!(IPC_FRAME_PREFIX, "CBX_IPC_V1:");
    assert_eq!(MAX_IPC_FRAME_BYTES, 32 * 1024 * 1024);
}

#[test]
fn valid_frames_decode_with_lf_no_lf_and_crlf_line_endings() {
    let msg = sample_ready_message();
    let encoded = encode_ipc_frame(&msg).unwrap_or_default();
    assert!(encoded.starts_with(IPC_FRAME_PREFIX));
    assert!(encoded.ends_with('\n'));

    let payload = encoded.trim_end_matches('\n');
    assert_eq!(
        decode_ipc_frame::<WorkerToDaemonMsg>(&encoded),
        Some(msg.clone())
    );
    assert_eq!(
        decode_ipc_frame::<WorkerToDaemonMsg>(payload),
        Some(msg.clone())
    );
    let crlf = format!("{payload}\r\n");
    assert_eq!(
        decode_ipc_frame::<WorkerToDaemonMsg>(&crlf),
        Some(msg.clone())
    );
    assert_eq!(decode_ipc_frame::<WorkerToDaemonMsg>(&crlf), Some(msg));
}

#[test]
fn empty_input_eof_and_newline_only_records_are_distinguished() {
    let mut scratch = Vec::new();

    let mut empty = Cursor::new(Vec::<u8>::new());
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut empty, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
    assert!(scratch.is_empty());

    let mut blank = Cursor::new(b"\n\n".to_vec());
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut blank, &mut scratch).ok(),
        Some(IpcFrameRead::IgnoredNoise)
    );
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut blank, &mut scratch).ok(),
        Some(IpcFrameRead::IgnoredNoise)
    );
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut blank, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
    assert!(scratch.is_empty());
}

#[test]
fn noise_invalid_json_truncated_json_and_non_utf8_bytes_are_ignored_without_breaking_pipe() {
    let msg = sample_ready_message();
    let valid = encode_ipc_frame(&msg).unwrap_or_default();
    let mut wire: Vec<u8> = Vec::new();
    wire.extend_from_slice(b"MESA-INTEL: warning: no prefix here\n");
    wire.extend_from_slice(b"CBX_IPC_V1:{invalid json}\n");
    wire.extend_from_slice(b"CBX_IPC_V1:{\"type\":\"notice\",\"notice\":{\"notice\":\"ready\"\n");
    wire.extend_from_slice(b"\xff\xfe\x80non-utf8-noise\n");
    wire.extend_from_slice(b"\xc3\x28gtk-im-noise-without-newline");
    wire.extend_from_slice(valid.as_bytes());
    wire.extend_from_slice(valid.as_bytes());

    let mut cursor = Cursor::new(wire);
    let mut scratch = Vec::new();
    for expected in [
        IpcFrameRead::IgnoredNoise,
        IpcFrameRead::IgnoredNoise,
        IpcFrameRead::IgnoredNoise,
        IpcFrameRead::IgnoredNoise,
    ] {
        assert_eq!(
            read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
            Some(expected)
        );
        assert!(scratch.is_empty());
    }
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Frame(msg.clone()))
    );
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Frame(msg))
    );
    assert_eq!(
        read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
    assert!(scratch.is_empty());
}

#[test]
fn unterminated_partial_prefix_before_valid_frame_survives() {
    let msg = DaemonToWorkerMsg::ShowPanel;
    let valid = encode_ipc_frame(&msg).unwrap_or_default();
    let mut wire = b"CBX_IPC_".to_vec();
    wire.extend_from_slice(valid.as_bytes());
    let mut cursor = Cursor::new(wire);
    let mut scratch = Vec::new();
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Frame(msg))
    );
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
    assert!(scratch.is_empty());
}

#[test]
fn crlf_frames_survive_byte_reader() {
    let msg = DaemonToWorkerMsg::PausedChanged { paused: true };
    let encoded = encode_ipc_frame(&msg).unwrap_or_default();
    let crlf_wire = format!("{}\r\n", encoded.trim_end_matches('\n'));
    let mut cursor = Cursor::new(crlf_wire.into_bytes());
    let mut scratch = Vec::new();
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Frame(msg))
    );
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
    assert!(scratch.is_empty());
}

#[test]
fn dek_hex_length_and_case_equivalence_boundaries() {
    let zeros = "0".repeat(64);
    assert_eq!(decode_dek_hex(&zeros).as_deref(), Some(&[0u8; 32]));

    for bad in [
        String::new(),
        "a".to_owned(),
        "0".repeat(63),
        "0".repeat(65),
        "0".repeat(62),
        "0".repeat(66),
    ] {
        assert!(decode_dek_hex(&bad).is_none(), "len={}", bad.len());
    }

    let lower = "0123456789abcdef".repeat(4);
    let upper = lower.to_ascii_uppercase();
    let mixed = "0123456789AbCdEf".repeat(4);
    let expected = decode_dek_hex(&lower);
    assert!(expected.is_some());
    assert_eq!(decode_dek_hex(&upper), expected);
    assert_eq!(decode_dek_hex(&mixed), expected);

    let encoded = encode_dek_hex(&decode_dek_hex(&upper).unwrap_or_default());
    assert_eq!(encoded.as_str(), lower);
    assert_eq!(encoded.len(), 64);
    assert!(
        encoded
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "encode_dek_hex must emit lowercase hex"
    );

    // Surrounding whitespace is trimmed before the strict 64-character check.
    assert!(decode_dek_hex(&format!("  {lower}\n")).is_some());

    // Invalid non-hex characters in either nibble position are rejected.
    for bad_hex in [
        format!("g{}", "0".repeat(63)),
        format!("{}z", "0".repeat(63)),
        format!("{} ", "0".repeat(63)),
    ] {
        assert!(decode_dek_hex(&bad_hex).is_none());
    }
}

#[test]
fn counterexample_worker_ready_handshake_rejects_version_protocol_and_legacy_empty_versions() {
    assert!(worker_ready_matches_daemon(
        "0.8.23",
        WORKER_IPC_PROTOCOL_VERSION,
        "0.8.23",
        WORKER_IPC_PROTOCOL_VERSION
    ));
    assert!(!worker_ready_matches_daemon(
        "0.8.22",
        WORKER_IPC_PROTOCOL_VERSION,
        "0.8.23",
        WORKER_IPC_PROTOCOL_VERSION
    ));
    assert!(!worker_ready_matches_daemon(
        "0.8.23",
        WORKER_IPC_PROTOCOL_VERSION + 1,
        "0.8.23",
        WORKER_IPC_PROTOCOL_VERSION
    ));
    assert!(!worker_ready_matches_daemon(
        "",
        WORKER_IPC_PROTOCOL_VERSION,
        "0.8.23",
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
        WORKER_IPC_PROTOCOL_VERSION,
        "",
        WORKER_IPC_PROTOCOL_VERSION
    ));
}

#[test]
fn counterexample_malformed_frames_and_unterminated_prefix_never_decode() {
    for malformed in [
        "CBX_IPC_V1:\n",
        "CBX_IPC_V1:{}\n",
        "CBX_IPC_V1:{\"type\":\"command\"}\n",
        "CBX_IPC_V1:{\"type\":\"command\",\"req_id\":1,\"command\":{\"cmd\":\"unknown\"}}\n",
        "CBX_IPC_V1:{\"type\":\"notice\",\"notice\":{\"notice\":\"ready\"",
        "CBX_IPC_V1:null\n",
        " CBX_IPC_V1:{\"type\":\"shutdown\"}\n",
    ] {
        assert!(
            decode_ipc_frame::<WorkerToDaemonMsg>(malformed).is_none(),
            "malformed frame decoded: {malformed:?}"
        );
    }

    // A line holding only a prefix (no JSON) followed by a valid frame on the next line still
    // discards the bad record and delivers the next valid frame.
    let valid_msg = DaemonToWorkerMsg::Shutdown;
    let valid = encode_ipc_frame(&valid_msg).unwrap_or_default();
    let mut wire = b"CBX_IPC_V1:".to_vec();
    wire.push(b'\n');
    wire.extend_from_slice(valid.as_bytes());
    let mut cursor = Cursor::new(wire);
    let mut scratch = Vec::new();
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::IgnoredNoise)
    );
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Frame(valid_msg))
    );
    assert_eq!(
        read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut cursor, &mut scratch).ok(),
        Some(IpcFrameRead::Eof)
    );
}

#[test]
fn autofill_action_opcode_mapping_preserves_all_variants_and_defaults_unknown_to_full() {
    for (action, code) in [
        (AutofillAction::FullSequence, 0u8),
        (AutofillAction::UsernameOnly, 1u8),
        (AutofillAction::PasswordOnly, 2u8),
    ] {
        assert_eq!(encode_autofill_action(action), code);
        assert_eq!(decode_autofill_action(code), action);
    }
    for unknown in [3u8, 4, 127, 255] {
        assert_eq!(
            decode_autofill_action(unknown),
            AutofillAction::FullSequence
        );
    }
}

#[test]
fn transient_autofill_secret_builds_daemon_side_secret_detail() {
    let secret = build_transient_autofill_secret(
        ZeroizedString::from("alice@example.com"),
        ZeroizedString::from("s3cr3t"),
        Some(ZeroizedString::from("JBSWY3DPEHPK3PXP")),
        true,
    );
    assert_eq!(secret.username, "alice@example.com");
    assert_eq!(secret.password, "s3cr3t");
    assert_eq!(secret.totp_secret, "JBSWY3DPEHPK3PXP");
    assert_eq!(secret.category, VaultCategory::Common);
    assert!(secret.auto_submit);
    assert_eq!(secret.id, cbx_domain::VaultEntryId(0));
    assert!(secret.title.is_empty());
    assert!(secret.login_url.is_empty());
    assert!(secret.note.is_empty());
}
