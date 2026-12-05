//! Event-driven application runtime coordinating the platform bundle, SQLite I/O thread,
//! single-writer engine actor, OCR worker, global hotkeys, clipboard watcher, and system tray.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use cbx_engine::{
    CoreEngineHandle, EngineCommand, QuerySpec, RenderSnapshot, classify_text,
    truncate_preview_streaming,
};
use cbx_model::{
    AppConfig, CapturedClipboardEvent, ClipItemId, ClipKind, ClipboardPayload, ColdClipDetail,
    ForegroundWindowToken, HotkeyEventKind, OcrResultEvent, PowerEvent, SmartSubtype, TrayEvent,
    WakeupCommand,
};
use cbx_ocr::{OcrRequest, OcrServiceHandle};
use cbx_plat_clipboard::ClipboardWatchHandle;
use cbx_plat_desktop::{SingleInstanceGuard, TrayHostHandle, TrayMenuLabels};
use cbx_plat_input::HotkeyRegistrationGuard;
use cbx_plat_system::PowerSubscriptionGuard;
use cbx_platform_bundle::PlatformBundle;
use cbx_storage_blob::{CasBlobStore, sha256_hex};
use cbx_storage_sqlite::{HistoryRepository, NewClipInput, QuickClearReport};
use cbx_ui_primitives::BRAND_TRAY_ICON_PNG;
use crossbeam_channel::{Receiver, Sender, bounded};

use crate::config_store::{DerivedStorageKeys, load_config, resolve_master_key, save_config};
use crate::i18n::CopyBook;

/// Asynchronous events pushed to the GPUI thread without polling timers.
#[derive(Debug)]
pub enum UiSignal {
    SnapshotUpdated,
    DetailLoaded(ColdClipDetail),
    BlobBytesLoaded {
        hash: String,
        is_thumb: bool,
        bytes: Vec<u8>,
    },
    QuickClearFinished(QuickClearReport),
    Hotkey(HotkeyEventKind),
    Tray(TrayEvent),
    Wakeup,
    OcrFinished(OcrResultEvent),
    Power,
}

enum StorageTask {
    HydrateInitial,
    IngestClipboard(CapturedClipboardEvent),
    LoadDetail(ClipItemId),
    LoadBlob {
        hash: String,
        is_thumb: bool,
    },
    RunOcrForBlob {
        item_id: ClipItemId,
        hash: String,
    },
    PreparePasteItem {
        id: ClipItemId,
        kind: ClipKind,
        target: Option<ForegroundWindowToken>,
        auto_paste: bool,
        move_to_top: bool,
    },
    SetFavorite {
        id: ClipItemId,
        favorite: bool,
    },
    DeleteClip(ClipItemId),
    SaveOcrText {
        id: ClipItemId,
        text: String,
    },
    ClearHistoryKeepFavoritesAndAccounts,
    SaveConfig(Arc<AppConfig>),
    TrimIdleMemory,
    Shutdown,
}

/// Live runtime facade held by the GPUI root entity.
pub struct AppRuntime {
    pub platform: PlatformBundle,
    pub engine: CoreEngineHandle,
    pub ocr: OcrServiceHandle,
    pub ui_rx: Receiver<UiSignal>,
    storage_tx: Sender<StorageTask>,
    paused_flag: Arc<AtomicBool>,
    last_foreground: Mutex<Option<ForegroundWindowToken>>,
    _single_instance: Option<SingleInstanceGuard>,
    _clipboard_watch: Option<ClipboardWatchHandle>,
    _hotkey_guard: Option<HotkeyRegistrationGuard>,
    _tray_guard: Option<TrayHostHandle>,
    _power_guard: Option<PowerSubscriptionGuard>,
}

impl AppRuntime {
    /// Initializes storage, engine, OCR, clipboard watcher, hotkeys, and tray.
    /// Returns `Ok(None)` when another primary instance is already running and has been woken up.
    pub fn bootstrap_with_dir(
        data_dir: PathBuf,
        isolated_local: bool,
    ) -> Result<Option<Self>, String> {
        let platform = PlatformBundle::native();
        let (ui_tx, ui_rx) = bounded::<UiSignal>(256);

        let single_instance = if isolated_local {
            None
        } else {
            let wake_tx = ui_tx.clone();
            match platform
                .desktop
                .acquire_single_instance(Box::new(move |_cmd| {
                    let _ = wake_tx.try_send(UiSignal::Wakeup);
                })) {
                Ok(Some(guard)) => Some(guard),
                Ok(None) => {
                    let _ = platform
                        .desktop
                        .notify_primary_instance(WakeupCommand::TogglePanel);
                    return Ok(None);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "single-instance lock failed; continuing standalone");
                    None
                }
            }
        };

        let config = Arc::new(load_config(&data_dir));
        let master_key = resolve_master_key(&data_dir, platform.system.as_ref(), isolated_local)
            .map_err(|e| format!("resolve master key failed: {e}"))?;
        let derived = DerivedStorageKeys::derive_from_master(&master_key)
            .map_err(|e| format!("derive storage keys failed: {e}"))?;

        let snap_tx = ui_tx.clone();
        let engine = CoreEngineHandle::spawn(
            Arc::clone(&config),
            Box::new(move |_generation| {
                let _ = snap_tx.try_send(UiSignal::SnapshotUpdated);
            }),
        );

        let (storage_tx, storage_rx) = bounded::<StorageTask>(256);
        let paused_flag = Arc::new(AtomicBool::new(false));

        if isolated_local {
            // Ensure encrypted history.db is created synchronously before worker spawn for smoke tests.
            let _ = HistoryRepository::open(&data_dir.join("history.db"), &derived.db_key_hex);
        }

        let ocr_ui_tx = ui_tx.clone();
        let ocr_storage_tx = storage_tx.clone();
        let ocr_engine = engine.clone();
        let ocr = OcrServiceHandle::spawn(
            Arc::clone(&platform.system),
            data_dir.join("plugins").join("ocr"),
            config.active_ocr_plugin.clone(),
            Box::new(move |ev| {
                if let Ok(ref out) = ev.result {
                    let _ = ocr_storage_tx.try_send(StorageTask::SaveOcrText {
                        id: ev.item_id,
                        text: out.full_text.clone(),
                    });
                }
                let _ = ocr_ui_tx.try_send(UiSignal::OcrFinished(ev));
            }),
        );
        ocr_engine.send(EngineCommand::UpdateOcrCapability(
            ocr.capability_snapshot(),
        ));

        spawn_storage_worker(
            data_dir.clone(),
            derived,
            platform.clone(),
            engine.clone(),
            ocr.clone(),
            ui_tx.clone(),
            storage_rx,
        );
        let _ = storage_tx.send(StorageTask::HydrateInitial);

        let clip_storage_tx = storage_tx.clone();
        let clip_paused = Arc::clone(&paused_flag);
        let clipboard_watch = platform
            .clipboard
            .start_watcher(Box::new(move |ev| {
                if !clip_paused.load(Ordering::Acquire) {
                    let _ = clip_storage_tx.try_send(StorageTask::IngestClipboard(ev));
                }
            }))
            .ok();

        let hk_tx = ui_tx.clone();
        let hotkey_guard = platform
            .input
            .register_hotkeys(
                &config.toggle_hotkey,
                &config.compact_hotkey,
                &config.pause_hotkey,
                Box::new(move |ev| {
                    let _ = hk_tx.try_send(UiSignal::Hotkey(ev));
                }),
            )
            .ok();

        let tray_guard = start_tray_host(&platform, &config, ui_tx.clone());

        let power_tx = ui_tx.clone();
        let power_clip = Arc::clone(&platform.clipboard);
        let power_guard = platform
            .system
            .subscribe_power_events(Box::new(move |ev| {
                if ev == PowerEvent::SystemResumed {
                    power_clip.on_power_resumed();
                }
                let _ = power_tx.try_send(UiSignal::Power);
            }))
            .ok();

        Ok(Some(Self {
            platform,
            engine,
            ocr,
            ui_rx,
            storage_tx,
            paused_flag,
            last_foreground: Mutex::new(None),
            _single_instance: single_instance,
            _clipboard_watch: clipboard_watch,
            _hotkey_guard: hotkey_guard,
            _tray_guard: tray_guard,
            _power_guard: power_guard,
        }))
    }

    pub fn snapshot(&self) -> Arc<RenderSnapshot> {
        self.engine.snapshot()
    }

    pub fn set_query(&self, query: QuerySpec) {
        self.engine.send(EngineCommand::SetQuery(query));
    }

    pub fn request_detail(&self, id: ClipItemId) {
        let _ = self.storage_tx.try_send(StorageTask::LoadDetail(id));
    }

    pub fn request_blob(&self, hash: String, is_thumb: bool) {
        let _ = self
            .storage_tx
            .try_send(StorageTask::LoadBlob { hash, is_thumb });
    }

    pub fn toggle_favorite(&self, id: ClipItemId, favorite: bool) {
        let _ = self
            .storage_tx
            .try_send(StorageTask::SetFavorite { id, favorite });
    }

    pub fn delete_clip(&self, id: ClipItemId) {
        let _ = self.storage_tx.try_send(StorageTask::DeleteClip(id));
    }

    pub fn execute_quick_clear(&self) {
        let _ = self
            .storage_tx
            .try_send(StorageTask::ClearHistoryKeepFavoritesAndAccounts);
    }

    pub fn capture_external_foreground(&self) {
        if let Some(tok) = self.platform.window_focus.capture_foreground_window()
            && let Ok(mut guard) = self.last_foreground.lock()
        {
            *guard = Some(tok);
        }
    }

    pub fn update_config(&self, config: AppConfig) {
        let prev_autostart = self.snapshot().config.launch_at_startup;
        let mut sanitized = config;
        sanitized.ui_scale_percent = sanitized.ui_scale_percent.clamp(100, 140);
        if sanitized.launch_at_startup != prev_autostart
            && let Ok(exe) = std::env::current_exe()
        {
            let _ = self
                .platform
                .desktop
                .set_launch_at_startup(sanitized.launch_at_startup, &exe);
        }
        let arc = Arc::new(sanitized);
        let labels = build_tray_labels(&arc);
        let paused = self.paused_flag.load(Ordering::Acquire);
        self.platform
            .desktop
            .update_tray_menu_state(paused, &labels);
        self.engine
            .send(EngineCommand::UpdateConfig(Arc::clone(&arc)));
        let _ = self.storage_tx.try_send(StorageTask::SaveConfig(arc));
    }

    pub fn toggle_pause(&self) -> bool {
        let next = !self.paused_flag.load(Ordering::Acquire);
        self.paused_flag.store(next, Ordering::Release);
        self.engine.send(EngineCommand::SetMonitoringPaused(next));
        let cfg = self.snapshot().config.clone();
        self.platform
            .desktop
            .update_tray_menu_state(next, &build_tray_labels(&cfg));
        next
    }

    /// Loads the full item payload by primary key (image blob, file list, or untruncated text) on
    /// the I/O thread, writes it to the OS clipboard, records usage according to `move_to_top`,
    /// and dispatches Stage-2 verified auto-paste when `auto_paste` is enabled with a valid target.
    pub fn commit_item_paste(
        &self,
        id: ClipItemId,
        kind: ClipKind,
        target: Option<ForegroundWindowToken>,
        auto_paste: bool,
        move_to_top: bool,
    ) {
        let _ = self.storage_tx.try_send(StorageTask::PreparePasteItem {
            id,
            kind,
            target,
            auto_paste,
            move_to_top,
        });
    }

    pub fn last_captured_foreground(&self) -> Option<ForegroundWindowToken> {
        self.last_foreground.lock().ok().and_then(|guard| *guard)
    }

    /// Stage 1: Synchronously restores OS foreground focus to the last captured external app on
    /// the UI thread regardless of AutoPaste settings, Accessibility trust, or Secure Input state.
    pub fn restore_foreground_now(&self) -> Option<ForegroundWindowToken> {
        let target = self.last_captured_foreground();
        if let Some(tok) = target {
            let _ = self.platform.window_focus.restore_foreground_window(tok);
        }
        target
    }

    /// Decrypts the image blob on the storage thread and submits its PNG bytes directly to OCR.
    pub fn request_ocr_for_blob(&self, item_id: ClipItemId, hash: String) {
        let _ = self
            .storage_tx
            .try_send(StorageTask::RunOcrForBlob { item_id, hash });
    }

    pub fn trim_idle_memory(&self) {
        let _ = self.storage_tx.try_send(StorageTask::TrimIdleMemory);
        self.platform.system.trim_process_working_set();
    }
}

impl Drop for AppRuntime {
    fn drop(&mut self) {
        let _ = self.storage_tx.try_send(StorageTask::Shutdown);
        self.engine.send(EngineCommand::Shutdown);
        self.ocr.shutdown();
    }
}

fn build_tray_labels(config: &AppConfig) -> TrayMenuLabels {
    let copy = CopyBook(config.locale);
    TrayMenuLabels {
        toggle_panel: copy.pick("显示 / 隐藏面板", "Show / Hide Panel").to_owned(),
        pause_monitoring: copy.pick("暂停剪贴板监听", "Pause Monitoring").to_owned(),
        resume_monitoring: copy.pick("恢复剪贴板监听", "Resume Monitoring").to_owned(),
        clear_history_keep_fav_and_accounts: copy.clear_history_action().to_owned(),
        open_settings: copy.pick("偏好设置", "Settings").to_owned(),
        quit: copy.pick("退出 ClipboardX", "Quit ClipboardX").to_owned(),
    }
}

fn start_tray_host(
    platform: &PlatformBundle,
    config: &AppConfig,
    ui_tx: Sender<UiSignal>,
) -> Option<TrayHostHandle> {
    let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG)
        .ok()?
        .into_rgba8();
    let (w, h) = decoded.dimensions();
    let labels = build_tray_labels(config);
    platform
        .desktop
        .start_tray(
            decoded.into_raw(),
            w,
            h,
            "ClipboardX",
            &labels,
            Box::new(move |ev| {
                let _ = ui_tx.try_send(UiSignal::Tray(ev));
            }),
        )
        .ok()
}

fn spawn_storage_worker(
    data_dir: PathBuf,
    keys: DerivedStorageKeys,
    platform: PlatformBundle,
    engine: CoreEngineHandle,
    ocr: OcrServiceHandle,
    ui_tx: Sender<UiSignal>,
    rx: Receiver<StorageTask>,
) {
    let _ = std::thread::Builder::new()
        .name("cbx-sqlite-io".to_owned())
        .spawn(move || {
            let db_path = data_dir.join("history.db");
            let blob_dir = data_dir.join("blobs");
            let Ok(mut repo) = HistoryRepository::open(&db_path, &keys.db_key_hex) else {
                tracing::error!("failed to open encrypted history.db");
                return;
            };
            let Ok(blobs) = CasBlobStore::new(blob_dir, keys.blob_key) else {
                tracing::error!("failed to initialize encrypted blob store");
                return;
            };
            let ocr_seq = AtomicU64::new(1);

            let rehydrate = |repo: &HistoryRepository, engine: &CoreEngineHandle| {
                if let Ok(rows) = repo.hydrate_hot_rows(5_000) {
                    let mapped = rows
                        .into_iter()
                        .map(|(meta, preview, pinyin, ocr)| {
                            let haystack = format!("{preview} {pinyin} {ocr}");
                            (meta, haystack)
                        })
                        .collect();
                    engine.send(EngineCommand::HydrateHotRows(mapped));
                }
            };

            let sync_single_row =
                |repo: &HistoryRepository, engine: &CoreEngineHandle, id: ClipItemId| {
                    if let Ok(Some((meta, preview, pinyin, ocr))) = repo.load_hot_row(id) {
                        let haystack = format!("{preview} {pinyin} {ocr}");
                        engine.send(EngineCommand::UpsertHotRow { meta, haystack });
                    }
                };

            while let Ok(task) = rx.recv() {
                match task {
                    StorageTask::HydrateInitial => {
                        rehydrate(&repo, &engine);
                        engine.send(EngineCommand::UpdateOcrCapability(
                            ocr.capability_snapshot(),
                        ));
                    }
                    StorageTask::IngestClipboard(ev) => {
                        if let Ok(Some(id)) = ingest_event(&mut repo, &blobs, ev) {
                            sync_single_row(&repo, &engine, id);
                        }
                    }
                    StorageTask::LoadDetail(id) => {
                        if let Ok(Some(detail)) = repo.load_cold_detail(id) {
                            let _ = ui_tx.try_send(UiSignal::DetailLoaded(detail));
                        }
                    }
                    StorageTask::LoadBlob { hash, is_thumb } => {
                        if let Ok(bytes) = blobs.get_bytes(&hash) {
                            let _ = ui_tx.try_send(UiSignal::BlobBytesLoaded {
                                hash,
                                is_thumb,
                                bytes,
                            });
                        }
                    }
                    StorageTask::RunOcrForBlob { item_id, hash } => {
                        engine.send(EngineCommand::UpdateOcrCapability(
                            ocr.capability_snapshot(),
                        ));
                        match blobs.get_bytes(&hash) {
                            Ok(png_bytes) => {
                                let seq = ocr_seq.fetch_add(1, Ordering::Relaxed);
                                let _ = ocr.submit_recognize(OcrRequest {
                                    request_id: seq,
                                    item_id,
                                    png_bytes: Arc::from(png_bytes),
                                    lang_hint: None,
                                });
                            }
                            Err(err) => {
                                let _ = ui_tx.try_send(UiSignal::OcrFinished(OcrResultEvent {
                                    request_id: 0,
                                    item_id,
                                    result: Err(cbx_model::OcrError::Inference(format!(
                                        "load image blob failed: {err}"
                                    ))),
                                }));
                            }
                        }
                    }
                    StorageTask::PreparePasteItem {
                        id,
                        kind,
                        target,
                        auto_paste,
                        move_to_top,
                    } => {
                        let Ok(Some(detail)) = repo.load_cold_detail(id) else {
                            continue;
                        };
                        let payload = match kind {
                            ClipKind::Image => {
                                let Some(ref hash) = detail.blob_ref else {
                                    continue;
                                };
                                let Ok(png_bytes) = blobs.get_bytes(hash) else {
                                    continue;
                                };
                                ClipboardPayload::Image {
                                    png_bytes,
                                    width: 0,
                                    height: 0,
                                }
                            }
                            ClipKind::Files => {
                                let raw = detail
                                    .payload_inline
                                    .as_deref()
                                    .unwrap_or(detail.full_text.as_ref());
                                let paths: Vec<String> = raw
                                    .lines()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(ToOwned::to_owned)
                                    .collect();
                                if paths.is_empty() {
                                    continue;
                                }
                                ClipboardPayload::Files { paths }
                            }
                            ClipKind::Text | ClipKind::RichText => {
                                let text = if !detail.full_text.is_empty() {
                                    detail.full_text.to_string()
                                } else if let Some(ref inline) = detail.payload_inline {
                                    inline.to_string()
                                } else {
                                    continue;
                                };
                                ClipboardPayload::Text { plain: text }
                            }
                        };

                        if platform.clipboard.write_payload(&payload, false).is_err() {
                            continue;
                        }
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.as_millis() as i64);
                        if repo
                            .record_paste_use_with_policy(id, now_ms, move_to_top)
                            .is_ok()
                            && move_to_top
                        {
                            sync_single_row(&repo, &engine, id);
                        }
                        if auto_paste && let Some(tok) = target {
                            let plat = platform.clone();
                            std::thread::spawn(move || {
                                if let Err(err) = plat.verify_and_paste(tok) {
                                    tracing::warn!(
                                        target_token = tok.0,
                                        error = %err,
                                        "auto-paste aborted cleanly after copying item to clipboard"
                                    );
                                }
                            });
                        }
                    }
                    StorageTask::SetFavorite { id, favorite } => {
                        if repo.set_favorite(id, favorite).is_ok() {
                            sync_single_row(&repo, &engine, id);
                        }
                    }
                    StorageTask::DeleteClip(id) => {
                        if let Ok((deleted, candidate_blobs)) = repo.delete_clip_returning_blobs(id)
                            && deleted
                        {
                            engine.send(EngineCommand::RemoveHotRow(id));
                            for hash in candidate_blobs {
                                if let Ok(false) = repo.is_blob_referenced(&hash) {
                                    let _ = blobs.remove_blob(&hash);
                                }
                            }
                        }
                    }
                    StorageTask::SaveOcrText { id, text } => {
                        if repo.save_ocr_text(id, &text).is_ok() {
                            sync_single_row(&repo, &engine, id);
                        }
                    }
                    StorageTask::ClearHistoryKeepFavoritesAndAccounts => {
                        if let Ok(report) = repo.clear_history_keep_favorites_and_accounts() {
                            engine.send(EngineCommand::ClearHistoryKeepFavoritesAndAccounts);
                            if let Ok(refs) = repo.referenced_blob_hashes()
                                && let Ok(all_hashes) = blobs.list_all_hashes()
                            {
                                for hash in all_hashes {
                                    if !refs.contains(&hash) {
                                        let _ = blobs.remove_blob(&hash);
                                    }
                                }
                            }
                            repo.checkpoint_wal_passive();
                            repo.shrink_memory();
                            let _ = ui_tx.try_send(UiSignal::QuickClearFinished(report));
                        }
                    }
                    StorageTask::SaveConfig(cfg) => {
                        if let Err(err) = save_config(&data_dir, &cfg) {
                            tracing::warn!(error = %err, "failed to persist config.toml");
                        }
                    }
                    StorageTask::TrimIdleMemory => {
                        repo.checkpoint_wal_passive();
                        repo.shrink_memory();
                    }
                    StorageTask::Shutdown => break,
                }
            }
        });
}

fn domain_prefixed_hash(domain: &str, bytes: &[u8]) -> String {
    let mut buf = Vec::with_capacity(domain.len() + 1 + bytes.len());
    buf.extend_from_slice(domain.as_bytes());
    buf.push(0);
    buf.extend_from_slice(bytes);
    sha256_hex(&buf)
}

fn bounded_search_text(text: &str) -> String {
    const MAX_SEARCH_BYTES: usize = 8 * 1024;
    if text.len() <= MAX_SEARCH_BYTES {
        return text.to_owned();
    }
    let mut end = MAX_SEARCH_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

fn ingest_event(
    repo: &mut HistoryRepository,
    blobs: &CasBlobStore,
    ev: CapturedClipboardEvent,
) -> Result<Option<ClipItemId>, String> {
    let now_ms = ev.captured_at_ms;
    match ev.payload {
        ClipboardPayload::Text { plain: text } => {
            if text.trim().is_empty() {
                return Ok(None);
            }
            let hash = domain_prefixed_hash("text", text.as_bytes());
            let parsed = classify_text(&text);
            let preview = truncate_preview_streaming(&text, 240);
            let search = bounded_search_text(&text);
            let input = NewClipInput {
                content_hash: hash,
                kind: ClipKind::Text,
                subtype: parsed.subtype,
                detected_lang: parsed.detected_lang,
                preview_text: preview,
                search_text: search,
                pinyin_index: String::new(),
                payload_inline: Some(text.clone()),
                blob_ref: None,
                thumb_ref: None,
                meta_json: "{}".to_owned(),
                source_app_name: ev.source_app_name,
                source_app_id: ev.source_app_id,
                byte_size: text.len() as u64,
                is_sensitive: parsed.is_sensitive,
                timestamp_ms: now_ms,
            };
            repo.upsert_clip(&input)
                .map(Some)
                .map_err(|e| e.to_string())
        }
        ClipboardPayload::RichText { plain, .. } => {
            if plain.trim().is_empty() {
                return Ok(None);
            }
            let hash = domain_prefixed_hash("richtext", plain.as_bytes());
            let parsed = classify_text(&plain);
            let preview = truncate_preview_streaming(&plain, 240);
            let search = bounded_search_text(&plain);
            let input = NewClipInput {
                content_hash: hash,
                kind: ClipKind::RichText,
                subtype: parsed.subtype,
                detected_lang: parsed.detected_lang,
                preview_text: preview,
                search_text: search,
                pinyin_index: String::new(),
                payload_inline: Some(plain.clone()),
                blob_ref: None,
                thumb_ref: None,
                meta_json: "{}".to_owned(),
                source_app_name: ev.source_app_name,
                source_app_id: ev.source_app_id,
                byte_size: plain.len() as u64,
                is_sensitive: parsed.is_sensitive,
                timestamp_ms: now_ms,
            };
            repo.upsert_clip(&input)
                .map(Some)
                .map_err(|e| e.to_string())
        }
        ClipboardPayload::Image {
            png_bytes,
            width,
            height,
        } => {
            let stored = blobs
                .put_image_single_decode(&png_bytes)
                .map_err(|e| e.to_string())?;
            let preview = format!("Image {width}×{height}");
            let input = NewClipInput {
                content_hash: domain_prefixed_hash("image", stored.blob_ref.as_bytes()),
                kind: ClipKind::Image,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: preview,
                search_text: format!("image {width}x{height}"),
                pinyin_index: String::new(),
                payload_inline: None,
                blob_ref: Some(stored.blob_ref),
                thumb_ref: stored.thumb_ref,
                meta_json: format!(r#"{{"width":{width},"height":{height}}}"#),
                source_app_name: ev.source_app_name,
                source_app_id: ev.source_app_id,
                byte_size: stored.stored_bytes,
                is_sensitive: false,
                timestamp_ms: now_ms,
            };
            repo.upsert_clip(&input)
                .map(Some)
                .map_err(|e| e.to_string())
        }
        ClipboardPayload::Files { paths } => {
            if paths.is_empty() {
                return Ok(None);
            }
            let joined = paths.join("\n");
            let hash = domain_prefixed_hash("files", joined.as_bytes());
            let first_name = paths
                .first()
                .and_then(|p| std::path::Path::new(p).file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| joined.clone());
            let preview = if paths.len() == 1 {
                first_name
            } else {
                format!("{first_name} (+{})", paths.len() - 1)
            };
            let input = NewClipInput {
                content_hash: hash,
                kind: ClipKind::Files,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: preview,
                search_text: bounded_search_text(&joined),
                pinyin_index: String::new(),
                payload_inline: Some(joined),
                blob_ref: None,
                thumb_ref: None,
                meta_json: "{}".to_owned(),
                source_app_name: ev.source_app_name,
                source_app_id: ev.source_app_id,
                byte_size: paths.len() as u64,
                is_sensitive: false,
                timestamp_ms: now_ms,
            };
            repo.upsert_clip(&input)
                .map(Some)
                .map_err(|e| e.to_string())
        }
    }
}
