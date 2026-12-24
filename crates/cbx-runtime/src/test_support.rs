//! Shared deterministic test helpers for headless runtime and GPUI UI tests.

use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::{CapturedClipboardEvent, ClipboardPayload};

use crate::runtime::AppRuntime;

static HEADLESS_DIR_SEQ: AtomicU64 = AtomicU64::new(1);
static HEADLESS_UI_SERIAL_LOCK: Mutex<()> = Mutex::new(());

/// Serializes headless GPUI tests that share process-wide `WindowInputArbiter`, global locale,
/// and OS clipboard state, resetting transient input guards before each test begins.
pub fn acquire_headless_ui_test_lock() -> MutexGuard<'static, ()> {
    let guard = HEADLESS_UI_SERIAL_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    cbx_ui_primitives::reset_window_input_arbiter();
    cbx_config::i18n::set_locale("zh-CN");
    guard
}

/// Temporary isolated data directory removed automatically on drop.
pub struct IsolatedTestDir(PathBuf);

impl IsolatedTestDir {
    /// Creates a unique temporary directory tagged with `prefix`.
    pub fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = HEADLESS_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "cbx_headless_ui_{prefix}_{}_{nanos}_{seq}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&path);
        Self(path)
    }

    /// Returns the isolated directory path.
    pub fn path(&self) -> PathBuf {
        self.0.clone()
    }
}

impl Drop for IsolatedTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Boots an isolated encrypted headless runtime inside `dir`.
pub fn build_test_runtime(dir: &IsolatedTestDir) -> Option<Rc<AppRuntime>> {
    let res = AppRuntime::new_for_headless_ui_test(dir.path());
    assert!(
        res.is_ok(),
        "failed to bootstrap isolated headless UI test runtime: {:?}",
        res.err()
    );
    res.ok()
}

/// Ingests a deterministic text clip into `rt` for test fixtures.
pub fn ingest_text(rt: &AppRuntime, text: &str, app_name: &str, ts_ms: i64) {
    let event = CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some(app_name.to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    };
    let res = rt.engine.ingest_event(event);
    assert!(
        res.is_ok(),
        "ingest_event should succeed for test fixture: {res:?}"
    );
}
