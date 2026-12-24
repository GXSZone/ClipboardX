//! Ephemeral `--ui-worker` child process handle, pipe IPC reader thread, and graceful teardown.

use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use super::{
    ISOLATED_SECRET_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG, UI_WORKER_CLI_FLAG, settings_tab_cli_token,
};
use cbx_domain::SettingsTab;
use cbx_ipc::ipc::{
    DaemonToWorkerMsg, IpcFrameRead, WorkerToDaemonMsg, encode_ipc_frame, read_next_ipc_frame,
};
use cbx_runtime::daemon::shared::resolve_sibling_ui_binary;

const WORKER_SHUTDOWN_GRACE: Duration = Duration::from_millis(1_500);

/// Active child handle and stdin pipe for the currently hosted ephemeral GPUI UI worker.
pub(crate) struct ActiveUiWorker {
    pub(crate) id: u64,
    pub(crate) child: Child,
    pub(crate) stdin_tx: SyncSender<Vec<u8>>,
    pub(crate) spawned_at: Instant,
    pub(crate) ready: bool,
    pub(crate) exiting: bool,
    pub(crate) used_gpu_affinity_overrides: bool,
    pub(crate) initial_settings_tab: Option<SettingsTab>,
}

/// Bounded transient retry budget when the worker's IPC write queue is momentarily full.
const WORKER_QUEUE_FULL_RETRY_BUDGET: usize = 40;

/// Enqueues one encoded frame for the UI worker. Returns `false` only when the worker pipe is
/// genuinely disconnected; a transiently full queue is retried briefly and never causes the
/// caller to retire a healthy worker.
fn enqueue_worker_frame(stdin_tx: &SyncSender<Vec<u8>>, worker_id: u64, bytes: Vec<u8>) -> bool {
    let mut pending = bytes;
    for attempt in 0..=WORKER_QUEUE_FULL_RETRY_BUDGET {
        match stdin_tx.try_send(pending) {
            Ok(()) => return true,
            Err(mpsc::TrySendError::Full(frame)) => {
                pending = frame;
                if attempt < WORKER_QUEUE_FULL_RETRY_BUDGET {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            Err(mpsc::TrySendError::Disconnected(_)) => return false,
        }
    }
    tracing::warn!(
        worker_id,
        "UI worker IPC write queue stayed full after bounded retry; dropping frame but keeping worker"
    );
    true
}

impl ActiveUiWorker {
    pub(crate) fn send(&mut self, msg: &DaemonToWorkerMsg) -> bool {
        let Ok(frame) = encode_ipc_frame(msg) else {
            return false;
        };
        enqueue_worker_frame(&self.stdin_tx, self.id, frame.as_bytes().to_vec())
    }

    pub(crate) fn send_ack<E: std::fmt::Display>(&mut self, req_id: u64, res: Result<(), E>) {
        let _ = self.send(&DaemonToWorkerMsg::Ack {
            req_id,
            ok: res.is_ok(),
            error: res.err().map(|e| e.to_string()),
        });
    }
}

/// Parameters describing an ephemeral `--ui-worker` process spawn.
pub(crate) struct UiWorkerSpawnRequest<'a> {
    pub(crate) worker_id: u64,
    pub(crate) data_dir_override: Option<&'a Path>,
    pub(crate) isolated_secret: bool,
    pub(crate) initial_settings_tab: Option<SettingsTab>,
    pub(crate) env_overrides: &'a [(String, String)],
    pub(crate) desktop: Arc<dyn cbx_platform::DesktopBackend>,
}

/// Spawns an ephemeral `--ui-worker` child process wired over stdin/stdout NDJSON frames.
pub(crate) fn spawn_ui_worker_process<FM, FE>(
    req: UiWorkerSpawnRequest<'_>,
    on_message: FM,
    on_exit: FE,
) -> Option<ActiveUiWorker>
where
    FM: Fn(u64, WorkerToDaemonMsg) + Send + 'static,
    FE: Fn(u64) + Send + 'static,
{
    let UiWorkerSpawnRequest {
        worker_id,
        data_dir_override,
        isolated_secret,
        initial_settings_tab,
        env_overrides,
        desktop,
    } = req;
    let exe = match std::env::current_exe() {
        Ok(path) => resolve_sibling_ui_binary(&path),
        Err(err) => {
            tracing::error!(error = %err, "thin daemon could not resolve current executable");
            return None;
        }
    };
    let mut cmd = Command::new(exe);
    cmd.arg(UI_WORKER_CLI_FLAG);
    if isolated_secret {
        cmd.arg(ISOLATED_SECRET_CLI_FLAG);
    }
    if let Some(dir) = data_dir_override {
        cmd.arg("--data-dir").arg(dir);
    }
    if let Some(tab) = initial_settings_tab {
        cmd.arg(OPEN_SETTINGS_CLI_FLAG)
            .arg(settings_tab_cli_token(tab));
    }
    if !env_overrides.is_empty() {
        for (k, v) in env_overrides {
            cmd.env(k, v);
        }
        let applied_keys: Vec<&str> = env_overrides.iter().map(|(k, _)| k.as_str()).collect();
        tracing::info!(
            worker_id,
            override_count = env_overrides.len(),
            keys = %applied_keys.join(","),
            "applied GPU affinity environment overrides to ephemeral UI worker"
        );
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            tracing::error!(error = %err, "thin daemon failed to spawn ephemeral UI worker");
            return None;
        }
    };
    let Some(stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<Vec<u8>>(128);
    if let Err(err) = thread::Builder::new()
        .name(format!("clipboardx-worker-tx-{worker_id}"))
        .spawn(move || {
            let mut stdin = stdin;
            for frame in stdin_rx {
                if stdin
                    .write_all(&frame)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        })
    {
        tracing::error!(
            error = %err,
            worker_id,
            "failed to spawn UI worker stdin writer thread; terminating orphan child"
        );
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    if let Err(err) = thread::Builder::new()
        .name(format!("clipboardx-worker-rx-{worker_id}"))
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut scratch = Vec::with_capacity(1024);
            loop {
                match read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch) {
                    Ok(IpcFrameRead::Frame(msg)) => {
                        on_message(worker_id, msg);
                        desktop.wake_resident_daemon_event_pump();
                    }
                    Ok(IpcFrameRead::IgnoredNoise) => {}
                    Ok(IpcFrameRead::Eof) | Err(_) => break,
                }
            }
            on_exit(worker_id);
            desktop.wake_resident_daemon_event_pump();
        })
    {
        tracing::error!(
            error = %err,
            worker_id,
            "failed to spawn UI worker stdout reader thread; terminating orphan child"
        );
        drop(stdin_tx);
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }

    Some(ActiveUiWorker {
        id: worker_id,
        child,
        stdin_tx,
        spawned_at: Instant::now(),
        ready: false,
        exiting: false,
        used_gpu_affinity_overrides: !env_overrides.is_empty(),
        initial_settings_tab,
    })
}

/// Sends a graceful shutdown message and falls back to forced termination after the grace period.
pub(crate) fn shutdown_worker_gracefully(worker: &mut ActiveUiWorker) {
    let _ = worker.send(&DaemonToWorkerMsg::Shutdown);
    let deadline = Instant::now() + WORKER_SHUTDOWN_GRACE;
    while Instant::now() < deadline {
        match worker.child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(15)),
            Err(_) => break,
        }
    }
    let _ = worker.child.kill();
    let _ = worker.child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_transient_full_worker_queue_keeps_worker_alive_and_delivers() {
        // Capacity 1; a transient burst fills it, then the reader drains shortly after.
        let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(1);
        assert!(enqueue_worker_frame(&tx, 7, b"first".to_vec()));
        let reader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(8));
            let first = rx.recv_timeout(Duration::from_millis(200));
            let second = rx.recv_timeout(Duration::from_millis(200));
            (first, second)
        });
        // Queue is momentarily full; bounded retry must succeed once the reader drains it,
        // returning true (worker healthy) instead of false (which used to retire the worker).
        let ok = enqueue_worker_frame(&tx, 7, b"second".to_vec());
        let (first, second) = reader.join().unwrap_or((
            Err(mpsc::RecvTimeoutError::Disconnected),
            Err(mpsc::RecvTimeoutError::Disconnected),
        ));
        assert!(
            ok,
            "full-then-drained queue must not be treated as a dead worker"
        );
        assert_eq!(first.ok().as_deref(), Some(&b"first"[..]));
        assert_eq!(second.ok().as_deref(), Some(&b"second"[..]));
        // Disconnected channel is still reported as a hard failure.
        let (tx2, rx2) = mpsc::sync_channel::<Vec<u8>>(1);
        drop(rx2);
        assert!(!enqueue_worker_frame(&tx2, 8, b"lost".to_vec()));
    }
}
