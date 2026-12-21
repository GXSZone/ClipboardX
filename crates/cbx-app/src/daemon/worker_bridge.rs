//! Ephemeral UI worker client side of the anonymous stdio pipe RPC channel.
//!
//! Sends clipboard writes, confidential scrubs, auto-paste commands, vault session handoffs,
//! and config reloads to the resident thin daemon while receiving live push events (`ShowPanel`,
//! `TogglePanel`, `OpenSettings`, `HistoryUpdated`, `Shutdown`) on a dedicated reader thread.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use cbx_model::{
    ClipboardPayload, ClipboardWriteBatch, ForegroundWindowToken, PlatformError, SettingsTab,
    VaultSecretDetail,
};
use cbx_platform::AutofillAction;
use zeroize::Zeroizing;

use super::ipc::{
    DaemonCommand, DaemonNotice, DaemonToWorkerMsg, IpcFrameRead, WorkerToDaemonMsg,
    ZeroizedString, decode_dek_hex, encode_autofill_action, encode_dek_hex, encode_ipc_frame,
    read_next_ipc_frame,
};

const RPC_ACK_TIMEOUT: Duration = Duration::from_millis(2_000);
const WRITE_FRAME_TIMEOUT: Duration = Duration::from_millis(500);

/// Push notifications received from the parent thin daemon over `stdin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerPushEvent {
    ShowPanel,
    TogglePanel,
    TogglePanelReleased,
    ToggleCompact,
    AdvancePasteQueue,
    QueueClipCaptured(i64),
    HotkeyIssue(Option<String>),
    OpenSettings(Option<SettingsTab>),
    HistoryUpdated,
    PausedChanged(bool),
    IgnoreNextCopyChanged(bool),
    VaultLocked,
    Shutdown,
    ParentDisconnected,
}

struct WriterFrame {
    bytes: Vec<u8>,
    done: SyncSender<Result<(), String>>,
}

/// Outcome of attempting to enqueue and flush one IPC frame.
enum FrameSendOutcome {
    /// Writer thread confirmed the frame was flushed to the pipe.
    Delivered,
    /// Frame could not be enqueued or the writer failed; nothing more will be delivered.
    Failed(PlatformError),
    /// Write wait elapsed, but the frame remains queued and may still be flushed later.
    TimedOut,
}

enum PendingReply {
    Ack(Result<(), PlatformError>),
    VaultDek(Option<(Zeroizing<[u8; 32]>, Option<u64>)>),
}

#[derive(Default)]
struct PendingState {
    disconnected: bool,
    waiters: HashMap<u64, SyncSender<PendingReply>>,
}

/// Thread-safe RPC client owned by an ephemeral `--ui-worker` process.
pub struct WorkerIpcClient {
    writer_tx: SyncSender<WriterFrame>,
    next_req_id: AtomicU64,
    pending: Arc<Mutex<PendingState>>,
}

/// Categorized failure returned when requesting the resident thin daemon to relaunch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelaunchRequestError {
    /// IPC pipe was already disconnected or writing the frame failed before delivery.
    NotDelivered(String),
    /// Frame was written to the daemon pipe, but waiting for acknowledgement timed out or the
    /// channel closed before an acknowledgement arrived (daemon may already be restarting).
    AckUncertain(String),
    /// Daemon received the request and explicitly returned an error acknowledgement.
    Rejected(String),
}

impl std::fmt::Display for RelaunchRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotDelivered(msg) | Self::AckUncertain(msg) | Self::Rejected(msg) => {
                f.write_str(msg)
            }
        }
    }
}

impl WorkerIpcClient {
    /// Connects to parent daemon `stdin`/`stdout` pipes and starts the background reader thread
    /// dispatching push events through `on_push`.
    pub fn connect(on_push: Arc<dyn Fn(WorkerPushEvent) + Send + Sync + 'static>) -> Arc<Self> {
        let reader = BufReader::new(io::stdin());
        Self::connect_streams(reader, io::stdout(), on_push)
    }

    /// Connects over arbitrary bidirectional byte streams, enabling deterministic in-process
    /// protocol verification alongside production stdio pipes.
    pub(crate) fn connect_streams<R, W>(
        mut reader: R,
        writer: W,
        on_push: Arc<dyn Fn(WorkerPushEvent) + Send + Sync + 'static>,
    ) -> Arc<Self>
    where
        R: BufRead + Send + 'static,
        W: Write + Send + 'static,
    {
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let pending_reader = Arc::clone(&pending);

        let pending_on_err = Arc::clone(&pending);
        let on_push_on_err = Arc::clone(&on_push);
        if let Err(err) = thread::Builder::new()
            .name("clipboardx-worker-ipc-rx".to_owned())
            .spawn(move || {
                let mut scratch = Vec::with_capacity(1024);
                loop {
                    match read_next_ipc_frame::<_, DaemonToWorkerMsg>(&mut reader, &mut scratch) {
                        Ok(IpcFrameRead::IgnoredNoise) => continue,
                        Ok(IpcFrameRead::Eof) | Err(_) => {
                            on_push(WorkerPushEvent::ParentDisconnected);
                            if let Ok(mut state) = pending_reader.lock() {
                                state.disconnected = true;
                                state.waiters.clear();
                            }
                            break;
                        }
                        Ok(IpcFrameRead::Frame(msg)) => match msg {
                            DaemonToWorkerMsg::Ack { req_id, ok, error } => {
                                let reply = if ok {
                                    Ok(())
                                } else {
                                    Err(PlatformError::clipboard(error.unwrap_or_else(|| {
                                        "daemon clipboard operation failed".to_owned()
                                    })))
                                };
                                if let Ok(mut state) = pending_reader.lock()
                                    && let Some(tx) = state.waiters.remove(&req_id)
                                {
                                    let _ = tx.send(PendingReply::Ack(reply));
                                }
                            }
                            DaemonToWorkerMsg::VaultDekReply {
                                req_id,
                                dek_hex,
                                remaining_ttl_ms,
                            } => {
                                let decoded = dek_hex
                                    .as_deref()
                                    .and_then(decode_dek_hex)
                                    .map(|dek| (dek, remaining_ttl_ms));
                                if let Ok(mut state) = pending_reader.lock()
                                    && let Some(tx) = state.waiters.remove(&req_id)
                                {
                                    let _ = tx.send(PendingReply::VaultDek(decoded));
                                }
                            }
                            DaemonToWorkerMsg::VaultLocked => {
                                on_push(WorkerPushEvent::VaultLocked);
                            }
                            DaemonToWorkerMsg::ShowPanel => {
                                on_push(WorkerPushEvent::ShowPanel);
                            }
                            DaemonToWorkerMsg::TogglePanel => {
                                on_push(WorkerPushEvent::TogglePanel);
                            }
                            DaemonToWorkerMsg::TogglePanelReleased => {
                                on_push(WorkerPushEvent::TogglePanelReleased);
                            }
                            DaemonToWorkerMsg::ToggleCompact => {
                                on_push(WorkerPushEvent::ToggleCompact);
                            }
                            DaemonToWorkerMsg::AdvancePasteQueue => {
                                on_push(WorkerPushEvent::AdvancePasteQueue);
                            }
                            DaemonToWorkerMsg::QueueClipCaptured { item_id } => {
                                on_push(WorkerPushEvent::QueueClipCaptured(item_id));
                            }
                            DaemonToWorkerMsg::HotkeyIssue { message } => {
                                on_push(WorkerPushEvent::HotkeyIssue(message));
                            }
                            DaemonToWorkerMsg::OpenSettings { tab } => {
                                on_push(WorkerPushEvent::OpenSettings(tab));
                            }
                            DaemonToWorkerMsg::HistoryUpdated => {
                                on_push(WorkerPushEvent::HistoryUpdated);
                            }
                            DaemonToWorkerMsg::PausedChanged { paused } => {
                                on_push(WorkerPushEvent::PausedChanged(paused));
                            }
                            DaemonToWorkerMsg::IgnoreNextCopyChanged { armed } => {
                                on_push(WorkerPushEvent::IgnoreNextCopyChanged(armed));
                            }
                            DaemonToWorkerMsg::Shutdown => {
                                on_push(WorkerPushEvent::Shutdown);
                                if let Ok(mut state) = pending_reader.lock() {
                                    state.disconnected = true;
                                    state.waiters.clear();
                                }
                                break;
                            }
                        },
                    }
                }
            })
        {
            tracing::error!(
                error = %err,
                "failed to spawn worker IPC receiver thread; marking bridge disconnected"
            );
            if let Ok(mut state) = pending_on_err.lock() {
                state.disconnected = true;
                state.waiters.clear();
            }
            on_push_on_err(WorkerPushEvent::ParentDisconnected);
        }

        // Dedicated writer thread: callers never block on a stalled pipe or writer lock.
        let (writer_tx, writer_rx) = mpsc::sync_channel::<WriterFrame>(128);
        if let Err(err) = thread::Builder::new()
            .name("clipboardx-worker-ipc-tx".to_owned())
            .spawn(move || {
                let mut writer = writer;
                for frame in writer_rx {
                    let result = writer
                        .write_all(&frame.bytes)
                        .and_then(|()| writer.flush())
                        .map_err(|err| err.to_string());
                    let failed = result.is_err();
                    let _ = frame.done.send(result);
                    if failed {
                        break;
                    }
                }
            })
        {
            tracing::error!(error = %err, "failed to spawn worker IPC writer thread");
        }

        Arc::new(Self {
            writer_tx,
            next_req_id: AtomicU64::new(1),
            pending,
        })
    }

    fn send_msg(&self, msg: &WorkerToDaemonMsg) -> Result<(), PlatformError> {
        match self.send_msg_outcome(msg) {
            FrameSendOutcome::Delivered => Ok(()),
            FrameSendOutcome::Failed(err) => Err(err),
            FrameSendOutcome::TimedOut => Err(PlatformError::ack_uncertain(
                "timed out writing worker IPC frame; the queued frame may still be delivered"
                    .to_owned(),
            )),
        }
    }

    /// Enqueues one frame on the dedicated writer thread and waits up to
    /// [`WRITE_FRAME_TIMEOUT`]. A timeout is reported separately from a hard failure because the
    /// frame stays in the writer queue and may still reach the daemon once the pipe drains.
    fn send_msg_outcome(&self, msg: &WorkerToDaemonMsg) -> FrameSendOutcome {
        let frame = match encode_ipc_frame(msg) {
            Ok(frame) => frame,
            Err(err) => {
                return FrameSendOutcome::Failed(PlatformError::clipboard(format!(
                    "encode IPC frame failed: {err}"
                )));
            }
        };
        let (done_tx, done_rx) = mpsc::sync_channel::<Result<(), String>>(1);
        if let Err(err) = self.writer_tx.try_send(WriterFrame {
            bytes: frame.as_bytes().to_vec(),
            done: done_tx,
        }) {
            return FrameSendOutcome::Failed(match err {
                mpsc::TrySendError::Full(_) => PlatformError::clipboard(
                    "worker IPC write queue full (daemon not reading)".to_owned(),
                ),
                mpsc::TrySendError::Disconnected(_) => {
                    PlatformError::clipboard("worker IPC writer disconnected".to_owned())
                }
            });
        }
        match done_rx.recv_timeout(WRITE_FRAME_TIMEOUT) {
            Ok(Ok(())) => FrameSendOutcome::Delivered,
            Ok(Err(err)) => FrameSendOutcome::Failed(PlatformError::clipboard(format!(
                "write worker IPC failed: {err}"
            ))),
            Err(mpsc::RecvTimeoutError::Timeout) => FrameSendOutcome::TimedOut,
            Err(mpsc::RecvTimeoutError::Disconnected) => FrameSendOutcome::Failed(
                PlatformError::clipboard("worker IPC writer disconnected".to_owned()),
            ),
        }
    }

    /// Sends an ACK-mandatory [`DaemonCommand`] over the pipe and waits for the correlated
    /// `DaemonToWorkerMsg::Ack` reply.
    pub fn send_command(&self, command: DaemonCommand) -> Result<(), PlatformError> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = mpsc::sync_channel::<PendingReply>(1);
        {
            let mut state = self.pending.lock().map_err(|_| {
                PlatformError::clipboard("worker IPC pending lock poisoned".to_owned())
            })?;
            if state.disconnected {
                return Err(PlatformError::clipboard(
                    "parent daemon IPC channel disconnected".to_owned(),
                ));
            }
            state.waiters.insert(req_id, tx);
        }
        let msg = WorkerToDaemonMsg::Command { req_id, command };
        match self.send_msg_outcome(&msg) {
            FrameSendOutcome::Delivered => {}
            FrameSendOutcome::Failed(err) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                return Err(err);
            }
            FrameSendOutcome::TimedOut => {
                // The frame is already queued and the writer thread may still flush it once the
                // pipe drains. Never report "not delivered": wait for the correlated ACK within
                // the same budget, otherwise report AckUncertain so callers (e.g. the sequential
                // paste queue) do not retry a command that can still execute twice.
                return match rx.recv_timeout(RPC_ACK_TIMEOUT) {
                    Ok(PendingReply::Ack(res)) => res,
                    Ok(PendingReply::VaultDek(_)) => Err(PlatformError::ack_uncertain(
                        "unexpected IPC reply type after delayed write".to_owned(),
                    )),
                    Err(_) => {
                        if let Ok(mut state) = self.pending.lock() {
                            state.waiters.remove(&req_id);
                        }
                        Err(PlatformError::ack_uncertain(
                            "write timed out and no daemon acknowledgement arrived; the command may still execute"
                                .to_owned(),
                        ))
                    }
                };
            }
        }
        match rx.recv_timeout(RPC_ACK_TIMEOUT) {
            Ok(PendingReply::Ack(res)) => res,
            Ok(PendingReply::VaultDek(_)) => Err(PlatformError::clipboard(
                "unexpected IPC reply type".to_owned(),
            )),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                Err(PlatformError::ack_uncertain(
                    "timed out waiting for daemon clipboard acknowledgement".to_owned(),
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                Err(PlatformError::ack_uncertain(
                    "daemon IPC disconnected while waiting for acknowledgement".to_owned(),
                ))
            }
        }
    }

    /// Sends a one-way [`DaemonNotice`] over the pipe without awaiting an acknowledgement.
    pub fn send_notice(&self, notice: DaemonNotice) -> Result<(), PlatformError> {
        self.send_msg(&WorkerToDaemonMsg::Notice { notice })
    }

    pub fn send_ready(&self) {
        let _ = self.send_notice(DaemonNotice::Ready {
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol_version: super::ipc::WORKER_IPC_PROTOCOL_VERSION,
        });
    }

    pub fn write_clipboard_batch(&self, batch: &ClipboardWriteBatch) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::WriteClipboardBatch {
            batch: batch.clone(),
        })
    }

    pub fn write_clipboard_payload(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::WriteClipboardPayload {
            payload: payload.clone(),
        })
    }

    pub fn write_confidential_text(&self, secret: &str) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::WriteConfidentialText {
            secret: ZeroizedString::from(secret),
        })
    }

    pub fn auto_paste(&self, target: Option<ForegroundWindowToken>, label: &str) {
        let _ = self.send_notice(DaemonNotice::AutoPaste {
            target,
            label: label.to_owned(),
        });
    }

    /// Synchronously dispatches auto-paste to the resident daemon and waits for execution
    /// acknowledgement so callers like the sequential paste queue only advance on confirmed delivery.
    pub fn auto_paste_checked(
        &self,
        target: Option<ForegroundWindowToken>,
        label: &str,
    ) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::AutoPasteChecked {
            target,
            label: label.to_owned(),
        })
    }

    pub fn vault_autofill(
        &self,
        target: Option<ForegroundWindowToken>,
        secret: &VaultSecretDetail,
        action: AutofillAction,
        restore_clipboard: bool,
    ) -> Result<(), PlatformError> {
        let totp_code = (!secret.totp_secret.is_empty())
            .then(|| ZeroizedString::from(secret.totp_secret.as_str()));
        self.send_notice(DaemonNotice::VaultAutofill {
            target,
            username: ZeroizedString::from(secret.username.as_str()),
            password: ZeroizedString::from(secret.password.as_str()),
            totp_code,
            auto_submit: secret.auto_submit,
            action_code: encode_autofill_action(action),
            restore_clipboard,
        })
    }

    pub fn cache_vault_dek(&self, dek: &[u8; 32]) {
        let hex = encode_dek_hex(dek);
        let _ = self.send_notice(DaemonNotice::CacheVaultDek {
            dek_hex: ZeroizedString::from_zeroizing(hex),
        });
    }

    pub fn query_vault_dek(&self) -> Option<(Zeroizing<[u8; 32]>, Option<u64>)> {
        let req_id = self.next_req_id.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = mpsc::sync_channel::<PendingReply>(1);
        {
            let mut state = self.pending.lock().ok()?;
            if state.disconnected {
                return None;
            }
            state.waiters.insert(req_id, tx);
        }
        if self
            .send_msg(&WorkerToDaemonMsg::QueryVaultDek { req_id })
            .is_err()
        {
            if let Ok(mut state) = self.pending.lock() {
                state.waiters.remove(&req_id);
            }
            return None;
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(PendingReply::VaultDek(dek)) => dek,
            _ => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                None
            }
        }
    }

    pub fn touch_vault_activity(&self) {
        let _ = self.send_notice(DaemonNotice::TouchVaultActivity);
    }

    pub fn lock_vault_session(&self) {
        let _ = self.send_notice(DaemonNotice::LockVaultSession);
    }

    pub fn reload_config(&self, required_hotkey_slot: Option<&str>) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::ReloadConfig {
            required_hotkey_slot: required_hotkey_slot.map(str::to_owned),
        })
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::SetPaused { paused })
    }

    pub fn arm_ignore_next_copy(&self) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::ArmIgnoreNextCopy)
    }

    /// Blocks until the parent daemon acknowledges that all previously written FIFO frames
    /// (`AutoPaste`, `VaultAutofill`, `ReloadConfig`, `CacheVaultDek`, etc.) have been received
    /// and processed, preventing tail-frame truncation right before ephemeral worker exit.
    pub fn sync_barrier(&self) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::SyncBarrier)
    }

    /// Requests the resident thin daemon to take over standby duties (displaying the native
    /// zero-GPU mini-capsule at `capsule_bounds` when docked) and waits for confirmation so
    /// the ephemeral UI worker can exit with zero visual flicker.
    pub fn prepare_standby_handoff(
        &self,
        show_native_capsule: bool,
        capsule_bounds: Option<(i32, i32, i32, i32)>,
        is_dark: bool,
    ) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::PrepareStandbyHandoff {
            show_native_capsule,
            capsule_bounds,
            is_dark,
        })
    }

    /// Pushes the active sequential paste-queue badge count to the resident daemon's native capsule.
    pub fn notify_paste_queue_changed(&self, remaining: usize) {
        let _ = self.send_notice(DaemonNotice::PasteQueueChanged { remaining });
    }

    /// Synchronizes continuous sequential paste-queue copy-capture recording with the resident daemon
    /// and waits for acknowledgement so UI state never diverges from daemon capture behavior.
    pub fn set_paste_queue_recording(&self, enabled: bool) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::SetPasteQueueRecording { enabled })
    }

    /// Requests the resident thin daemon to exit immediately after flushing state so a staged
    /// update installer can replace binaries without lock contention.
    pub fn quit_for_update(&self) -> Result<(), PlatformError> {
        self.send_command(DaemonCommand::QuitForUpdate)
    }

    pub fn quit_daemon(&self) {
        let _ = self.send_notice(DaemonNotice::QuitDaemon);
    }

    /// Synchronously arms a clean post-lock-release relaunch on the resident thin daemon (with an
    /// optional swapped target executable/AppImage path) and waits for daemon acknowledgment,
    /// distinguishing undelivered IPC writes from post-write acknowledgement uncertainty.
    pub fn relaunch_daemon(&self, target_exe: Option<&Path>) -> Result<(), RelaunchRequestError> {
        let target_str = target_exe.map(|p| p.to_string_lossy().into_owned());
        let req_id = self.next_req_id.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = mpsc::sync_channel::<PendingReply>(1);
        {
            let mut state = self.pending.lock().map_err(|_| {
                RelaunchRequestError::NotDelivered("worker IPC pending lock poisoned".to_owned())
            })?;
            if state.disconnected {
                return Err(RelaunchRequestError::NotDelivered(
                    "parent daemon IPC channel disconnected".to_owned(),
                ));
            }
            state.waiters.insert(req_id, tx);
        }
        let msg = WorkerToDaemonMsg::Command {
            req_id,
            command: DaemonCommand::RelaunchDaemon {
                target_exe: target_str,
            },
        };
        match self.send_msg_outcome(&msg) {
            FrameSendOutcome::Delivered => {}
            FrameSendOutcome::Failed(err) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                return Err(RelaunchRequestError::NotDelivered(err.to_string()));
            }
            FrameSendOutcome::TimedOut => {
                // Queued frame may still be flushed by the writer thread; fall through to wait
                // for the correlated ACK instead of misreporting it as undelivered.
            }
        }
        match rx.recv_timeout(RPC_ACK_TIMEOUT) {
            Ok(PendingReply::Ack(Ok(()))) => Ok(()),
            Ok(PendingReply::Ack(Err(err))) => Err(RelaunchRequestError::Rejected(err.to_string())),
            Ok(PendingReply::VaultDek(_)) => Err(RelaunchRequestError::AckUncertain(
                "unexpected IPC reply while awaiting relaunch acknowledgement".to_owned(),
            )),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                Err(RelaunchRequestError::AckUncertain(
                    "timed out waiting for daemon relaunch acknowledgement".to_owned(),
                ))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if let Ok(mut state) = self.pending.lock() {
                    state.waiters.remove(&req_id);
                }
                Err(RelaunchRequestError::AckUncertain(
                    "daemon IPC closed before relaunch acknowledgement arrived".to_owned(),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::mpsc::{self, Receiver, Sender};

    struct ChannelWriter {
        tx: Sender<Vec<u8>>,
    }

    impl Write for ChannelWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.tx
                .send(buf.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "channel closed"))?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct ChannelReader {
        rx: Receiver<Vec<u8>>,
        buf: Vec<u8>,
        offset: usize,
    }

    impl ChannelReader {
        fn new(rx: Receiver<Vec<u8>>) -> Self {
            Self {
                rx,
                buf: Vec::new(),
                offset: 0,
            }
        }
    }

    impl Read for ChannelReader {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            if self.offset >= self.buf.len() {
                match self.rx.recv() {
                    Ok(next) => {
                        self.buf = next;
                        self.offset = 0;
                    }
                    Err(_) => return Ok(0),
                }
            }
            let avail = &self.buf[self.offset..];
            let n = avail.len().min(out.len());
            out[..n].copy_from_slice(&avail[..n]);
            self.offset += n;
            Ok(n)
        }
    }

    #[test]
    fn sync_barrier_guarantees_fifo_delivery_of_preceding_tail_frames_before_exit() {
        let (w2d_tx, w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        let observed_events = Arc::new(Mutex::new(Vec::<WorkerPushEvent>::new()));
        let observed_cb = Arc::clone(&observed_events);

        let daemon_received = Arc::new(Mutex::new(Vec::<String>::new()));
        let daemon_log = Arc::clone(&daemon_received);
        let daemon_thread = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx));
            let mut writer = ChannelWriter { tx: d2w_tx };
            let mut scratch = Vec::new();
            // Inject stray non-UTF-8 + Vulkan/Mesa driver noise before real replies.
            let _ = writer.write_all(b"\xff\xfeMESA-INTEL: warning: non-utf8 stdout noise\n");
            let _ = writer.write_all(b"CBX_IPC_V1:{truncated-json\n");
            loop {
                match read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch) {
                    Ok(IpcFrameRead::IgnoredNoise) => continue,
                    Ok(IpcFrameRead::Eof) | Err(_) => break,
                    Ok(IpcFrameRead::Frame(msg)) => match msg {
                        WorkerToDaemonMsg::Notice {
                            notice: DaemonNotice::AutoPaste { label, .. },
                        } => {
                            if let Ok(mut log) = daemon_log.lock() {
                                log.push(format!("auto_paste:{label}"));
                            }
                        }
                        WorkerToDaemonMsg::Command {
                            req_id,
                            command: DaemonCommand::ReloadConfig { .. },
                        } => {
                            if let Ok(mut log) = daemon_log.lock() {
                                log.push("reload_config".to_owned());
                            }
                            let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                                req_id,
                                ok: true,
                                error: None,
                            })
                            .unwrap_or_default();
                            let _ = writer.write_all(ack.as_bytes());
                        }
                        WorkerToDaemonMsg::Notice {
                            notice: DaemonNotice::CacheVaultDek { .. },
                        } => {
                            if let Ok(mut log) = daemon_log.lock() {
                                log.push("cache_dek".to_owned());
                            }
                        }
                        WorkerToDaemonMsg::Command {
                            req_id,
                            command: DaemonCommand::SyncBarrier,
                        } => {
                            if let Ok(mut log) = daemon_log.lock() {
                                log.push(format!("barrier:{req_id}"));
                            }
                            let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                                req_id,
                                ok: true,
                                error: None,
                            })
                            .unwrap_or_default();
                            let _ = writer.write_all(ack.as_bytes());
                        }
                        _ => {}
                    },
                }
            }
        });

        let client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            ChannelWriter { tx: w2d_tx },
            Arc::new(move |ev| {
                if let Ok(mut list) = observed_cb.lock() {
                    list.push(ev);
                }
            }),
        );

        client.cache_vault_dek(&[0x5A; 32]);
        assert!(client.reload_config(None).is_ok());
        client.auto_paste(Some(ForegroundWindowToken(77)), "paste-clip");
        assert!(client.sync_barrier().is_ok());
        drop(client);
        let _ = daemon_thread.join();

        let seq = daemon_received
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(
            seq,
            vec![
                "cache_dek".to_owned(),
                "reload_config".to_owned(),
                "auto_paste:paste-clip".to_owned(),
                "barrier:2".to_owned(),
            ]
        );
    }

    #[test]
    fn parent_disconnect_unblocks_in_flight_sync_barrier_without_deadlock() {
        let (w2d_tx, _w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        let disconnected = Arc::new(Mutex::new(false));
        let disconnected_cb = Arc::clone(&disconnected);

        let client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            ChannelWriter { tx: w2d_tx },
            Arc::new(move |ev| {
                if ev == WorkerPushEvent::ParentDisconnected
                    && let Ok(mut flag) = disconnected_cb.lock()
                {
                    *flag = true;
                }
            }),
        );
        // Simulate abrupt daemon exit closing worker stdin while a barrier is awaited.
        drop(d2w_tx);
        let res = client.sync_barrier();
        assert!(res.is_err());
        assert!(client.set_paused(true).is_err());
        assert!(client.arm_ignore_next_copy().is_err());
        assert!(client.reload_config(Some("pause")).is_err());
        assert!(disconnected.lock().map(|g| *g).unwrap_or(false));
    }

    #[test]
    fn counterexample_worker_ipc_carries_vault_remaining_ttl_touch_and_lock_push() {
        let (w2d_tx, w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        let pushed_locks = Arc::new(Mutex::new(0usize));
        let pushed_locks_cb = Arc::clone(&pushed_locks);
        let saw_touch = Arc::new(Mutex::new(false));
        let saw_touch_daemon = Arc::clone(&saw_touch);

        let daemon_thread = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx));
            let mut writer = ChannelWriter { tx: d2w_tx };
            let mut scratch = Vec::new();
            loop {
                match read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch) {
                    Ok(IpcFrameRead::IgnoredNoise) => continue,
                    Ok(IpcFrameRead::Eof) | Err(_) => break,
                    Ok(IpcFrameRead::Frame(msg)) => match msg {
                        WorkerToDaemonMsg::QueryVaultDek { req_id } => {
                            let reply = encode_ipc_frame(&DaemonToWorkerMsg::VaultDekReply {
                                req_id,
                                dek_hex: Some(ZeroizedString::from_zeroizing(encode_dek_hex(
                                    &[0x33; 32],
                                ))),
                                remaining_ttl_ms: Some(12_500),
                            })
                            .unwrap_or_default();
                            let _ = writer.write_all(reply.as_bytes());
                        }
                        WorkerToDaemonMsg::Notice {
                            notice: DaemonNotice::TouchVaultActivity,
                        } => {
                            if let Ok(mut flag) = saw_touch_daemon.lock() {
                                *flag = true;
                            }
                            let push = encode_ipc_frame(&DaemonToWorkerMsg::VaultLocked)
                                .unwrap_or_default();
                            let _ = writer.write_all(push.as_bytes());
                        }
                        WorkerToDaemonMsg::Command {
                            req_id,
                            command: DaemonCommand::SyncBarrier,
                        } => {
                            let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                                req_id,
                                ok: true,
                                error: None,
                            })
                            .unwrap_or_default();
                            let _ = writer.write_all(ack.as_bytes());
                        }
                        _ => {}
                    },
                }
            }
        });

        let client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            ChannelWriter { tx: w2d_tx },
            Arc::new(move |ev| {
                if ev == WorkerPushEvent::VaultLocked
                    && let Ok(mut n) = pushed_locks_cb.lock()
                {
                    *n += 1;
                }
            }),
        );

        let handoff = client.query_vault_dek();
        assert_eq!(handoff.as_ref().map(|(d, _)| **d), Some([0x33; 32]));
        assert_eq!(handoff.as_ref().and_then(|(_, rem)| *rem), Some(12_500));

        client.touch_vault_activity();
        assert!(client.sync_barrier().is_ok());
        drop(client);
        let _ = daemon_thread.join();

        assert!(saw_touch.lock().map(|g| *g).unwrap_or(false));
        assert_eq!(pushed_locks.lock().map(|g| *g).unwrap_or(0), 1);
    }

    #[test]
    fn counterexample_relaunch_daemon_distinguishes_not_delivered_from_ack_uncertain_and_ok() {
        // 1. Disconnected outbound pipe fails as `NotDelivered` before daemon ever receives it.
        let (w2d_tx, w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (_d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        drop(w2d_rx);
        let broken_client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            ChannelWriter { tx: w2d_tx },
            Arc::new(|_| {}),
        );
        assert!(matches!(
            broken_client.relaunch_daemon(None),
            Err(RelaunchRequestError::NotDelivered(_))
        ));

        // 2. Daemon reads the relaunch frame and exits/closes the pipe without replying -> `AckUncertain`.
        let (w2d_tx2, w2d_rx2) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx2, d2w_rx2) = mpsc::channel::<Vec<u8>>();
        let saw_frame = Arc::new(Mutex::new(false));
        let saw_frame_bg = Arc::clone(&saw_frame);
        let t_uncertain = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx2));
            let mut scratch = Vec::new();
            if let Ok(IpcFrameRead::Frame(WorkerToDaemonMsg::Command {
                command: DaemonCommand::RelaunchDaemon { .. },
                ..
            })) = read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch)
                && let Ok(mut flag) = saw_frame_bg.lock()
            {
                *flag = true;
            }
            drop(d2w_tx2);
        });
        let uncertain_client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx2)),
            ChannelWriter { tx: w2d_tx2 },
            Arc::new(|_| {}),
        );
        assert!(matches!(
            uncertain_client.relaunch_daemon(Some(Path::new("/usr/local/bin/clipboardx"))),
            Err(RelaunchRequestError::AckUncertain(_))
        ));
        drop(uncertain_client);
        let _ = t_uncertain.join();
        assert!(saw_frame.lock().map(|g| *g).unwrap_or(false));

        // 3. Healthy daemon acknowledges relaunch -> `Ok(())`.
        let (w2d_tx3, w2d_rx3) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx3, d2w_rx3) = mpsc::channel::<Vec<u8>>();
        let t_ok = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx3));
            let mut writer = ChannelWriter { tx: d2w_tx3 };
            let mut scratch = Vec::new();
            if let Ok(IpcFrameRead::Frame(WorkerToDaemonMsg::Command {
                req_id,
                command: DaemonCommand::RelaunchDaemon { .. },
            })) = read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch)
            {
                let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                    req_id,
                    ok: true,
                    error: None,
                })
                .unwrap_or_default();
                let _ = writer.write_all(ack.as_bytes());
            }
        });
        let ok_client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx3)),
            ChannelWriter { tx: w2d_tx3 },
            Arc::new(|_| {}),
        );
        assert_eq!(ok_client.relaunch_daemon(None), Ok(()));
        drop(ok_client);
        let _ = t_ok.join();
    }

    #[test]
    fn counterexample_recording_auto_paste_checked_and_vault_autofill_surface_ipc_errors() {
        let (w2d_tx, w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (_d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        drop(w2d_rx);
        let broken = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            ChannelWriter { tx: w2d_tx },
            Arc::new(|_| {}),
        );
        let sample_secret = VaultSecretDetail {
            id: cbx_model::VaultEntryId(1),
            title: "GitHub".to_owned(),
            username: "alice".to_owned(),
            password: "secret".to_owned(),
            login_url: "https://github.com/login".to_owned(),
            category: cbx_model::VaultCategory::Work,
            totp_secret: String::new(),
            note: String::new(),
            auto_submit: false,
        };
        assert!(broken.set_paste_queue_recording(true).is_err());
        assert!(broken.auto_paste_checked(None, "seq").is_err());
        assert!(
            broken
                .vault_autofill(None, &sample_secret, AutofillAction::FullSequence, true)
                .is_err()
        );

        let (w2d_tx2, w2d_rx2) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx2, d2w_rx2) = mpsc::channel::<Vec<u8>>();
        let t_ok = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx2));
            let mut writer = ChannelWriter { tx: d2w_tx2 };
            let mut scratch = Vec::new();
            loop {
                match read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch) {
                    Ok(IpcFrameRead::Frame(WorkerToDaemonMsg::Command {
                        req_id,
                        command: DaemonCommand::SetPasteQueueRecording { .. },
                    })) => {
                        let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                            req_id,
                            ok: true,
                            error: None,
                        })
                        .unwrap_or_default();
                        let _ = writer.write_all(ack.as_bytes());
                    }
                    Ok(IpcFrameRead::Frame(WorkerToDaemonMsg::Command {
                        req_id,
                        command: DaemonCommand::AutoPasteChecked { .. },
                    })) => {
                        let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                            req_id,
                            ok: false,
                            error: Some("target window lost".to_owned()),
                        })
                        .unwrap_or_default();
                        let _ = writer.write_all(ack.as_bytes());
                    }
                    Ok(IpcFrameRead::Eof) | Err(_) => break,
                    _ => {}
                }
            }
        });
        let client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx2)),
            ChannelWriter { tx: w2d_tx2 },
            Arc::new(|_| {}),
        );
        assert!(client.set_paste_queue_recording(true).is_ok());
        assert!(client.auto_paste_checked(None, "seq").is_err());
        drop(client);
        let _ = t_ok.join();
    }
    /// Writer whose first flush is held until `release` is signalled, simulating a daemon pipe
    /// that is temporarily blocked while the worker writer thread is still alive.
    struct GatedWriter {
        tx: Sender<Vec<u8>>,
        release: Arc<(Mutex<bool>, std::sync::Condvar)>,
    }

    impl Write for GatedWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, cvar) = &*self.release;
            let mut released = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !*released {
                released = cvar.wait(released).unwrap_or_else(|e| e.into_inner());
            }
            self.tx
                .send(buf.to_vec())
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "channel closed"))?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn counterexample_delayed_write_then_late_ack_is_not_reported_as_plain_failure() {
        let (w2d_tx, w2d_rx) = mpsc::channel::<Vec<u8>>();
        let (d2w_tx, d2w_rx) = mpsc::channel::<Vec<u8>>();
        let release = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let release_ctl = Arc::clone(&release);

        let daemon = thread::spawn(move || {
            let mut reader = BufReader::new(ChannelReader::new(w2d_rx));
            let mut writer = ChannelWriter { tx: d2w_tx };
            let mut scratch = Vec::new();
            loop {
                match read_next_ipc_frame::<_, WorkerToDaemonMsg>(&mut reader, &mut scratch) {
                    Ok(IpcFrameRead::Frame(WorkerToDaemonMsg::Command { req_id, .. })) => {
                        let ack = encode_ipc_frame(&DaemonToWorkerMsg::Ack {
                            req_id,
                            ok: true,
                            error: None,
                        })
                        .unwrap_or_default();
                        let _ = writer.write_all(ack.as_bytes());
                    }
                    Ok(IpcFrameRead::Eof) | Err(_) => break,
                    _ => {}
                }
            }
        });

        let client = WorkerIpcClient::connect_streams(
            BufReader::new(ChannelReader::new(d2w_rx)),
            GatedWriter {
                tx: w2d_tx,
                release,
            },
            Arc::new(|_| {}),
        );

        // Release the writer shortly after WRITE_FRAME_TIMEOUT (500ms) has elapsed, well within
        // RPC_ACK_TIMEOUT: the frame is flushed late and the daemon still executes the command.
        let releaser = thread::spawn(move || {
            thread::sleep(Duration::from_millis(700));
            let (lock, cvar) = &*release_ctl;
            if let Ok(mut released) = lock.lock() {
                *released = true;
                cvar.notify_all();
            }
        });

        let res = client.set_paste_queue_recording(true);
        drop(client);
        let _ = releaser.join();
        let _ = daemon.join();
        assert!(
            res.is_ok(),
            "a delayed write followed by a real ACK must succeed, got: {res:?}"
        );
    }
}
