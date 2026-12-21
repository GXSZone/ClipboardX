//! Ephemeral `--ui-worker` child process handle, pipe IPC reader thread, and graceful teardown.

use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use super::ipc::{
    DaemonToWorkerMsg, IpcFrameRead, WorkerToDaemonMsg, encode_ipc_frame, read_next_ipc_frame,
};
use super::{
    ISOLATED_SECRET_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG, UI_WORKER_CLI_FLAG,
    resolve_sibling_ui_binary, settings_tab_cli_token,
};
use cbx_model::SettingsTab;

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

impl ActiveUiWorker {
    pub(crate) fn send(&mut self, msg: &DaemonToWorkerMsg) -> bool {
        let Ok(frame) = encode_ipc_frame(msg) else {
            return false;
        };
        match self.stdin_tx.try_send(frame.as_bytes().to_vec()) {
            Ok(()) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                tracing::warn!(
                    worker_id = self.id,
                    "UI worker IPC write queue full; dropping frame"
                );
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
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
