//! Byte-exact IPC v2 wire compatibility tests against frozen golden fixtures.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use cbx_ipc::ipc::{
    DaemonCommand, DaemonNotice, DaemonToWorkerMsg, IPC_FRAME_PREFIX, IpcFrameRead,
    WORKER_IPC_PROTOCOL_VERSION, WorkerToDaemonMsg, ZeroizedString, decode_ipc_frame,
    encode_ipc_frame, read_next_ipc_frame,
};

fn load_golden_fixture() -> BTreeMap<String, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ipc_v2_golden.txt");
    let raw = fs::read_to_string(path).unwrap_or_default();
    let mut fixture = BTreeMap::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once('=') {
            fixture.insert(key.trim().to_owned(), value.trim().to_owned());
        }
    }
    fixture
}

fn assert_golden_roundtrip<T>(fixture: &BTreeMap<String, String>, key: &str, msg: &T)
where
    T: serde::Serialize + for<'de> serde::Deserialize<'de> + PartialEq + Clone + std::fmt::Debug,
{
    let expected_payload = fixture.get(key).cloned().unwrap_or_default();
    assert!(
        !expected_payload.is_empty(),
        "missing golden fixture entry `{key}`"
    );
    assert!(
        expected_payload.starts_with(IPC_FRAME_PREFIX),
        "golden fixture `{key}` must start with the wire prefix"
    );
    let encoded = encode_ipc_frame(msg).unwrap_or_default();
    let expected_frame = format!("{expected_payload}\n");
    assert_eq!(
        encoded.as_str(),
        expected_frame.as_str(),
        "encoded frame drifted from golden fixture `{key}`"
    );
    assert_eq!(
        decode_ipc_frame::<T>(&expected_frame),
        Some(msg.clone()),
        "golden fixture `{key}` failed to decode back to the expected message"
    );
    assert_eq!(
        decode_ipc_frame::<T>(&expected_payload),
        Some(msg.clone()),
        "golden fixture `{key}` without LF must still decode"
    );
    let mut cursor = std::io::Cursor::new(expected_frame.as_bytes().to_vec());
    let mut scratch = Vec::new();
    let read = read_next_ipc_frame::<_, T>(&mut cursor, &mut scratch)
        .ok()
        .and_then(|frame| match frame {
            IpcFrameRead::Frame(msg) => Some(msg),
            IpcFrameRead::IgnoredNoise | IpcFrameRead::Eof => None,
        });
    assert_eq!(
        read,
        Some(msg.clone()),
        "golden fixture `{key}` must survive the byte frame reader"
    );
    assert!(scratch.is_empty());
}

#[test]
fn golden_ipc_v2_frames_match_baseline_wire_bytes_exactly() {
    let fixture = load_golden_fixture();
    assert_eq!(
        fixture.len(),
        4,
        "golden fixture must contain exactly four representative frames"
    );

    assert_golden_roundtrip::<DaemonToWorkerMsg>(
        &fixture,
        "daemon_to_worker_ack",
        &DaemonToWorkerMsg::Ack {
            req_id: 42,
            ok: true,
            error: None,
        },
    );

    assert_golden_roundtrip::<WorkerToDaemonMsg>(
        &fixture,
        "worker_to_daemon_write_confidential_text",
        &WorkerToDaemonMsg::Command {
            req_id: 42,
            command: DaemonCommand::WriteConfidentialText {
                secret: ZeroizedString::from("top-secret"),
            },
        },
    );

    assert_golden_roundtrip::<WorkerToDaemonMsg>(
        &fixture,
        "worker_to_daemon_ready",
        &WorkerToDaemonMsg::Notice {
            notice: DaemonNotice::Ready {
                app_version: "0.8.23".to_owned(),
                protocol_version: WORKER_IPC_PROTOCOL_VERSION,
            },
        },
    );

    assert_golden_roundtrip::<WorkerToDaemonMsg>(
        &fixture,
        "worker_to_daemon_relaunch_daemon",
        &WorkerToDaemonMsg::Command {
            req_id: 7,
            command: DaemonCommand::RelaunchDaemon {
                target_exe: Some("/opt/ClipboardX.AppImage".to_owned()),
            },
        },
    );
}
