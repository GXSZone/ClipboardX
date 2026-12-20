//! Asynchronous one-click RapidOCR plugin download, verification, and activation worker.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use arc_swap::ArcSwap;
use cbx_engine::CoreEngineActor;
use cbx_model::AppConfig;
use cbx_ocr::{InstalledOcrPlugin, OcrPluginManager, OcrRuntimeRegistry};

use super::host_client::HostClient;
use crate::host::background_workers::LazyOcrWorker;

use super::config_persister::ConfigPersister;
use super::{OcrDownloadStatus, UiEvent, UiWakeupSlot, trigger_ui_wakeup};

pub(super) struct RapidOcrDownloadDeps {
    pub(super) manager: OcrPluginManager,
    pub(super) ocr_registry: Arc<OcrRuntimeRegistry>,
    pub(super) ocr_worker: LazyOcrWorker,
    pub(super) status_arc: Arc<Mutex<OcrDownloadStatus>>,
    pub(super) config_arc: Arc<ArcSwap<AppConfig>>,
    pub(super) config_write_lock: Arc<Mutex<()>>,
    pub(super) engine: CoreEngineActor,
    pub(super) config_persister: ConfigPersister,
    pub(super) host: Arc<dyn HostClient>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

pub(super) fn spawn_rapidocr_download(deps: RapidOcrDownloadDeps) {
    let RapidOcrDownloadDeps {
        manager,
        ocr_registry,
        ocr_worker,
        status_arc,
        config_arc,
        config_write_lock,
        engine,
        config_persister,
        host,
        ui_tx,
        ui_wakeup,
    } = deps;
    thread::Builder::new()
        .name("clipboardx-rapidocr-download".to_owned())
        .spawn(move || {
            ocr_registry.invalidate();
            ocr_worker.release_warm_worker();
            let result =
                download_rapidocr_manifest_and_install(&manager, &status_arc, &ui_tx, &ui_wakeup);
            match result {
                Ok(installed) => {
                    let plugin_id = installed.manifest.id;
                    let updated = {
                        let _guard = config_write_lock.lock();
                        let mut next = (**config_arc.load()).clone();
                        next.local.active_ocr_plugin = Some(plugin_id.clone());
                        config_arc.store(Arc::new(next.clone()));
                        next
                    };
                    let _ = engine.update_config(updated);
                    ocr_registry.refresh(Some(&plugin_id));
                    config_persister.schedule_save(None);
                    if let Err(err) = host.sync_config_reloaded(&config_persister, None) {
                        tracing::warn!(error = %err, "failed to sync OCR plugin config to daemon");
                    }
                    if let Ok(mut s) = status_arc.lock() {
                        *s = OcrDownloadStatus::Idle;
                    }
                    let _ = ui_tx.send(UiEvent::ConfigUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                Err(err) => {
                    let current_plugin = config_arc.load().local.active_ocr_plugin.clone();
                    ocr_registry.refresh(current_plugin.as_deref());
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
