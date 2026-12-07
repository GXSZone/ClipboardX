mod config_persister;
mod image_cache;
mod workers;

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use clipboardx_core::{
    AppPaths, CbxArchive, CbxExportStats, CbxImportStats, ClipboardCoalescer, ClipboardService,
    CoalesceDecision, ConfigStore, VaultService,
};
use clipboardx_model::{
    AppConfig, ClipItemId, ClipKind, ClipboardPayload, ClipboardXError, ForegroundWindowToken,
    HotkeyEventKind, PasteActionMode, PlatformBridge, PlatformCapabilities, SecretStore,
    SelfUpdateStrategy, UpdateReleaseInfo, VaultEntry,
};
use clipboardx_ocr::{
    InstalledOcrPlugin, OcrPluginManager, native_provider, resolve_active_provider,
};
use clipboardx_platform::clipboard::ClipboardWatcherHandle;
use clipboardx_platform::hotkey::TriggerOutcome;
use clipboardx_platform::{
    AutofillAction, CaptureGate, DesktopPlatformBridge, HotkeyService, HotkeyTriggerStateMachine,
    NativeTrayLabels, SelfWriteSuppressor, TrayAction, TrayService, cleanup_stale_temp_drag_pngs,
    execute_account_autofill, query_active_window_info, start_clipboard_watcher,
    sync_launch_at_startup,
};
use clipboardx_storage::{BlobStore, HistoryStore, OsSecretStore, VaultStore, crypto::CryptoKeys};
use clipboardx_updater::{StagedUpdate, UpdateApplyOutcome, detect_self_update_strategy};
use gpui_kit::Image;
use rust_i18n::t;

use self::config_persister::{
    ConfigPersister, PENDING_TOAST_TTL, push_toast_to_slot, should_skip_captured_payload,
    take_fresh_toast_from_slot, toast_message_for_platform_error,
};
pub use self::image_cache::release_gpu_image;
use self::image_cache::{
    BoundedImageLruCache, MAX_FULL_IMAGE_BYTES, MAX_FULL_IMAGE_CACHE, MAX_SHARED_IMAGE_BYTES,
    MAX_SHARED_IMAGE_CACHE,
};
use self::workers::{
    spawn_background_maintenance, spawn_background_ocr_worker, spawn_manual_update_check,
    spawn_periodic_update_check, spawn_rapidocr_download, spawn_update_download,
    spawn_verify_and_paste,
};

/// Events sent from background listeners or settings window to the GPUI UI loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEvent {
    HistoryUpdated,
    ConfigUpdated,
    UpdateStateChanged,
    ToastUpdated,
    ActivateExistingInstance,
    TogglePanelFromCli,
}

/// Identifies one of the three configurable global shortcut bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeySlot {
    Toggle,
    Compact,
    Pause,
}

/// Runtime state machine for zero-telemetry background & manual software updates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(UpdateReleaseInfo),
    Downloading(UpdateReleaseInfo),
    ReadyToRestart {
        info: UpdateReleaseInfo,
        staged: StagedUpdate,
    },
    AppliedPendingRelaunch(String),
    Error(String),
}

impl UpdateStatus {
    /// Returns the active release metadata across `Available`, `Downloading`, and `ReadyToRestart`.
    pub fn release_info(&self) -> Option<&UpdateReleaseInfo> {
        match self {
            Self::Available(info) | Self::Downloading(info) | Self::ReadyToRestart { info, .. } => {
                Some(info)
            }
            _ => None,
        }
    }

    /// Returns whether an actionable update should surface subtle indicators in the UI.
    pub fn has_actionable_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_) | Self::Downloading(_) | Self::ReadyToRestart { .. }
        )
    }
}

/// Download & SHA-256 verification state machine for the optional RapidOCR ONNX plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OcrDownloadStatus {
    #[default]
    Idle,
    Downloading {
        stage: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    Error(String),
}

/// Breakdown of local encrypted storage disk usage in bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct StorageBreakdown {
    pub db_bytes: u64,
    pub blobs_bytes: u64,
    pub thumbs_bytes: u64,
}

impl StorageBreakdown {
    pub fn total_bytes(self) -> u64 {
        self.db_bytes
            .saturating_add(self.blobs_bytes)
            .saturating_add(self.thumbs_bytes)
    }
}

type UiWakeupCallback = Arc<dyn Fn() + Send + Sync>;
pub(super) type UiWakeupSlot = Arc<Mutex<Option<UiWakeupCallback>>>;
pub(super) type PendingToastSlot = Arc<Mutex<Option<(String, Instant)>>>;

pub(super) fn trigger_ui_wakeup(slot: &UiWakeupSlot) {
    let cb = slot.lock().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb();
    }
}

/// RAII scope guard incremented while an OS native modal file dialog is open so focus-blur
/// auto-hide / capsule collapse never dismisses the floating panel mid-dialog.
pub struct ModalDialogGuard {
    depth: Arc<AtomicUsize>,
}

impl ModalDialogGuard {
    fn acquire(depth: Arc<AtomicUsize>) -> Self {
        depth.fetch_add(1, Ordering::AcqRel);
        Self { depth }
    }
}

impl Drop for ModalDialogGuard {
    fn drop(&mut self) {
        let mut cur = self.depth.load(Ordering::Acquire);
        while let Err(next) = self.depth.compare_exchange_weak(
            cur,
            cur.saturating_sub(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            cur = next;
        }
    }
}

/// Shared application runtime assembling encrypted storage (`history.db` + `vault.db`),
/// core services, and cross-platform OS bridges.
pub struct AppRuntime {
    data_dir: PathBuf,
    history_db_path: PathBuf,
    vault_db_path: PathBuf,
    blobs_dir: PathBuf,
    thumbs_dir: PathBuf,
    updates_dir: PathBuf,
    config_persister: ConfigPersister,
    pub config: Arc<Mutex<AppConfig>>,
    pub service: ClipboardService,
    pub vault: VaultService,
    pub ocr_plugins: OcrPluginManager,
    ocr_tx: Sender<ClipItemId>,
    ocr_in_flight: Arc<Mutex<HashSet<ClipItemId>>>,
    ocr_download_status: Arc<Mutex<OcrDownloadStatus>>,
    update_status: Arc<Mutex<UpdateStatus>>,
    update_banner_dismissed: AtomicBool,
    modal_dialog_depth: Arc<AtomicUsize>,
    pub platform: Arc<DesktopPlatformBridge>,
    capture_gate: CaptureGate,
    pub suppressor: SelfWriteSuppressor,
    pub paused: Arc<AtomicBool>,
    pub hotkey_service: Mutex<Option<HotkeyService>>,
    pub trigger_sm: Mutex<HotkeyTriggerStateMachine>,
    pub tray: Mutex<Option<TrayService>>,
    pub last_foreground: Mutex<Option<ForegroundWindowToken>>,
    pub last_foreground_app: Mutex<Option<String>>,
    pub(super) image_cache: RefCell<BoundedImageLruCache>,
    pub(super) full_image_cache: RefCell<BoundedImageLruCache>,
    pub(super) evicted_gpu_images: RefCell<Vec<Arc<Image>>>,
    _watcher: Mutex<Option<ClipboardWatcherHandle>>,
    ui_rx: Mutex<Receiver<UiEvent>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
    pending_toast: PendingToastSlot,
    pending_auto_paste: Mutex<Option<(Option<ForegroundWindowToken>, &'static str)>>,
}

impl AppRuntime {
    /// Initializes directories, master keys, encrypted history & vault stores,
    /// OS tray, global hotkeys, and background clipboard capture.
    pub fn bootstrap(
        before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
    ) -> Result<Rc<Self>, ClipboardXError> {
        let paths = AppPaths::resolve_default()?;
        Self::bootstrap_with_options(paths, false, true, true, before_opening_data)
    }

    /// Initializes an isolated encrypted runtime for native `--smoke-test` startup verification
    /// without touching the user's real data directory, OS keyring, autostart entries, or
    /// background clipboard/update watchers.
    pub fn bootstrap_smoke(paths: AppPaths) -> Result<Rc<Self>, ClipboardXError> {
        Self::bootstrap_with_options(paths, true, false, false, || Ok(()))
    }

    /// Initializes a deterministic, fully encrypted isolated runtime for headless GPUI UI tests.
    #[cfg(test)]
    pub fn new_for_headless_ui_test(root: PathBuf) -> Result<Rc<Self>, ClipboardXError> {
        Self::bootstrap_with_options(AppPaths::from_root(root), true, false, false, || Ok(()))
    }

    fn bootstrap_with_options(
        paths: AppPaths,
        isolated_local_secret: bool,
        start_background_workers: bool,
        sync_os_autostart: bool,
        before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
    ) -> Result<Rc<Self>, ClipboardXError> {
        ensure_runtime_dirs(&paths)?;

        if start_background_workers {
            let _ = cleanup_stale_temp_drag_pngs(Duration::from_secs(300));
        }

        let config_store = ConfigStore::new(paths.config_path.clone());
        let config = config_store.load_or_default()?;
        rust_i18n::set_locale(config.locale.code());

        let caps = clipboardx_platform::detect_capabilities();
        let secret_store = Arc::new(if isolated_local_secret {
            OsSecretStore::local_file_only(paths.data_dir.as_path())
        } else {
            OsSecretStore::with_policy(caps.secret_store_policy, paths.data_dir.as_path())
        });
        let master_key = secret_store.get_or_create_master_key()?;
        let keys = CryptoKeys::derive_from_master(&master_key)?;

        before_opening_data()?;
        let blobs = BlobStore::new(paths.blobs_dir.clone(), keys.blob_key)?;
        let store = HistoryStore::open(&paths.history_db_path, &keys.db_key_hex, blobs)?;
        let service = ClipboardService::new(store);

        let vault_store = VaultStore::new(paths.vault_db_path.clone());
        let vault = VaultService::new(vault_store, secret_store);
        if !isolated_local_secret
            && caps.supports_trusted_vault_keyring()
            && let Err(err) = vault.try_unlock_trusted(config.vault_unlock_policy)
        {
            tracing::warn!(error = %err, "trusted vault unlock skipped");
        }

        let suppressor = SelfWriteSuppressor::new();
        let platform = Arc::new(DesktopPlatformBridge::new(suppressor.clone()));
        let gate = CaptureGate::from_config(&config);
        let paused = Arc::new(AtomicBool::new(false));
        let (ui_tx, ui_rx) = mpsc::channel();
        let ui_wakeup: UiWakeupSlot = Arc::new(Mutex::new(None));
        let shared_config = Arc::new(Mutex::new(config));
        let config_persister = ConfigPersister::spawn(
            config_store,
            Arc::clone(&shared_config),
            Arc::new(move |enabled| {
                if sync_os_autostart && let Err(err) = sync_launch_at_startup(enabled) {
                    tracing::warn!(error = %err, "launch-at-startup synchronization failed");
                }
            }),
        );

        let plugins_dir = paths.plugins_dir.clone();
        let ocr_plugins = OcrPluginManager::new(plugins_dir.clone());
        let ocr_in_flight = Arc::new(Mutex::new(HashSet::new()));
        let (ocr_tx, ocr_rx) = mpsc::channel::<ClipItemId>();
        if start_background_workers {
            spawn_background_ocr_worker(
                service.clone(),
                Arc::clone(&shared_config),
                plugins_dir,
                Arc::clone(&ocr_in_flight),
                ocr_rx,
                ui_tx.clone(),
                Arc::clone(&ui_wakeup),
            );
        }

        let watcher = if start_background_workers {
            let service = service.clone();
            let config_arc = Arc::clone(&shared_config);
            let paused_flag = Arc::clone(&paused);
            let tx = ui_tx.clone();
            let wakeup = Arc::clone(&ui_wakeup);
            let ocr_queue = ocr_tx.clone();
            let in_flight = Arc::clone(&ocr_in_flight);
            let coalescer = Arc::new(Mutex::new(ClipboardCoalescer::default()));
            match start_clipboard_watcher(
                gate.clone(),
                suppressor.clone(),
                Box::new(move |event| {
                    if paused_flag.load(Ordering::Acquire) {
                        return;
                    }
                    let fingerprint = payload_coalesce_fingerprint(&event.payload);
                    if let Ok(mut guard) = coalescer.lock()
                        && matches!(
                            guard.evaluate(
                                &fingerprint,
                                event.source_app_name.as_deref(),
                                event.captured_at_ms
                            ),
                            CoalesceDecision::DropDuplicate
                        )
                    {
                        return;
                    }
                    let cfg_snap = config_arc
                        .lock()
                        .map(|c| c.clone())
                        .unwrap_or_else(|_| AppConfig::default());
                    if should_skip_captured_payload(&event.payload, &cfg_snap) {
                        return;
                    }
                    let is_image_event = event.payload.kind() == ClipKind::Image;
                    let supports_auto_ocr = is_image_event;
                    match service.ingest_event(event, &cfg_snap) {
                        Ok(Some(id)) => {
                            if supports_auto_ocr && cfg_snap.auto_ocr_native {
                                if let Ok(mut set) = in_flight.lock() {
                                    set.insert(id);
                                }
                                let _ = ocr_queue.send(id);
                            }
                            if is_image_event {
                                clipboardx_platform::trim_process_working_set();
                            }
                            let _ = tx.send(UiEvent::HistoryUpdated);
                            trigger_ui_wakeup(&wakeup);
                        }
                        Ok(None) => {}
                        Err(err) => {
                            tracing::warn!(error = %err, "clipboard event ingestion failed");
                        }
                    }
                }),
            ) {
                Ok(handle) => Some(handle),
                Err(err) => {
                    tracing::warn!(error = %err, "clipboard watcher initialization failed");
                    None
                }
            }
        } else {
            None
        };

        let ocr_download_status = Arc::new(Mutex::new(OcrDownloadStatus::Idle));
        let update_status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let updates_dir = paths.updates_dir.clone();

        if start_background_workers {
            spawn_periodic_update_check(
                Arc::clone(&shared_config),
                Arc::clone(&update_status),
                ui_tx.clone(),
                Arc::clone(&ui_wakeup),
            );

            spawn_background_maintenance(
                service.clone(),
                Arc::clone(&shared_config),
                paths.data_dir.clone(),
                ui_tx.clone(),
                Arc::clone(&ui_wakeup),
            );
        }

        let thumbs_dir = paths.data_dir.join("thumbs");
        Ok(Rc::new(Self {
            data_dir: paths.data_dir,
            history_db_path: paths.history_db_path,
            vault_db_path: paths.vault_db_path,
            blobs_dir: paths.blobs_dir,
            thumbs_dir,
            updates_dir,
            config_persister,
            config: shared_config,
            service,
            vault,
            ocr_plugins,
            ocr_tx,
            ocr_in_flight,
            ocr_download_status,
            update_status,
            update_banner_dismissed: AtomicBool::new(false),
            modal_dialog_depth: Arc::new(AtomicUsize::new(0)),
            platform,
            capture_gate: gate,
            suppressor,
            paused,
            hotkey_service: Mutex::new(None),
            trigger_sm: Mutex::new(HotkeyTriggerStateMachine::new()),
            tray: Mutex::new(None),
            last_foreground: Mutex::new(None),
            last_foreground_app: Mutex::new(None),
            image_cache: RefCell::new(BoundedImageLruCache::new(
                MAX_SHARED_IMAGE_CACHE,
                MAX_SHARED_IMAGE_BYTES,
            )),
            full_image_cache: RefCell::new(BoundedImageLruCache::new(
                MAX_FULL_IMAGE_CACHE,
                MAX_FULL_IMAGE_BYTES,
            )),
            evicted_gpu_images: RefCell::new(Vec::new()),
            _watcher: Mutex::new(watcher),
            ui_rx: Mutex::new(ui_rx),
            ui_tx,
            ui_wakeup,
            pending_toast: Arc::new(Mutex::new(None)),
            pending_auto_paste: Mutex::new(None),
        }))
    }

    /// Initializes the OS tray icon and global hotkeys **after** GPUI has started its native
    /// application loop (`Application::run`).
    ///
    /// On macOS, calling `NSStatusBar::systemStatusBar()` inside `tray-icon` before GPUI runs
    /// instantiates the process-wide `NSApp` singleton as plain `NSApplication` instead of
    /// `GPUIApplication`, causing `gpui-macos` to panic with `platform ivar is missing`.
    pub fn init_desktop_integrations(&self) {
        let cfg = self.snapshot_config();
        let hotkey_service = match HotkeyService::register(
            &cfg.toggle_hotkey,
            &cfg.compact_hotkey,
            &cfg.pause_hotkey,
        ) {
            Ok(svc) => Some(svc),
            Err(err) => {
                tracing::warn!(error = %err, "global hotkey registration partially unavailable");
                None
            }
        };
        if let Ok(mut guard) = self.hotkey_service.lock() {
            *guard = hotkey_service;
        }

        if cfg.show_tray_icon {
            let _ = self.ensure_tray_created();
        } else {
            self.destroy_tray();
        }
    }

    /// Returns `true` when the system tray icon is currently registered and active.
    pub fn has_tray(&self) -> bool {
        self.tray.lock().is_ok_and(|g| g.is_some())
    }

    /// Builds a localized snapshot of OS-native tray menu labels matching current pause,
    /// one-shot privacy bypass, and active UI locale state.
    pub fn current_tray_labels(&self) -> NativeTrayLabels {
        let pause_toggle = if self.is_paused() {
            t!("tray.resume").into_owned()
        } else {
            t!("tray.pause_manual").into_owned()
        };
        let ignore_next_copy = if self.is_ignore_next_copy_armed() {
            t!("tray.ignore_next_copy_armed").into_owned()
        } else {
            t!("tray.ignore_next_copy").into_owned()
        };
        NativeTrayLabels {
            show_hide: t!("tray.show_hide").into_owned(),
            pause_toggle,
            ignore_next_copy,
            settings: t!("tray.settings").into_owned(),
            quit: t!("tray.quit").into_owned(),
        }
    }

    /// Synchronizes live OS-native tray menu labels in place when the tray is active.
    pub fn sync_tray_labels(&self) {
        let labels = self.current_tray_labels();
        if let Ok(guard) = self.tray.lock()
            && let Some(tray) = guard.as_ref()
        {
            tray.sync_labels(&labels);
        }
    }

    /// Attempts to create and attach the OS tray icon if not already present.
    /// Returns `true` if a live tray icon is now active.
    pub fn ensure_tray_created(&self) -> bool {
        if self.has_tray() {
            return true;
        }
        let labels = self.current_tray_labels();
        match TrayService::create(&labels) {
            Ok(svc) => {
                if let Ok(mut guard) = self.tray.lock() {
                    *guard = Some(svc);
                }
                true
            }
            Err(err) => {
                tracing::warn!(error = %err, "system tray initialization failed");
                false
            }
        }
    }

    /// Explicitly removes and drops the OS tray icon when the user disables `show_tray_icon`
    /// or during graceful application shutdown.
    pub fn destroy_tray(&self) {
        if let Ok(mut guard) = self.tray.lock() {
            *guard = None;
        }
    }

    /// Blocks until any queued serial `config.toml` write has finished persisting to disk.
    pub fn flush_pending_config(&self) {
        self.config_persister.flush();
    }

    /// Flushes pending config writes, checkpoints both SQLite WAL files passively, and drops
    /// global OS hotkey and tray registrations cleanly before process exit.
    pub fn shutdown_gracefully(&self) {
        self.flush_pending_config();
        self.service.checkpoint_wal_passive();
        self.vault.checkpoint_wal_passive();
        if let Ok(mut guard) = self.hotkey_service.lock() {
            *guard = None;
        }
        self.destroy_tray();
    }

    /// Enqueues a transient user-facing Toast notification and wakes the UI loop immediately.
    pub fn push_toast(&self, message: impl Into<String>) {
        push_toast_to_slot(
            &self.pending_toast,
            &self.ui_tx,
            &self.ui_wakeup,
            message.into(),
        );
    }

    /// Takes the latest queued Toast message if it has not expired past [`PENDING_TOAST_TTL`].
    pub fn take_pending_toast(&self) -> Option<String> {
        take_fresh_toast_from_slot(&self.pending_toast, Instant::now(), PENDING_TOAST_TTL)
    }

    /// Synchronously restores OS foreground focus to the last captured external application
    /// on the UI thread (independent of AutoPaste settings, Accessibility trust, or Secure Input).
    pub fn restore_foreground_now(&self) {
        if let Some(target) = self.current_foreground_target() {
            let _ = self.platform.restore_foreground_window(target);
        }
    }

    /// Launches Stage-2 background foreground verification and native paste injection for any
    /// queued paste action after the UI thread has hidden the panel and restored focus.
    pub fn dispatch_pending_auto_paste(&self) {
        let pending = self
            .pending_auto_paste
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some((token, label)) = pending {
            spawn_verify_and_paste(
                Arc::clone(&self.platform),
                token,
                label,
                Arc::clone(&self.pending_toast),
                self.ui_tx.clone(),
                Arc::clone(&self.ui_wakeup),
            );
        }
    }

    /// Installs a thread-safe wakeup callback invoked whenever background threads or UI actions
    /// enqueue a `UiEvent`, allowing the shell pump to sleep deeply in standby with zero latency.
    pub fn set_ui_wakeup(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut slot) = self.ui_wakeup.lock() {
            *slot = Some(cb);
        }
    }

    pub fn notify_ui(&self, ev: UiEvent) {
        let _ = self.ui_tx.send(ev);
        trigger_ui_wakeup(&self.ui_wakeup);
    }

    /// Asks both encrypted SQLite stores to release non-essential page cache memory.
    pub fn reclaim_storage_memory(&self) {
        self.service.store().shrink_memory();
        self.vault.shrink_memory();
    }

    pub fn drain_ui_events(&self) -> Vec<UiEvent> {
        let mut events = Vec::new();
        if let Ok(rx) = self.ui_rx.lock() {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        events
    }

    pub fn poll_tray_action(&self) -> Option<TrayAction> {
        let guard = self.tray.lock().ok()?;
        guard.as_ref()?.poll_action()
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    /// Arms a one-shot privacy bypass that skips the next external clipboard copy.
    pub fn ignore_next_copy(&self) {
        self.capture_gate.ignore_next_once();
        self.sync_tray_labels();
    }

    /// Returns `true` while the one-shot "ignore next copy" privacy bypass is armed.
    pub fn is_ignore_next_copy_armed(&self) -> bool {
        self.capture_gate.is_ignore_next_once_armed()
    }

    pub fn toggle_pause(&self) -> bool {
        let next = !self.paused.load(Ordering::Acquire);
        if next {
            self.capture_gate.pause_indefinitely();
            self.paused.store(true, Ordering::Release);
        } else {
            // Suppress the live OS clipboard sequence & advance polling baseline before unpausing
            // so anything copied while paused is never retroactively ingested.
            self.capture_gate.resume_and_sync(&self.suppressor);
            self.paused.store(false, Ordering::Release);
        }
        self.sync_tray_labels();
        next
    }

    pub fn snapshot_config(&self) -> AppConfig {
        self.config
            .lock()
            .map(|c| c.clone())
            .unwrap_or_else(|_| AppConfig::default())
    }

    /// Mutates persistent settings atomically, updates runtime locale/autostart if changed,
    /// schedules a serial `config.toml` save off the UI thread, and notifies open UI windows.
    pub fn update_config(&self, mutator: impl FnOnce(&mut AppConfig)) -> AppConfig {
        let mut prev_locale = clipboardx_model::Locale::ZhCn;
        let mut prev_startup = false;
        let snapshot = if let Ok(mut cfg) = self.config.lock() {
            prev_locale = cfg.locale;
            prev_startup = cfg.launch_at_startup;
            mutator(&mut cfg);
            cfg.clone()
        } else {
            AppConfig::default()
        };

        if snapshot.locale != prev_locale {
            rust_i18n::set_locale(snapshot.locale.code());
            self.sync_tray_labels();
        }
        self.capture_gate.update_from_config(&snapshot);
        self.notify_ui(UiEvent::ConfigUpdated);

        let sync_startup =
            (snapshot.launch_at_startup != prev_startup).then_some(snapshot.launch_at_startup);
        self.config_persister.schedule_save(sync_startup);
        snapshot
    }

    pub fn set_compact_mode(&self, compact: bool) {
        let should_save = if let Ok(mut cfg) = self.config.lock() {
            if cfg.is_compact_mode == compact {
                return;
            }
            cfg.is_compact_mode = compact;
            cfg.remember_compact_mode
        } else {
            false
        };
        if should_save {
            self.config_persister.schedule_save(None);
        }
    }

    /// Silently persists the last manually dragged panel origin without broadcasting
    /// `UiEvent::ConfigUpdated`, avoiding full list re-queries and hover flicker on drag release.
    pub fn persist_window_origin(&self, origin: (i32, i32)) {
        let changed = if let Ok(mut cfg) = self.config.lock() {
            if cfg.remembered_window_origin == Some(origin) {
                return;
            }
            cfg.remembered_window_origin = Some(origin);
            true
        } else {
            false
        };
        if changed {
            self.config_persister.schedule_save(None);
        }
    }

    /// Silently persists the user's custom logical panel height without broadcasting
    /// `UiEvent::ConfigUpdated`, so collapse/expand, slim/dual toggle, and restarts preserve it.
    pub fn persist_window_height(&self, height: Option<f32>) {
        let normalized = height
            .filter(|h| h.is_finite())
            .map(AppConfig::clamp_window_height);
        let changed = if let Ok(mut cfg) = self.config.lock() {
            let unchanged = match (cfg.remembered_window_height, normalized) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.5,
                _ => false,
            };
            if unchanged {
                return;
            }
            cfg.remembered_window_height = normalized;
            true
        } else {
            false
        };
        if changed {
            self.config_persister.schedule_save(None);
        }
    }

    /// Silently persists the user's custom logical panel width for either slim or dual mode
    /// without broadcasting `UiEvent::ConfigUpdated`, so capsule collapse/expand, slim/dual
    /// toggle, and restarts preserve each mode's preferred width independently.
    pub fn persist_window_width(&self, is_slim: bool, width: Option<f32>) {
        let normalized = width.filter(|w| w.is_finite()).map(|w| {
            if is_slim {
                AppConfig::clamp_slim_width(w)
            } else {
                AppConfig::clamp_dual_width(w)
            }
        });
        let changed = if let Ok(mut cfg) = self.config.lock() {
            let slot = if is_slim {
                &mut cfg.remembered_slim_width
            } else {
                &mut cfg.remembered_dual_width
            };
            let unchanged = match (*slot, normalized) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.5,
                _ => false,
            };
            if unchanged {
                return;
            }
            *slot = normalized;
            true
        } else {
            false
        };
        if changed {
            self.config_persister.schedule_save(None);
        }
    }

    /// Silently persists the user's preferred hover preview card height without broadcasting
    /// `UiEvent::ConfigUpdated`. Pass `None` to restore adaptive height sizing.
    pub fn persist_hover_preview_height(&self, height: Option<f32>) {
        let normalized = height
            .filter(|h| h.is_finite())
            .map(AppConfig::clamp_hover_preview_height);
        let changed = if let Ok(mut cfg) = self.config.lock() {
            let unchanged = match (cfg.hover_preview_height, normalized) {
                (None, None) => true,
                (Some(a), Some(b)) => (a - b).abs() < 0.5,
                _ => false,
            };
            if unchanged {
                return;
            }
            cfg.hover_preview_height = normalized;
            true
        } else {
            false
        };
        if changed {
            self.config_persister.schedule_save(None);
        }
    }

    /// Acquires a RAII guard indicating an OS modal dialog (open/save file picker) is active.
    pub fn enter_modal_dialog(&self) -> ModalDialogGuard {
        ModalDialogGuard::acquire(Arc::clone(&self.modal_dialog_depth))
    }

    /// Returns `true` while any OS modal file dialog initiated by the panel is currently open.
    pub fn has_active_modal_dialog(&self) -> bool {
        self.modal_dialog_depth.load(Ordering::Acquire) > 0
    }

    pub fn remember_foreground_window(&self) {
        if clipboardx_platform::is_own_process_foreground() {
            return;
        }
        let token = self.platform.capture_foreground_window();
        if token.is_some()
            && let Ok(mut guard) = self.last_foreground.lock()
        {
            *guard = token;
        }
        let app_info = query_active_window_info();
        if let Some(app_name) = app_info.app_name.filter(|name| !name.trim().is_empty())
            && let Ok(mut guard) = self.last_foreground_app.lock()
        {
            *guard = Some(app_name);
        }
    }

    /// Returns the last captured external foreground application name for contextual Frecency.
    pub fn last_foreground_app_name(&self) -> Option<String> {
        self.last_foreground_app
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn current_foreground_target(&self) -> Option<ForegroundWindowToken> {
        self.last_foreground.lock().ok().and_then(|guard| *guard)
    }

    /// Resolves whether a paste invocation should strip rich formatting into plain text:
    /// - When `plain_by_default == false` (default): `Enter` preserves rich format, `Shift+Enter` pastes plain text.
    /// - When `plain_by_default == true`: `Enter` pastes plain text, `Shift+Enter` inverts back to rich format.
    pub const fn resolve_paste_plain_mode(plain_by_default: bool, shift_held: bool) -> bool {
        plain_by_default ^ shift_held
    }

    /// Writes `id`'s payload to the OS clipboard using the default-plain toggle XOR `shift_held`
    /// and triggers focus restoration + paste if configured and supported.
    pub fn execute_paste(
        &self,
        id: ClipItemId,
        shift_held: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError> {
        let cfg = self.snapshot_config();
        let effective_plain = if copy_only {
            shift_held
        } else {
            Self::resolve_paste_plain_mode(cfg.paste_plain_text_by_default, shift_held)
        };
        self.execute_paste_with_mode(id, effective_plain, copy_only)
    }

    /// Writes `id`'s payload to the OS clipboard with an explicit plain-text override (used by
    /// context menu / preview buttons whose labels explicitly specify rich vs. plain output).
    pub fn execute_paste_with_mode(
        &self,
        id: ClipItemId,
        effective_plain: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError> {
        let cfg = self.snapshot_config();
        let payload = self.service.load_payload_for_paste(id, effective_plain)?;
        self.platform.write_clipboard(&payload)?;

        let active_app = self.last_foreground_app_name();
        if self
            .service
            .record_paste_usage(id, active_app.as_deref(), cfg.move_to_top_on_use)
            .unwrap_or(false)
        {
            self.notify_ui(UiEvent::HistoryUpdated);
        }

        let should_auto_paste = !copy_only
            && cfg.paste_mode == PasteActionMode::AutoPaste
            && self.capabilities().auto_paste;

        if should_auto_paste {
            // Queue Stage-2 verification & paste until `ShellController::handle_after_paste`
            // finishes hiding the panel and restoring foreground focus on the UI thread.
            let token = self.current_foreground_target();
            if let Ok(mut guard) = self.pending_auto_paste.lock() {
                *guard = Some((token, "auto-paste"));
            }
        }

        Ok(())
    }

    /// Writes an ad-hoc plain-text string (such as extracted image OCR text on `Shift+Enter`)
    /// to the OS clipboard and queues Stage-2 verification + paste when `AutoPaste` is enabled.
    pub fn execute_raw_text_paste(&self, plain: String) {
        let payload = ClipboardPayload::Text { plain };
        if let Err(err) = self.platform.write_clipboard(&payload) {
            tracing::warn!(error = %err, "write raw text payload failed");
            return;
        }
        let cfg = self.snapshot_config();
        let should_auto_paste =
            cfg.paste_mode == PasteActionMode::AutoPaste && self.capabilities().auto_paste;
        if should_auto_paste {
            let token = self.current_foreground_target();
            if let Ok(mut guard) = self.pending_auto_paste.lock() {
                *guard = Some((token, "raw text auto-paste"));
            }
        }
    }

    /// Runs vault credential autofill (or single-field paste) off the GPUI render thread
    /// with RAII prior-clipboard snapshot restoration.
    pub fn execute_vault_autofill(&self, entry: VaultEntry, action: AutofillAction) {
        let cfg = self.snapshot_config();
        let restore = cfg.restore_clipboard_after_autofill;
        let token = self.current_foreground_target();
        let platform = Arc::clone(&self.platform);
        let suppressor = self.suppressor.clone();
        let toast_slot = Arc::clone(&self.pending_toast);
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);

        thread::spawn(move || {
            if let Err(err) = execute_account_autofill(
                platform.as_ref(),
                &suppressor,
                token,
                &entry,
                action,
                restore,
            ) {
                tracing::warn!(error = %err, "vault autofill failed");
                if let ClipboardXError::Platform(ref perr) = err
                    && let Some(msg) = toast_message_for_platform_error(perr)
                {
                    push_toast_to_slot(&toast_slot, &ui_tx, &ui_wakeup, msg);
                }
            }
        });
    }

    /// Consumes and translates global hotkey state transitions cleanly, reconciling
    /// `trigger_sm.visible` against the true window visibility before evaluating toggle presses.
    pub fn handle_hotkey_tick(
        &self,
        panel_actually_visible: bool,
    ) -> (Option<HotkeyEventKind>, TriggerOutcome) {
        let cfg = self.snapshot_config();
        let ev = self
            .hotkey_service
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|svc| svc.poll_event()));

        let toggle_outcome = if matches!(ev, Some(HotkeyEventKind::TogglePanelPressed)) {
            self.trigger_sm
                .lock()
                .map(|mut sm| {
                    sync_trigger_visibility(&mut sm, panel_actually_visible);
                    sm.on_hotkey_pressed(cfg.hotkey_trigger_mode, std::time::Instant::now())
                })
                .unwrap_or(TriggerOutcome::None)
        } else {
            TriggerOutcome::None
        };

        (ev, toggle_outcome)
    }

    /// Returns `true` when at least one `Win+*` hotkey is currently overridden via Windows
    /// low-level keyboard hook instead of `RegisterHotKey`.
    pub fn is_hotkey_hook_active(&self) -> bool {
        self.hotkey_service
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().map(HotkeyService::is_system_hook_active))
            .unwrap_or(false)
    }

    /// Dynamically validates, re-registers, and persists a modified global hotkey binding,
    /// rolling back to the previous OS registration if the target shortcut is already claimed.
    pub fn update_hotkey(&self, slot: HotkeySlot, new_spec: String) -> Result<(), String> {
        clipboardx_platform::parse_hotkey(&new_spec).map_err(|err| err.to_string())?;
        if clipboardx_platform::is_reserved_system_hotkey(&new_spec) {
            return Err(format!(
                "reserved system security shortcut '{new_spec}' cannot be overridden"
            ));
        }
        let prev = self.snapshot_config();
        let (next_toggle, next_compact, next_pause) = match slot {
            HotkeySlot::Toggle => (
                new_spec,
                prev.compact_hotkey.clone(),
                prev.pause_hotkey.clone(),
            ),
            HotkeySlot::Compact => (
                prev.toggle_hotkey.clone(),
                new_spec,
                prev.pause_hotkey.clone(),
            ),
            HotkeySlot::Pause => (
                prev.toggle_hotkey.clone(),
                prev.compact_hotkey.clone(),
                new_spec,
            ),
        };

        {
            let mut guard = self
                .hotkey_service
                .lock()
                .map_err(|_| "hotkey mutex poisoned".to_owned())?;
            let required_event = match slot {
                HotkeySlot::Toggle => HotkeyEventKind::TogglePanelPressed,
                HotkeySlot::Compact => HotkeyEventKind::ToggleCompactPressed,
                HotkeySlot::Pause => HotkeyEventKind::TogglePausePressed,
            };
            // Release existing OS hotkey registrations before re-binding unchanged slots.
            *guard = None;
            match HotkeyService::register_for_slot(
                &next_toggle,
                &next_compact,
                &next_pause,
                required_event,
            ) {
                Ok(svc) => {
                    *guard = Some(svc);
                }
                Err(err) => {
                    *guard = HotkeyService::register(
                        &prev.toggle_hotkey,
                        &prev.compact_hotkey,
                        &prev.pause_hotkey,
                    )
                    .ok();
                    return Err(err.to_string());
                }
            }
        }

        self.update_config(|c| {
            c.toggle_hotkey = next_toggle;
            c.compact_hotkey = next_compact;
            c.pause_hotkey = next_pause;
        });
        Ok(())
    }

    /// Resets all three global hotkeys back to platform defaults and re-registers them.
    pub fn reset_default_hotkeys(&self) -> Result<(), String> {
        let defaults = AppConfig::default();
        let prev = self.snapshot_config();
        {
            let mut guard = self
                .hotkey_service
                .lock()
                .map_err(|_| "hotkey mutex poisoned".to_owned())?;
            *guard = None;
            match HotkeyService::register(
                &defaults.toggle_hotkey,
                &defaults.compact_hotkey,
                &defaults.pause_hotkey,
            ) {
                Ok(svc) => *guard = Some(svc),
                Err(err) => {
                    *guard = HotkeyService::register(
                        &prev.toggle_hotkey,
                        &prev.compact_hotkey,
                        &prev.pause_hotkey,
                    )
                    .ok();
                    return Err(err.to_string());
                }
            }
        }
        self.update_config(|c| {
            c.toggle_hotkey = defaults.toggle_hotkey;
            c.compact_hotkey = defaults.compact_hotkey;
            c.pause_hotkey = defaults.pause_hotkey;
        });
        Ok(())
    }

    /// Default directory under user data directory for `.cbx` offline backup dialogs.
    pub fn backup_dir(&self) -> PathBuf {
        let dir = self.data_dir.join("backups");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Computes real local disk usage across encrypted databases, blobs, and thumbnails.
    pub fn storage_breakdown(&self) -> StorageBreakdown {
        let db_bytes =
            file_len(&self.history_db_path).saturating_add(file_len(&self.vault_db_path));
        let all_blobs = dir_size(&self.blobs_dir);
        let legacy_thumbs = dir_size(&self.thumbs_dir);
        let cas_thumbs: u64 = self
            .service
            .store()
            .distinct_thumb_refs()
            .unwrap_or_default()
            .iter()
            .map(|h| self.service.store().blobs().blob_file_len(h))
            .fold(0_u64, u64::saturating_add);
        let thumbs_bytes = legacy_thumbs.saturating_add(cas_thumbs.min(all_blobs));
        let blobs_bytes = all_blobs.saturating_sub(cas_thumbs);
        StorageBreakdown {
            db_bytes,
            blobs_bytes,
            thumbs_bytes,
        }
    }

    pub fn export_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        let cfg = self.snapshot_config();
        let vault_opt = self
            .vault
            .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
            .then_some(&self.vault);
        CbxArchive::export_to_path_with_config(
            path,
            self.service.store(),
            vault_opt,
            Some(&cfg),
            passphrase,
        )
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn import_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxImportStats, ClipboardXError> {
        let cfg = self.snapshot_config();
        let vault_opt = self
            .vault
            .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
            .then_some(&self.vault);
        let (stats, restored_cfg_opt) = CbxArchive::import_from_path_with_config(
            path,
            self.service.store(),
            vault_opt,
            passphrase,
        )?;
        if let Some(restored) = restored_cfg_opt {
            self.update_config(|current| {
                let local_origin = current.remembered_window_origin;
                let local_height = current.remembered_window_height;
                let local_slim_w = current.remembered_slim_width;
                let local_dual_w = current.remembered_dual_width;
                let local_hover_h = current.hover_preview_height;
                let local_ignored_ver = current.ignored_update_version.clone();
                *current = restored;
                current.remembered_window_origin = local_origin;
                current.remembered_window_height = local_height;
                current.remembered_slim_width = local_slim_w;
                current.remembered_dual_width = local_dual_w;
                current.hover_preview_height = local_hover_h;
                current.ignored_update_version = local_ignored_ver;
            });
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        Ok(stats)
    }

    pub fn trigger_ocr_now(&self, id: ClipItemId) {
        if !self.has_available_ocr_engine() {
            tracing::info!(
                item_id = id.0,
                "skipping OCR request: no native or plugin OCR engine is available on this platform"
            );
            return;
        }
        if let Ok(mut set) = self.ocr_in_flight.lock() {
            set.insert(id);
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        let _ = self.ocr_tx.send(id);
    }

    pub fn is_ocr_running(&self, id: ClipItemId) -> bool {
        self.ocr_in_flight
            .lock()
            .map(|set| set.contains(&id))
            .unwrap_or(false)
    }

    /// Returns whether the built-in OS native OCR engine is available on this platform.
    pub fn native_ocr_available(&self) -> bool {
        native_provider().is_available()
    }

    /// Returns whether either the selected OCR plugin or the OS native OCR engine is available.
    pub fn has_available_ocr_engine(&self) -> bool {
        let active_plugin = self.snapshot_config().active_ocr_plugin;
        resolve_active_provider(active_plugin.as_deref(), self.ocr_plugins.plugins_dir())
            .is_available()
    }

    /// Returns whether one-click RapidOCR download is supported on this platform/environment.
    pub fn supports_automatic_rapidocr_download(&self) -> bool {
        clipboardx_ocr::supports_automatic_rapidocr_download()
    }

    /// Short label for the native platform OCR engine (`WinRT` / `Vision` / `Native`).
    pub fn native_ocr_short_name(&self) -> &'static str {
        let provider = native_provider();
        let full = provider.display_name();
        if full.contains("WinRT") {
            "WinRT"
        } else if full.contains("Vision") {
            "Vision"
        } else {
            "Native"
        }
    }

    /// Short label for whichever OCR engine is currently active (plugin or native).
    pub fn active_ocr_short_name(&self) -> String {
        if let Some(plugin_id) = self.snapshot_config().active_ocr_plugin {
            if plugin_id.to_ascii_lowercase().contains("rapidocr") {
                return "RapidOCR".to_owned();
            }
            return plugin_id;
        }
        self.native_ocr_short_name().to_owned()
    }

    pub fn list_ocr_plugins(&self) -> Vec<InstalledOcrPlugin> {
        self.ocr_plugins.list_installed().unwrap_or_default()
    }

    pub fn install_ocr_plugin(
        &self,
        source: &str,
        expected_sha256: Option<&str>,
    ) -> Result<InstalledOcrPlugin, ClipboardXError> {
        let trimmed = source.trim();
        let installed = if trimmed.to_ascii_lowercase().starts_with("https://") {
            let sha = expected_sha256.unwrap_or("").trim();
            self.ocr_plugins.install_from_url(trimmed, sha)?
        } else {
            self.ocr_plugins
                .install_from_local_zip(Path::new(trimmed), expected_sha256)?
        };
        let plugin_id = installed.manifest.id.clone();
        self.update_config(|c| c.active_ocr_plugin = Some(plugin_id));
        Ok(installed)
    }

    pub fn uninstall_ocr_plugin(&self, plugin_id: &str) -> Result<(), ClipboardXError> {
        self.ocr_plugins.uninstall(plugin_id)?;
        let cfg = self.snapshot_config();
        if cfg.active_ocr_plugin.as_deref() == Some(plugin_id) {
            self.update_config(|c| c.active_ocr_plugin = None);
        }
        Ok(())
    }

    pub fn ocr_download_status(&self) -> OcrDownloadStatus {
        self.ocr_download_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn clear_ocr_download_error(&self) {
        if let Ok(mut s) = self.ocr_download_status.lock()
            && matches!(*s, OcrDownloadStatus::Error(_))
        {
            *s = OcrDownloadStatus::Idle;
        }
    }

    /// Downloads the RapidOCR ONNX offline plugin package from the official release manifest,
    /// streaming progress updates back to the Settings UI and verifying SHA-256 before extraction.
    pub fn download_rapidocr_async(&self) {
        if let Ok(mut s) = self.ocr_download_status.lock() {
            if matches!(*s, OcrDownloadStatus::Downloading { .. }) {
                return;
            }
            *s = OcrDownloadStatus::Downloading {
                stage: "connecting".to_owned(),
                downloaded_bytes: 0,
                total_bytes: None,
            };
        }
        self.notify_ui(UiEvent::UpdateStateChanged);

        spawn_rapidocr_download(
            self.ocr_plugins.clone(),
            Arc::clone(&self.ocr_download_status),
            Arc::clone(&self.config),
            self.config_persister.clone(),
            self.ui_tx.clone(),
            Arc::clone(&self.ui_wakeup),
        );
    }

    /// Probes the live desktop capability matrix for the active OS session.
    pub fn capabilities(&self) -> PlatformCapabilities {
        self.platform.capabilities()
    }

    /// Detects the active cross-platform self-update strategy for the running executable.
    pub fn self_update_strategy(&self) -> SelfUpdateStrategy {
        detect_self_update_strategy()
    }

    pub fn update_status(&self) -> UpdateStatus {
        self.update_status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default()
    }

    pub fn is_update_banner_dismissed(&self) -> bool {
        self.update_banner_dismissed.load(Ordering::Acquire)
    }

    pub fn dismiss_update_banner(&self) {
        self.update_banner_dismissed.store(true, Ordering::Release);
        self.notify_ui(UiEvent::UpdateStateChanged);
    }

    pub fn ignore_update_version(&self, version: &str) {
        let normalized = version.trim().trim_start_matches(['v', 'V']).to_owned();
        if !normalized.is_empty() {
            self.update_config(|cfg| {
                cfg.ignored_update_version = Some(normalized);
            });
        }
        if let Ok(mut s) = self.update_status.lock() {
            *s = UpdateStatus::Idle;
        }
        self.update_banner_dismissed.store(true, Ordering::Release);
        self.notify_ui(UiEvent::UpdateStateChanged);
    }

    pub fn check_updates_manual(&self) {
        if let Ok(mut s) = self.update_status.lock() {
            if matches!(*s, UpdateStatus::Checking | UpdateStatus::Downloading(_)) {
                return;
            }
            *s = UpdateStatus::Checking;
        }
        self.update_banner_dismissed.store(false, Ordering::Release);
        self.notify_ui(UiEvent::UpdateStateChanged);

        spawn_manual_update_check(
            self.snapshot_config().update_channel,
            Arc::clone(&self.update_status),
            self.ui_tx.clone(),
            Arc::clone(&self.ui_wakeup),
        );
    }

    pub fn download_update_async(&self, info: UpdateReleaseInfo) {
        if let Ok(mut s) = self.update_status.lock() {
            if matches!(*s, UpdateStatus::Downloading(_)) {
                return;
            }
            *s = UpdateStatus::Downloading(info.clone());
        }
        self.update_banner_dismissed.store(false, Ordering::Release);
        self.notify_ui(UiEvent::UpdateStateChanged);

        spawn_update_download(
            info,
            self.updates_dir.clone(),
            Arc::clone(&self.update_status),
            self.ui_tx.clone(),
            Arc::clone(&self.ui_wakeup),
        );
    }

    pub fn apply_staged_update(&self) -> Result<UpdateApplyOutcome, ClipboardXError> {
        let (version, staged) = match self.update_status() {
            UpdateStatus::ReadyToRestart { info, staged } => (info.version, staged),
            _ => return Ok(UpdateApplyOutcome::AppliedManualRestartRequired),
        };

        let locale = self.snapshot_config().locale.code().to_owned();
        let staged = staged.with_locale(locale);
        match clipboardx_updater::apply_staged_update(staged, &self.data_dir) {
            Ok(outcome) => {
                if !matches!(outcome, UpdateApplyOutcome::OpenedExternalDownload { .. })
                    && let Ok(mut s) = self.update_status.lock()
                {
                    *s = UpdateStatus::AppliedPendingRelaunch(version);
                }
                self.notify_ui(UiEvent::UpdateStateChanged);
                Ok(outcome)
            }
            Err(err) => {
                if let Ok(mut s) = self.update_status.lock() {
                    *s = UpdateStatus::Error(err.to_string());
                }
                self.notify_ui(UiEvent::UpdateStateChanged);
                Err(ClipboardXError::Updater(err))
            }
        }
    }
}

/// Fast, zero-dependency 64-bit FNV-1a payload fingerprint for `ClipboardCoalescer` debouncing.
fn payload_coalesce_fingerprint(payload: &ClipboardPayload) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    };
    match payload {
        ClipboardPayload::Text { plain } => {
            mix(b"T:");
            mix(plain.as_bytes());
            format!("t:{}:{hash:016x}", plain.len())
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            mix(b"R:");
            mix(plain.as_bytes());
            if let Some(h) = html {
                mix(b"|H:");
                mix(h.as_bytes());
            }
            if let Some(r) = rtf {
                mix(b"|F:");
                mix(r.as_bytes());
            }
            format!("r:{}:{hash:016x}", plain.len())
        }
        ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        } => {
            mix(b"I:");
            mix(&width.to_le_bytes());
            mix(&height.to_le_bytes());
            mix(png_bytes);
            format!("i:{width}x{height}:{}:{hash:016x}", png_bytes.len())
        }
        ClipboardPayload::Files { paths } => {
            mix(b"F:");
            for p in paths {
                mix(p.as_bytes());
                mix(b"\0");
            }
            format!("f:{}:{hash:016x}", paths.len())
        }
    }
}

fn ensure_runtime_dirs(paths: &AppPaths) -> Result<(), ClipboardXError> {
    for dir in [
        &paths.data_dir,
        &paths.blobs_dir,
        &paths.plugins_dir,
        &paths.updates_dir,
        &paths.logs_dir,
    ] {
        std::fs::create_dir_all(dir).map_err(|err| {
            ClipboardXError::Config(format!("create data directory failed: {err}"))
        })?;
    }
    Ok(())
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn sync_trigger_visibility(sm: &mut HotkeyTriggerStateMachine, panel_actually_visible: bool) {
    if sm.needs_modifier_polling() {
        return;
    }
    if panel_actually_visible {
        sm.mark_shown();
    } else {
        sm.mark_hidden();
    }
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| {
            let path = entry.path();
            if path.is_dir() {
                dir_size(&path)
            } else {
                file_len(&path)
            }
        })
        .fold(0_u64, u64::saturating_add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_model::HotkeyTriggerMode;
    use std::time::Instant;

    #[test]
    fn modal_dialog_guard_tracks_nested_scopes_and_clears_on_drop() {
        let depth = Arc::new(AtomicUsize::new(0));
        assert_eq!(depth.load(Ordering::Acquire), 0);
        {
            let _g1 = ModalDialogGuard::acquire(Arc::clone(&depth));
            assert_eq!(depth.load(Ordering::Acquire), 1);
            {
                let _g2 = ModalDialogGuard::acquire(Arc::clone(&depth));
                assert_eq!(depth.load(Ordering::Acquire), 2);
            }
            assert_eq!(depth.load(Ordering::Acquire), 1);
        }
        assert_eq!(depth.load(Ordering::Acquire), 0);
    }

    #[test]
    fn trigger_visibility_reconciles_stale_visible_state_before_hotkey_press() {
        let mut sm = HotkeyTriggerStateMachine::new();
        sm.mark_shown();
        // Window silently collapsed to capsule standby without notifying trigger_sm.
        sync_trigger_visibility(&mut sm, false);
        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, Instant::now()),
            TriggerOutcome::Show
        );

        // Window expanded via hover without notifying trigger_sm.
        sm.mark_hidden();
        sync_trigger_visibility(&mut sm, true);
        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, Instant::now()),
            TriggerOutcome::Hide
        );
    }

    #[test]
    fn resolve_paste_plain_mode_inverts_when_default_plain_enabled() {
        assert!(!AppRuntime::resolve_paste_plain_mode(false, false));
        assert!(AppRuntime::resolve_paste_plain_mode(false, true));
        assert!(AppRuntime::resolve_paste_plain_mode(true, false));
        assert!(!AppRuntime::resolve_paste_plain_mode(true, true));
    }
}
