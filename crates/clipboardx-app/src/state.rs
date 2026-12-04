use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use clipboardx_core::{
    AppPaths, CbxArchive, CbxExportStats, CbxImportStats, ClipboardCoalescer, ClipboardService,
    CoalesceDecision, ConfigStore, VaultService, is_high_confidence_secret_text,
    matches_any_ignore_regex,
};
use clipboardx_model::{
    AppConfig, ClipItemId, ClipKind, ClipSummary, ClipboardPayload, ClipboardXError,
    ForegroundWindowToken, HotkeyEventKind, PasteActionMode, PlatformBridge, PlatformCapabilities,
    PlatformError, SecretStore, SelfUpdateStrategy, UpdateClient, UpdateReleaseInfo, VaultEntry,
};
use clipboardx_ocr::{
    InstalledOcrPlugin, OcrPluginManager, native_provider, resolve_active_provider,
};
use clipboardx_platform::clipboard::ClipboardWatcherHandle;
use clipboardx_platform::hotkey::TriggerOutcome;
use clipboardx_platform::{
    AutofillAction, CaptureGate, DesktopPlatformBridge, HotkeyService, HotkeyTriggerStateMachine,
    SelfWriteSuppressor, TrayAction, TrayService, cleanup_stale_temp_drag_pngs,
    execute_account_autofill, load_image_file_as_png_bytes, query_active_window_info,
    single_image_file_path_from_payload, start_clipboard_watcher, sync_launch_at_startup,
};
use clipboardx_storage::{BlobStore, HistoryStore, OsSecretStore, VaultStore, crypto::CryptoKeys};
use clipboardx_updater::{
    GitHubUpdateClient, StagedUpdate, UpdateApplyOutcome, current_platform_key,
    detect_self_update_strategy, download_and_verify_release,
};
use gpui_kit::{Image, ImageFormat};
use rust_i18n::t;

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

const MAX_SHARED_IMAGE_CACHE: usize = 24;
/// Upper bound on decoded RGBA texture + encoded byte budget retained by the shared thumbnail LRU (`16 MiB`).
pub const MAX_SHARED_IMAGE_BYTES: usize = 16 * 1024 * 1024;
/// Strict entry cap for the dedicated full-resolution main preview image cache.
pub const MAX_FULL_IMAGE_CACHE: usize = 3;
/// Upper bound on decoded RGBA texture + encoded byte budget for full-resolution preview images (`24 MiB`).
pub const MAX_FULL_IMAGE_BYTES: usize = 24 * 1024 * 1024;

/// Reads width & height directly from a PNG IHDR chunk header with zero external dependencies.
fn png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 24 || &bytes[0..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

/// Estimates total RAM + decoded RGBA GPU texture footprint in bytes for an image cache entry.
pub fn estimate_image_memory_bytes(bytes: &[u8], fallback_w: u32, fallback_h: u32) -> usize {
    let (w, h) = png_dimensions(bytes).unwrap_or((fallback_w, fallback_h));
    let decoded_rgba = (w as usize).saturating_mul(h as usize).saturating_mul(4);
    decoded_rgba.saturating_add(bytes.len()).max(bytes.len())
}

type UiWakeupCallback = Arc<dyn Fn() + Send + Sync>;
type UiWakeupSlot = Arc<Mutex<Option<UiWakeupCallback>>>;
type PendingToastSlot = Arc<Mutex<Option<String>>>;

const NATIVE_OCR_WORKER_TIMEOUT: Duration = Duration::from_secs(30);
const CONFIG_FLUSH_TIMEOUT: Duration = Duration::from_secs(3);

enum ConfigPersistMsg {
    Save { sync_startup: Option<bool> },
    Flush(mpsc::SyncSender<()>),
}

/// Single-threaded serial `config.toml` writer that always snapshots the latest in-memory
/// [`AppConfig`] before persisting, eliminating out-of-order stale overwrites across concurrent
/// settings/window updates and supporting deterministic shutdown flushing.
#[derive(Clone)]
pub(crate) struct ConfigPersister {
    tx: Sender<ConfigPersistMsg>,
}

impl ConfigPersister {
    pub(crate) fn spawn(
        config_store: ConfigStore,
        config: Arc<Mutex<AppConfig>>,
        startup_sync: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Self {
        let (tx, rx) = mpsc::channel::<ConfigPersistMsg>();
        let _ = thread::Builder::new()
            .name("clipboardx-config-writer".to_owned())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut should_save = false;
                    let mut pending_startup: Option<bool> = None;
                    let mut flush_acks = Vec::new();

                    let mut consume = |msg: ConfigPersistMsg| match msg {
                        ConfigPersistMsg::Save { sync_startup } => {
                            should_save = true;
                            if sync_startup.is_some() {
                                pending_startup = sync_startup;
                            }
                        }
                        ConfigPersistMsg::Flush(ack) => {
                            flush_acks.push(ack);
                        }
                    };
                    consume(first);
                    while let Ok(extra) = rx.try_recv() {
                        consume(extra);
                    }

                    if should_save {
                        let latest = config
                            .lock()
                            .map(|c| c.clone())
                            .unwrap_or_else(|_| AppConfig::default());
                        if let Err(err) = config_store.save(&latest) {
                            tracing::warn!(error = %err, "serial config.toml persistence failed");
                        }
                    }
                    if let Some(enabled) = pending_startup {
                        startup_sync(enabled);
                    }
                    for ack in flush_acks {
                        let _ = ack.send(());
                    }
                }
            });
        Self { tx }
    }

    pub(crate) fn schedule_save(&self, sync_startup: Option<bool>) {
        let _ = self.tx.send(ConfigPersistMsg::Save { sync_startup });
    }

    pub(crate) fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::sync_channel(1);
        if self.tx.send(ConfigPersistMsg::Flush(ack_tx)).is_ok() {
            let _ = ack_rx.recv_timeout(CONFIG_FLUSH_TIMEOUT);
        }
    }
}

/// Evaluates whether a newly captured clipboard payload must be dropped before database
/// ingestion according to high-confidence secret filtering and user-defined ignore regex rules.
pub fn should_skip_captured_payload(payload: &ClipboardPayload, cfg: &AppConfig) -> bool {
    let text = match payload {
        ClipboardPayload::Text { plain } | ClipboardPayload::RichText { plain, .. } => {
            plain.as_str()
        }
        ClipboardPayload::Image { .. } | ClipboardPayload::Files { .. } => return false,
    };
    if text.is_empty() {
        return false;
    }
    if cfg.filter_sensitive_secrets && is_high_confidence_secret_text(text) {
        return true;
    }
    if !cfg.ignore_regex_rules.is_empty() && matches_any_ignore_regex(text, &cfg.ignore_regex_rules)
    {
        return true;
    }
    false
}

/// Maps actionable cross-platform paste / autofill restriction errors to localized Toast copy.
pub fn toast_message_for_platform_error(err: &PlatformError) -> Option<String> {
    match err {
        PlatformError::ElevatedTargetBlocked => {
            Some(t!("toast.paste_elevated_blocked").to_string())
        }
        PlatformError::SecureInputBlocked => {
            Some(t!("toast.paste_secure_input_blocked").to_string())
        }
        PlatformError::AccessibilityPermissionDenied => {
            Some(t!("toast.paste_accessibility_denied").to_string())
        }
        _ => None,
    }
}

fn push_toast_to_slot(
    slot: &PendingToastSlot,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    message: String,
) {
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(message);
    }
    let _ = ui_tx.send(UiEvent::ToastUpdated);
    trigger_ui_wakeup(ui_wakeup);
}

/// Releases a GPUI `Arc<Image>` from both the active GPU sprite atlas (`window.drop_image` /
/// `cx.drop_image`) and GPUI's `ImageDecoder` asset cache (`image.remove_asset`).
pub fn release_gpu_image(
    image: Arc<Image>,
    window: Option<&mut gpui_kit::Window>,
    cx: &mut gpui_kit::App,
) {
    if let Some(win) = window
        && let Some(render_img) = Arc::clone(&image).get_render_image(win, cx)
    {
        let _ = win.drop_image(Arc::clone(&render_img));
        cx.drop_image(render_img, Some(win));
    }
    image.remove_asset(cx);
}

/// Cached GPUI image handle plus original pixel dimensions and estimated decoded byte footprint
/// shared across list thumbnails, right preview pane, and hover preview popups.
#[derive(Clone)]
pub struct CachedImageThumb {
    pub image: Arc<Image>,
    pub orig_w: u32,
    pub orig_h: u32,
    pub estimated_bytes: usize,
}

/// Dual-bounded (entry count + decoded byte budget) LRU cache returning evicted `Arc<Image>`
/// handles so the UI thread can explicitly release their GPU textures via `window.drop_image`.
pub struct BoundedImageLruCache {
    entries: HashMap<ClipItemId, CachedImageThumb>,
    order: VecDeque<ClipItemId>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl BoundedImageLruCache {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
        }
    }

    pub fn get(&mut self, id: ClipItemId) -> Option<CachedImageThumb> {
        let hit = self.entries.get(&id).cloned()?;
        if self.order.back().copied() != Some(id) {
            self.order.retain(|&x| x != id);
            self.order.push_back(id);
        }
        Some(hit)
    }

    /// Inserts `entry` and evicts least-recently-used entries until both count and byte budget
    /// constraints are satisfied (always retaining the newly inserted entry), returning every
    /// evicted `Arc<Image>` for explicit GPU atlas release.
    pub fn insert(&mut self, id: ClipItemId, entry: CachedImageThumb) -> Vec<Arc<Image>> {
        let mut evicted = Vec::new();
        if let Some(prev) = self.entries.remove(&id) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.estimated_bytes);
            self.order.retain(|&x| x != id);
            if !Arc::ptr_eq(&prev.image, &entry.image) {
                evicted.push(prev.image);
            }
        }

        let incoming_bytes = entry.estimated_bytes;
        while !self.entries.is_empty()
            && (self.entries.len() >= self.max_entries
                || self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes)
        {
            if let Some(old_id) = self.order.pop_front() {
                if let Some(old_entry) = self.entries.remove(&old_id) {
                    self.total_bytes = self.total_bytes.saturating_sub(old_entry.estimated_bytes);
                    evicted.push(old_entry.image);
                }
            } else {
                break;
            }
        }

        self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
        self.entries.insert(id, entry);
        self.order.push_back(id);
        evicted
    }

    pub fn drain(&mut self) -> Vec<Arc<Image>> {
        self.order.clear();
        self.order.shrink_to_fit();
        self.total_bytes = 0;
        let drained = self.entries.drain().map(|(_, entry)| entry.image).collect();
        self.entries.shrink_to_fit();
        drained
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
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
    image_cache: RefCell<BoundedImageLruCache>,
    full_image_cache: RefCell<BoundedImageLruCache>,
    evicted_gpu_images: RefCell<Vec<Arc<Image>>>,
    _watcher: Mutex<Option<ClipboardWatcherHandle>>,
    ui_rx: Mutex<Receiver<UiEvent>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
    pending_toast: PendingToastSlot,
}

impl AppRuntime {
    /// Initializes directories, master keys, encrypted history & vault stores,
    /// OS tray, global hotkeys, and background clipboard capture.
    pub fn bootstrap(
        before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
    ) -> Result<Rc<Self>, ClipboardXError> {
        let paths = AppPaths::resolve_default()?;
        ensure_runtime_dirs(&paths)?;

        let _ = cleanup_stale_temp_drag_pngs(Duration::from_secs(300));

        let config_store = ConfigStore::new(paths.config_path.clone());
        let config = config_store.load_or_default()?;
        rust_i18n::set_locale(config.locale.code());

        let caps = clipboardx_platform::detect_capabilities();
        let secret_store = Arc::new(OsSecretStore::with_policy(
            caps.secret_store_policy,
            paths.data_dir.as_path(),
        ));
        let master_key = secret_store.get_or_create_master_key()?;
        let keys = CryptoKeys::derive_from_master(&master_key)?;

        before_opening_data()?;
        let blobs = BlobStore::new(paths.blobs_dir.clone(), keys.blob_key)?;
        let store = HistoryStore::open(&paths.history_db_path, &keys.db_key_hex, blobs)?;
        let service = ClipboardService::new(store);

        let vault_store = VaultStore::new(paths.vault_db_path.clone());
        let vault = VaultService::new(vault_store, secret_store);
        if caps.supports_trusted_vault_keyring()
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
            Arc::new(|enabled| {
                if let Err(err) = sync_launch_at_startup(enabled) {
                    tracing::warn!(error = %err, "launch-at-startup synchronization failed");
                }
            }),
        );

        let plugins_dir = paths.plugins_dir.clone();
        let ocr_plugins = OcrPluginManager::new(plugins_dir.clone());
        let ocr_in_flight = Arc::new(Mutex::new(HashSet::new()));
        let (ocr_tx, ocr_rx) = mpsc::channel::<ClipItemId>();
        spawn_background_ocr_worker(
            service.clone(),
            Arc::clone(&shared_config),
            plugins_dir.clone(),
            Arc::clone(&ocr_in_flight),
            ocr_rx,
            ui_tx.clone(),
            Arc::clone(&ui_wakeup),
        );

        let watcher = {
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
        };

        let ocr_download_status = Arc::new(Mutex::new(OcrDownloadStatus::Idle));
        let update_status = Arc::new(Mutex::new(UpdateStatus::Idle));
        let updates_dir = paths.updates_dir.clone();

        spawn_periodic_update_check(
            Arc::clone(&shared_config),
            Arc::clone(&update_status),
            ui_tx.clone(),
            Arc::clone(&ui_wakeup),
        );

        spawn_background_maintenance(
            service.clone(),
            Arc::clone(&shared_config),
            paths.data_dir.join("wakeup.signal"),
            ui_tx.clone(),
            Arc::clone(&ui_wakeup),
        );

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

    /// Attempts to create and attach the OS tray icon if not already present.
    /// Returns `true` if a live tray icon is now active.
    pub fn ensure_tray_created(&self) -> bool {
        if self.has_tray() {
            return true;
        }
        let pause_label = if self.is_paused() {
            t!("tray.resume")
        } else {
            t!("tray.pause_manual")
        };
        match TrayService::create(
            &t!("tray.show_hide"),
            &pause_label,
            &t!("tray.settings"),
            &t!("tray.quit"),
        ) {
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

    /// Takes the latest queued Toast message, if any.
    pub fn take_pending_toast(&self) -> Option<String> {
        self.pending_toast.lock().ok().and_then(|mut g| g.take())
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

    /// Returns an already warmed image thumbnail from the shared UI-thread LRU cache.
    pub fn cached_image_thumb(&self, id: ClipItemId) -> Option<CachedImageThumb> {
        self.image_cache.borrow_mut().get(id)
    }

    /// Returns an already loaded full-resolution preview image from the dedicated preview LRU.
    pub fn cached_image_full(&self, id: ClipItemId) -> Option<CachedImageThumb> {
        self.full_image_cache.borrow_mut().get(id)
    }

    fn insert_image_cache(&self, id: ClipItemId, entry: CachedImageThumb) {
        let evicted = self.image_cache.borrow_mut().insert(id, entry);
        if !evicted.is_empty() {
            self.evicted_gpu_images.borrow_mut().extend(evicted);
        }
    }

    fn insert_full_image_cache(&self, id: ClipItemId, entry: CachedImageThumb) {
        let evicted = self.full_image_cache.borrow_mut().insert(id, entry);
        if !evicted.is_empty() {
            self.evicted_gpu_images.borrow_mut().extend(evicted);
        }
    }

    /// Takes any `Arc<Image>` handles evicted by the byte-bounded LRU so the UI thread can drop
    /// their GPU textures explicitly via `window.drop_image`.
    pub fn take_evicted_gpu_images(&self) -> Vec<Arc<Image>> {
        let mut pending = self.evicted_gpu_images.borrow_mut();
        std::mem::take(&mut *pending)
    }

    /// Releases every LRU-evicted image from GPUI's GPU sprite atlas and asset cache.
    pub fn flush_evicted_gpu_images(
        &self,
        mut window: Option<&mut gpui_kit::Window>,
        cx: &mut gpui_kit::App,
    ) {
        for image in self.take_evicted_gpu_images() {
            release_gpu_image(image, window.as_deref_mut(), cx);
        }
    }

    /// Evicts all cached full-resolution preview handles (e.g. when hiding the panel or entering
    /// standby) so large decoded bitmaps never stay resident in RAM/VRAM.
    pub fn drain_full_image_cache(&self) -> Vec<Arc<Image>> {
        self.full_image_cache.borrow_mut().drain()
    }

    /// Evicts all cached thumbnail & full-preview handles (plus any pending evicted handles)
    /// during idle standby and shrinks backing storage.
    pub fn drain_image_cache(&self) -> Vec<Arc<Image>> {
        let mut drained = self.image_cache.borrow_mut().drain();
        drained.extend(self.full_image_cache.borrow_mut().drain());
        let mut pending = self.evicted_gpu_images.borrow_mut();
        drained.append(&mut pending);
        pending.shrink_to_fit();
        drained
    }

    /// Asks both encrypted SQLite stores to release non-essential page cache memory.
    pub fn reclaim_storage_memory(&self) {
        self.service.store().shrink_memory();
        self.vault.shrink_memory();
    }

    /// Loads and caches an image clip's thumbnail/blob handle from a summary row so list icons,
    /// right preview pane, and hover popups reuse the exact same decoded GPUI `Arc<Image>`.
    pub fn warm_image_thumb_from_summary(&self, summary: &ClipSummary) -> Option<CachedImageThumb> {
        if summary.kind != ClipKind::Image {
            return None;
        }
        if let Some(hit) = self.cached_image_thumb(summary.id) {
            return Some(hit);
        }
        let meta: serde_json::Value = serde_json::from_str(&summary.meta_json).unwrap_or_default();
        let orig_w = meta["width"].as_u64().unwrap_or(0) as u32;
        let orig_h = meta["height"].as_u64().unwrap_or(0) as u32;

        let blobs = self.service.store().blobs();
        let bytes = summary
            .thumb_ref
            .as_deref()
            .and_then(|r| blobs.get_image_png_bytes(r).ok())
            .or_else(|| {
                self.service
                    .get_item(summary.id)
                    .ok()
                    .and_then(|it| it.blob_ref)
                    .and_then(|r| blobs.get_image_png_bytes(&r).ok())
            })?;
        let estimated_bytes = estimate_image_memory_bytes(&bytes, orig_w, orig_h);
        let entry = CachedImageThumb {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
            orig_w,
            orig_h,
            estimated_bytes,
        };
        self.insert_image_cache(summary.id, entry.clone());
        Some(entry)
    }

    /// Resolves a cached or freshly decrypted `CachedImageThumb` by `ClipItemId`.
    pub fn get_or_load_image_thumb(&self, id: ClipItemId) -> Option<CachedImageThumb> {
        if let Some(hit) = self.cached_image_thumb(id) {
            return Some(hit);
        }
        let item = self.service.get_item(id).ok()?;
        if item.summary.kind != ClipKind::Image {
            return None;
        }
        let meta: serde_json::Value =
            serde_json::from_str(&item.summary.meta_json).unwrap_or_default();
        let orig_w = meta["width"].as_u64().unwrap_or(0) as u32;
        let orig_h = meta["height"].as_u64().unwrap_or(0) as u32;

        let blobs = self.service.store().blobs();
        let bytes = item
            .summary
            .thumb_ref
            .as_deref()
            .and_then(|r| blobs.get_image_png_bytes(r).ok())
            .or_else(|| {
                item.blob_ref
                    .as_deref()
                    .and_then(|r| blobs.get_image_png_bytes(r).ok())
            })?;
        let estimated_bytes = estimate_image_memory_bytes(&bytes, orig_w, orig_h);
        let entry = CachedImageThumb {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
            orig_w,
            orig_h,
            estimated_bytes,
        };
        self.insert_image_cache(id, entry.clone());
        Some(entry)
    }

    /// Resolves a cached or freshly decrypted full-resolution `CachedImageThumb` for the main
    /// preview canvas and desktop stickers, preferring the original encrypted `blob_ref` payload
    /// and falling back to `thumb_ref` only when the full blob is unavailable.
    pub fn get_or_load_image_full(&self, id: ClipItemId) -> Option<CachedImageThumb> {
        if let Some(hit) = self.cached_image_full(id) {
            return Some(hit);
        }
        let item = self.service.get_item(id).ok()?;
        if item.summary.kind != ClipKind::Image {
            return None;
        }
        let meta: serde_json::Value =
            serde_json::from_str(&item.summary.meta_json).unwrap_or_default();
        let mut orig_w = meta["width"].as_u64().unwrap_or(0) as u32;
        let mut orig_h = meta["height"].as_u64().unwrap_or(0) as u32;

        let blobs = self.service.store().blobs();
        let bytes = resolve_full_image_bytes(
            item.blob_ref.as_deref(),
            item.summary.thumb_ref.as_deref(),
            |hash| blobs.get_image_png_bytes(hash).ok(),
        )?;
        if (orig_w == 0 || orig_h == 0)
            && let Some((pw, ph)) = png_dimensions(&bytes)
        {
            orig_w = pw;
            orig_h = ph;
        }
        let estimated_bytes = estimate_image_memory_bytes(&bytes, orig_w, orig_h);
        let entry = CachedImageThumb {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, bytes)),
            orig_w,
            orig_h,
            estimated_bytes,
        };
        self.insert_full_image_cache(id, entry.clone());
        Some(entry)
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
        if let Ok(guard) = self.tray.lock()
            && let Some(tray) = guard.as_ref()
        {
            let label = if next {
                t!("tray.resume")
            } else {
                t!("tray.pause_manual")
            };
            tray.set_paused_label(&label);
        }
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
            // Copy rather than `.take()` so pinned windows can auto-paste multiple items in a row
            // into the same target application without pasting into ClipboardX's own search box.
            let token = self.current_foreground_target();
            spawn_restore_and_paste(
                Arc::clone(&self.platform),
                token,
                "auto-paste",
                Arc::clone(&self.pending_toast),
                self.ui_tx.clone(),
                Arc::clone(&self.ui_wakeup),
            );
        }

        Ok(())
    }

    /// Writes an ad-hoc plain-text string (such as extracted image OCR text on `Shift+Enter`)
    /// to the OS clipboard and triggers focus restoration + paste when `AutoPaste` is enabled.
    pub fn execute_raw_text_paste(&self, plain: String) {
        let payload = clipboardx_model::ClipboardPayload::Text { plain };
        if let Err(err) = self.platform.write_clipboard(&payload) {
            tracing::warn!(error = %err, "write raw text payload failed");
            return;
        }
        let cfg = self.snapshot_config();
        let should_auto_paste =
            cfg.paste_mode == PasteActionMode::AutoPaste && self.capabilities().auto_paste;
        if should_auto_paste {
            let token = self.current_foreground_target();
            spawn_restore_and_paste(
                Arc::clone(&self.platform),
                token,
                "raw text auto-paste",
                Arc::clone(&self.pending_toast),
                self.ui_tx.clone(),
                Arc::clone(&self.ui_wakeup),
            );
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
        self.capabilities().os_kind().is_windows()
            || std::env::var("CLIPBOARDX_RAPIDOCR_MANIFEST_URL")
                .is_ok_and(|url| !url.trim().is_empty())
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

        let manager = self.ocr_plugins.clone();
        let status_arc = Arc::clone(&self.ocr_download_status);
        let config_arc = Arc::clone(&self.config);
        let config_persister = self.config_persister.clone();
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);

        thread::Builder::new()
            .name("clipboardx-rapidocr-download".to_owned())
            .spawn(move || {
                let result = download_rapidocr_manifest_and_install(
                    &manager,
                    &status_arc,
                    &ui_tx,
                    &ui_wakeup,
                );
                match result {
                    Ok(installed) => {
                        let plugin_id = installed.manifest.id;
                        if let Ok(mut cfg) = config_arc.lock() {
                            cfg.active_ocr_plugin = Some(plugin_id);
                        }
                        config_persister.schedule_save(None);
                        if let Ok(mut s) = status_arc.lock() {
                            *s = OcrDownloadStatus::Idle;
                        }
                        let _ = ui_tx.send(UiEvent::ConfigUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    Err(err) => {
                        if let Ok(mut s) = status_arc.lock() {
                            *s = OcrDownloadStatus::Error(err);
                        }
                        let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                }
            })
            .ok();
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

        let channel = self.snapshot_config().update_channel;
        let status_arc = Arc::clone(&self.update_status);
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);
        thread::Builder::new()
            .name("clipboardx-update-check".to_owned())
            .spawn(move || {
                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let next = match client.check_latest(channel) {
                    Ok(Some(info)) => UpdateStatus::Available(info),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(err) => UpdateStatus::Error(err.to_string()),
                };
                if let Ok(mut s) = status_arc.lock() {
                    *s = next;
                }
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(&ui_wakeup);
            })
            .ok();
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

        let staging_dir = self.updates_dir.clone();
        let status_arc = Arc::clone(&self.update_status);
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);
        thread::Builder::new()
            .name("clipboardx-update-download".to_owned())
            .spawn(move || {
                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let staged = std::env::current_exe()
                    .map_err(|err| clipboardx_model::UpdaterError::Install(err.to_string()))
                    .and_then(|current_exe| {
                        download_and_verify_release(
                            &info,
                            &staging_dir,
                            client.public_key_hex(),
                            current_platform_key(),
                            &current_exe,
                        )
                    });
                let next = match staged {
                    Ok(staged) => UpdateStatus::ReadyToRestart { info, staged },
                    Err(err) => UpdateStatus::Error(err.to_string()),
                };
                if let Ok(mut s) = status_arc.lock() {
                    *s = next;
                }
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(&ui_wakeup);
            })
            .ok();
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

fn download_rapidocr_manifest_and_install(
    manager: &OcrPluginManager,
    status_arc: &Arc<Mutex<OcrDownloadStatus>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
) -> Result<InstalledOcrPlugin, String> {
    let mut last_emit = std::time::Instant::now()
        .checked_sub(Duration::from_millis(200))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_stage = "";

    manager
        .install_official_rapidocr_with_progress(|downloaded, total, stage| {
            let now = std::time::Instant::now();
            if stage != last_stage || now.duration_since(last_emit) >= Duration::from_millis(80) {
                last_stage = stage;
                last_emit = now;
                if let Ok(mut s) = status_arc.lock() {
                    *s = OcrDownloadStatus::Downloading {
                        stage: stage.to_owned(),
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                    };
                }
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(ui_wakeup);
            }
        })
        .map_err(|err| err.to_string())
}

const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

fn next_periodic_update_delay(is_first_attempt: bool, failed: bool) -> Duration {
    if is_first_attempt && failed {
        UPDATE_CHECK_RETRY_DELAY
    } else {
        UPDATE_CHECK_PERIODIC_INTERVAL
    }
}

fn spawn_periodic_update_check(
    config: Arc<Mutex<AppConfig>>,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-periodic-update".to_owned())
        .spawn(move || {
            let mut next_sleep = UPDATE_CHECK_STARTUP_DELAY;
            let mut is_first_attempt = true;

            loop {
                thread::sleep(next_sleep);

                let (enabled, channel, ignored_version) = config
                    .lock()
                    .map(|c| {
                        (
                            c.background_auto_update,
                            c.update_channel,
                            c.ignored_update_version.clone(),
                        )
                    })
                    .unwrap_or((false, clipboardx_model::UpdateChannel::Stable, None));

                let already_actionable = status_arc.lock().is_ok_and(|s| {
                    matches!(
                        *s,
                        UpdateStatus::Checking
                            | UpdateStatus::Available(_)
                            | UpdateStatus::Downloading(_)
                            | UpdateStatus::ReadyToRestart { .. }
                    )
                });

                if !enabled || already_actionable {
                    is_first_attempt = false;
                    next_sleep = UPDATE_CHECK_PERIODIC_INTERVAL;
                    continue;
                }

                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let failed = match client.check_latest(channel) {
                    Ok(Some(info)) => {
                        let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
                        let is_ignored = ignored_version.as_deref().is_some_and(|ign| {
                            ign.trim()
                                .trim_start_matches(['v', 'V'])
                                .eq_ignore_ascii_case(clean_found)
                        });
                        if !is_ignored {
                            if let Ok(mut s) = status_arc.lock() {
                                *s = UpdateStatus::Available(info);
                            }
                            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                            trigger_ui_wakeup(&ui_wakeup);
                        }
                        false
                    }
                    Ok(None) => false,
                    Err(err) => {
                        // Offline or rate-limited checks remain quiet in background.
                        tracing::debug!(error = %err, "background update check skipped");
                        true
                    }
                };

                clipboardx_platform::trim_process_working_set();
                next_sleep = next_periodic_update_delay(is_first_attempt, failed);
                is_first_attempt = false;
            }
        })
        .ok();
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

fn trigger_ui_wakeup(slot: &UiWakeupSlot) {
    let cb = slot.lock().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb();
    }
}

fn spawn_background_maintenance(
    service: ClipboardService,
    config: Arc<Mutex<AppConfig>>,
    wakeup_signal_path: PathBuf,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    let _ = std::fs::remove_file(&wakeup_signal_path);
    thread::Builder::new()
        .name("clipboardx-maintenance".to_owned())
        .spawn(move || {
            let mut ticks: u64 = 0;
            loop {
                thread::sleep(Duration::from_millis(280));
                ticks = ticks.wrapping_add(1);
                if wakeup_signal_path.exists() {
                    let signal = std::fs::read_to_string(&wakeup_signal_path).unwrap_or_default();
                    let _ = std::fs::remove_file(&wakeup_signal_path);
                    let ev = if signal.trim().eq_ignore_ascii_case("toggle") {
                        UiEvent::TogglePanelFromCli
                    } else {
                        UiEvent::ActivateExistingInstance
                    };
                    let _ = ui_tx.send(ev);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                // Periodically auto-burn expired OTP codes every ~5s when enabled (`ttl > 0`).
                if ticks.is_multiple_of(18) {
                    let otp_ttl = config
                        .lock()
                        .map(|c| c.auto_expire_otp_seconds)
                        .unwrap_or(0);
                    if otp_ttl > 0
                        && let Ok(burned) = service.purge_expired_otp(otp_ttl)
                        && burned > 0
                    {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                }
                // Run initial retention prune ~8s after startup, then every ~30 minutes.
                if ticks == 30 || ticks.is_multiple_of(6400) {
                    let policy = config
                        .lock()
                        .map(|c| c.retention.clone())
                        .unwrap_or_default();
                    if let Ok(pruned) = service.prune_retention(&policy)
                        && pruned > 0
                    {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    clipboardx_platform::trim_process_working_set();
                }
            }
        })
        .ok();
}

fn spawn_background_ocr_worker(
    service: ClipboardService,
    config: Arc<Mutex<AppConfig>>,
    plugins_dir: PathBuf,
    ocr_in_flight: Arc<Mutex<HashSet<ClipItemId>>>,
    ocr_rx: Receiver<ClipItemId>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-ocr-worker".to_owned())
        .spawn(move || {
            while let Ok(item_id) = ocr_rx.recv() {
                {
                    let ocr_png_bytes = match service.load_payload_for_paste(item_id, false) {
                        Ok(ClipboardPayload::Image { png_bytes, .. }) => Some(png_bytes),
                        Ok(payload) => single_image_file_path_from_payload(&payload)
                            .and_then(|path| load_image_file_as_png_bytes(&path)),
                        Err(_) => None,
                    };
                    let recognized = if let Some(png_bytes) = ocr_png_bytes {
                        let active_plugin =
                            config.lock().ok().and_then(|c| c.active_ocr_plugin.clone());
                        if active_plugin.is_none()
                            && clipboardx_platform::capabilities().os_kind().is_windows()
                        {
                            run_isolated_native_ocr(&png_bytes)
                        } else {
                            let provider =
                                resolve_active_provider(active_plugin.as_deref(), &plugins_dir);
                            if provider.is_available() {
                                provider
                                    .recognize_png(&png_bytes, None)
                                    .ok()
                                    .map(|out| out.full_text)
                            } else {
                                tracing::info!(
                                    item_id = item_id.0,
                                    provider = provider.display_name(),
                                    "OCR skipped because no available engine is configured"
                                );
                                None
                            }
                        }
                    } else {
                        None
                    };

                    if let Ok(mut set) = ocr_in_flight.lock() {
                        set.remove(&item_id);
                    }
                    if let Some(full_text) = recognized
                        && !full_text.trim().is_empty()
                        && let Err(err) = service.update_ocr_text(item_id, &full_text)
                    {
                        tracing::warn!(error = %err, "failed to store OCR text");
                    }
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                clipboardx_platform::trim_process_working_set();
            }
        })
        .ok();
}

/// Feeds `input` to `child`'s stdin on a dedicated writer thread while concurrently draining
/// stdout/stderr and polling `try_wait()` up to `timeout` (killing the child on timeout) so
/// pipe buffers can never deadlock and hung workers can never wedge the OCR queue.
fn run_child_with_stdin_and_timeout(
    mut child: std::process::Child,
    input: Vec<u8>,
    timeout: Duration,
) -> Result<std::process::Output, String> {
    use std::io::{Read, Write};

    let writer = child.stdin.take().map(|mut stdin| {
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
            let _ = stdin.flush();
        })
    });
    let stdout_reader = child.stdout.take().map(|mut stdout| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_reader = child.stderr.take().map(|mut stderr| {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        })
    });

    let started = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(h) = writer {
                        let _ = h.join();
                    }
                    if let Some(h) = stdout_reader {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_reader {
                        let _ = h.join();
                    }
                    return Err(format!(
                        "isolated native OCR worker timed out after {}s",
                        timeout.as_secs()
                    ));
                }
                thread::sleep(Duration::from_millis(25));
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait for native OCR worker failed: {err}"));
            }
        }
    };

    if let Some(h) = writer {
        let _ = h.join();
    }
    let stdout = stdout_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_reader
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Executes native Windows WinRT OCR inside a short-lived `--native-ocr-worker` child
/// process so Windows.Media.Ocr language models and COM heaps never remain resident in
/// the main ClipboardX UI process. Falls back to in-process recognition if spawning fails.
fn run_isolated_native_ocr(png_bytes: &[u8]) -> Option<String> {
    use std::process::{Command, Stdio};

    let fallback_in_process = |bytes: &[u8]| {
        clipboardx_ocr::native_provider()
            .recognize_png(bytes, None)
            .ok()
            .map(|out| out.full_text.trim().to_owned())
            .filter(|t| !t.is_empty())
    };

    let Ok(exe) = std::env::current_exe() else {
        return fallback_in_process(png_bytes);
    };
    let mut cmd = Command::new(exe);
    cmd.arg("--native-ocr-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::shell::policy::configure_background_child_command(&mut cmd);

    let Ok(child) = cmd.spawn() else {
        return fallback_in_process(png_bytes);
    };
    let output = match run_child_with_stdin_and_timeout(
        child,
        png_bytes.to_vec(),
        NATIVE_OCR_WORKER_TIMEOUT,
    ) {
        Ok(output) => output,
        Err(err) => {
            tracing::warn!(error = %err, "isolated native OCR worker aborted");
            return None;
        }
    };
    if !output.status.success() {
        let err_msg = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        tracing::warn!(
            code = output.status.code(),
            error = %err_msg,
            "isolated native OCR worker exited with failure"
        );
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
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

/// Restores focus to the previous external foreground window and verifies target ownership
/// before emitting the native paste shortcut; degrades safely to clipboard-only copy on refusal
/// and surfaces actionable platform restriction notices via Toast.
fn spawn_restore_and_paste(
    platform: Arc<DesktopPlatformBridge>,
    token: Option<ForegroundWindowToken>,
    label: &'static str,
    toast_slot: PendingToastSlot,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    let Some(target) = token else {
        tracing::debug!(
            action = label,
            "skipping simulated paste: no prior foreground window"
        );
        return;
    };
    thread::spawn(move || {
        if let Err(err) = platform.restore_and_paste(target) {
            tracing::warn!(
                action = label,
                error = %err,
                "auto-paste restore/verify failed; degrading to clipboard-only copy"
            );
            if let Some(msg) = toast_message_for_platform_error(&err) {
                push_toast_to_slot(&toast_slot, &ui_tx, &ui_wakeup, msg);
            }
        }
    });
}

/// Resolves full-resolution image bytes for the main preview canvas, prioritizing `blob_ref`
/// and falling back to `thumb_ref` only when the full blob is absent or unreadable.
fn resolve_full_image_bytes(
    blob_ref: Option<&str>,
    thumb_ref: Option<&str>,
    mut load_blob: impl FnMut(&str) -> Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    blob_ref
        .and_then(&mut load_blob)
        .or_else(|| thumb_ref.and_then(load_blob))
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
    fn periodic_update_check_delay_policy_retries_startup_failure_then_runs_every_six_hours() {
        assert_eq!(UPDATE_CHECK_STARTUP_DELAY, Duration::from_secs(15));
        assert_eq!(
            next_periodic_update_delay(true, true),
            Duration::from_secs(180)
        );
        assert_eq!(
            next_periodic_update_delay(true, false),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, true),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, false),
            Duration::from_secs(6 * 60 * 60)
        );
    }

    fn dummy_thumb(estimated_bytes: usize) -> CachedImageThumb {
        CachedImageThumb {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, vec![0_u8; 8])),
            orig_w: 100,
            orig_h: 100,
            estimated_bytes,
        }
    }

    #[test]
    fn bounded_image_lru_enforces_byte_budget_and_returns_evicted_handles() {
        let mut cache = BoundedImageLruCache::new(24, 16 * 1024 * 1024);
        let t1 = dummy_thumb(6 * 1024 * 1024);
        let t2 = dummy_thumb(6 * 1024 * 1024);
        let t3 = dummy_thumb(6 * 1024 * 1024);

        let img1 = Arc::clone(&t1.image);
        let img2 = Arc::clone(&t2.image);

        assert!(cache.insert(ClipItemId(1), t1).is_empty());
        assert!(cache.insert(ClipItemId(2), t2).is_empty());
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 12 * 1024 * 1024);

        // Touch item 1 so item 2 becomes the LRU victim.
        assert!(cache.get(ClipItemId(1)).is_some());

        // Inserting a 6 MiB item would exceed 16 MiB (18 MiB > 16 MiB) -> evicts item 2 only.
        let evicted = cache.insert(ClipItemId(3), t3);
        assert_eq!(evicted.len(), 1);
        assert!(Arc::ptr_eq(&evicted[0], &img2));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.total_bytes(), 12 * 1024 * 1024);

        // Inserting an oversized 20 MiB single entry evicts all older entries but keeps itself.
        let huge = dummy_thumb(20 * 1024 * 1024);
        let evicted_all = cache.insert(ClipItemId(4), huge);
        assert_eq!(evicted_all.len(), 2);
        assert!(evicted_all.iter().any(|img| Arc::ptr_eq(img, &img1)));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_bytes(), 20 * 1024 * 1024);

        let drained = cache.drain();
        assert_eq!(drained.len(), 1);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn bounded_image_lru_enforces_entry_count_cap() {
        let mut cache = BoundedImageLruCache::new(3, MAX_SHARED_IMAGE_BYTES);
        for i in 1..=5 {
            let evicted = cache.insert(ClipItemId(i), dummy_thumb(1024));
            if i <= 3 {
                assert!(evicted.is_empty());
            } else {
                assert_eq!(evicted.len(), 1);
            }
        }
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.total_bytes(), 3072);
    }

    #[test]
    fn png_header_dimension_parser_computes_decoded_rgba_budget() {
        let mut header = Vec::from(&b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR"[..]);
        header.extend_from_slice(&400_u32.to_be_bytes());
        header.extend_from_slice(&300_u32.to_be_bytes());
        assert_eq!(png_dimensions(&header), Some((400, 300)));
        assert_eq!(
            estimate_image_memory_bytes(&header, 1920, 1080),
            400 * 300 * 4 + header.len()
        );
        // Falls back to original dimensions when payload is not PNG.
        assert_eq!(estimate_image_memory_bytes(b"raw", 10, 20), 10 * 20 * 4 + 3);
    }

    #[test]
    fn resolve_full_image_bytes_prefers_blob_ref_and_falls_back_to_thumb_ref() {
        let mut requested = Vec::new();
        let bytes = resolve_full_image_bytes(Some("full_hash"), Some("thumb_hash"), |hash| {
            requested.push(hash.to_owned());
            match hash {
                "full_hash" => Some(b"FULL-PNG".to_vec()),
                "thumb_hash" => Some(b"THUMB-PNG".to_vec()),
                _ => None,
            }
        });
        assert_eq!(bytes.as_deref(), Some(b"FULL-PNG".as_slice()));
        assert_eq!(requested, vec!["full_hash".to_owned()]);

        // When blob_ref read fails, seamlessly falls back to thumb_ref.
        let mut fallback_requested = Vec::new();
        let fallback = resolve_full_image_bytes(Some("missing_full"), Some("thumb_hash"), |hash| {
            fallback_requested.push(hash.to_owned());
            (hash == "thumb_hash").then(|| b"THUMB-PNG".to_vec())
        });
        assert_eq!(fallback.as_deref(), Some(b"THUMB-PNG".as_slice()));
        assert_eq!(
            fallback_requested,
            vec!["missing_full".to_owned(), "thumb_hash".to_owned()]
        );

        // When blob_ref is absent, loads thumb_ref directly.
        let thumb_only = resolve_full_image_bytes(None, Some("thumb_hash"), |hash| {
            (hash == "thumb_hash").then(|| b"THUMB-ONLY".to_vec())
        });
        assert_eq!(thumb_only.as_deref(), Some(b"THUMB-ONLY".as_slice()));
    }

    #[test]
    fn full_image_cache_enforces_strict_entry_and_byte_budget() {
        let mut cache = BoundedImageLruCache::new(MAX_FULL_IMAGE_CACHE, MAX_FULL_IMAGE_BYTES);
        // Three 7 MiB full-resolution previews fit inside the 3-entry / 24 MiB budget.
        assert!(
            cache
                .insert(ClipItemId(1), dummy_thumb(7 * 1024 * 1024))
                .is_empty()
        );
        assert!(
            cache
                .insert(ClipItemId(2), dummy_thumb(7 * 1024 * 1024))
                .is_empty()
        );
        assert!(
            cache
                .insert(ClipItemId(3), dummy_thumb(7 * 1024 * 1024))
                .is_empty()
        );
        assert_eq!(cache.len(), MAX_FULL_IMAGE_CACHE);

        // Fourth entry evicts oldest entry to honor strict entry cap.
        let evicted = cache.insert(ClipItemId(4), dummy_thumb(7 * 1024 * 1024));
        assert_eq!(evicted.len(), 1);
        assert_eq!(cache.len(), MAX_FULL_IMAGE_CACHE);

        // A single 32 MiB 4K screenshot evicts all prior entries so only 1 huge image stays resident.
        let evicted_for_4k = cache.insert(ClipItemId(5), dummy_thumb(32 * 1024 * 1024));
        assert_eq!(evicted_for_4k.len(), 3);
        assert_eq!(cache.len(), 1);

        // Hiding/standby drain releases everything immediately.
        assert_eq!(cache.drain().len(), 1);
        assert_eq!(cache.len(), 0);
        assert_eq!(cache.total_bytes(), 0);
    }

    #[test]
    fn serial_config_persister_always_writes_latest_snapshot_in_order() {
        let dir = std::env::temp_dir().join(format!(
            "clipboardx_serial_cfg_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let cfg_path = dir.join("config.toml");
        let store = ConfigStore::new(cfg_path.clone());
        let shared = Arc::new(Mutex::new(AppConfig::default()));
        let persister =
            ConfigPersister::spawn(store.clone(), Arc::clone(&shared), Arc::new(|_| {}));

        for step in 1..=25u32 {
            if let Ok(mut cfg) = shared.lock() {
                cfg.vault_timeout_minutes = step;
                cfg.show_tray_icon = step % 2 == 1;
            }
            persister.schedule_save(None);
        }
        persister.flush();

        let loaded = store.load_or_default().ok();
        assert!(loaded.is_some());
        if let Some(cfg) = loaded {
            assert_eq!(cfg.vault_timeout_minutes, 25);
            assert!(cfg.show_tray_icon);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn payload_privacy_filter_skips_secrets_and_ignore_regex_rules() {
        let mut cfg = AppConfig::default();
        let secret = ClipboardPayload::Text {
            plain: "ghp_1234567890abcdefghij1234567890abcd".to_owned(),
        };
        assert!(!should_skip_captured_payload(&secret, &cfg));

        cfg.filter_sensitive_secrets = true;
        assert!(should_skip_captured_payload(&secret, &cfg));

        let ordinary = ClipboardPayload::Text {
            plain: "INTERNAL_TOKEN_999".to_owned(),
        };
        assert!(!should_skip_captured_payload(&ordinary, &cfg));

        cfg.ignore_regex_rules = vec![r"^INTERNAL_TOKEN_\d+$".to_owned()];
        assert!(should_skip_captured_payload(&ordinary, &cfg));
    }

    #[test]
    fn platform_paste_errors_map_to_localized_toast_messages() {
        rust_i18n::set_locale("zh-CN");
        let elevated_zh = toast_message_for_platform_error(&PlatformError::ElevatedTargetBlocked);
        assert!(elevated_zh.as_deref().is_some_and(|s| s.contains("管理员")));
        let secure_zh = toast_message_for_platform_error(&PlatformError::SecureInputBlocked);
        assert!(secure_zh.as_deref().is_some_and(|s| s.contains("安全")));
        let ax_zh = toast_message_for_platform_error(&PlatformError::AccessibilityPermissionDenied);
        assert!(ax_zh.as_deref().is_some_and(|s| s.contains("辅助功能")));

        rust_i18n::set_locale("en-US");
        let elevated_en = toast_message_for_platform_error(&PlatformError::ElevatedTargetBlocked);
        assert!(
            elevated_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("elevated"))
        );
        let secure_en = toast_message_for_platform_error(&PlatformError::SecureInputBlocked);
        assert!(
            secure_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("secure"))
        );
        let ax_en = toast_message_for_platform_error(&PlatformError::AccessibilityPermissionDenied);
        assert!(
            ax_en
                .as_deref()
                .is_some_and(|s| s.to_ascii_lowercase().contains("accessibility"))
        );
        assert!(toast_message_for_platform_error(&PlatformError::Window("other".into())).is_none());
        rust_i18n::set_locale("zh-CN");
    }

    #[test]
    fn resolve_paste_plain_mode_inverts_when_default_plain_enabled() {
        assert!(!AppRuntime::resolve_paste_plain_mode(false, false));
        assert!(AppRuntime::resolve_paste_plain_mode(false, true));
        assert!(AppRuntime::resolve_paste_plain_mode(true, false));
        assert!(!AppRuntime::resolve_paste_plain_mode(true, true));
    }
}
