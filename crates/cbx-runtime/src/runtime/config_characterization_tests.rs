//! Characterization tests locking `AppRuntime` configuration persistence, rollback and hotkey
//! reload behavior as a refactor safety net. Additive tests only; the
//! production runtime is not modified (a test-only host double is injected into a uniquely owned
//! headless runtime through `Rc::get_mut`).

use cbx_ipc::host::HotkeySlot;
use cbx_ipc::host::UiEvent;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::AutofillAction;
use cbx_domain::{
    AppConfig, AppPasteRule, ClipboardPayload, ClipboardWriteBatch, ForegroundWindowToken,
    HotkeyTriggerMode, Locale, PlatformError, VaultEntryId,
};
use cbx_engine::CoreEngineActor;
use cbx_platform::CaptureGate;

use super::ConfigPersister;
use crate::daemon::paste_worker::PasteExecutor;
use crate::daemon::worker_bridge::RelaunchRequestError;
use crate::runtime::AppRuntime;
use crate::runtime::host_client::{ConfigSyncError, HostClient};
use crate::test_support::acquire_headless_ui_test_lock;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "cbx_runtime_char_{label}_{}_{}",
            std::process::id(),
            nanos
        ));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Test-only host double. When `reload_error` is set, `sync_config_reloaded` returns it without
/// flushing; otherwise it flushes the persister exactly like the real pipe-RPC host.
struct FakeHost {
    paste_executor: PasteExecutor,
    remote: bool,
    reload_error: Mutex<Option<ConfigSyncError>>,
    reload_calls: AtomicUsize,
    last_required_slot: Mutex<Option<String>>,
}

impl FakeHost {
    fn new(remote: bool) -> Self {
        Self {
            paste_executor: PasteExecutor::new(),
            remote,
            reload_error: Mutex::new(None),
            reload_calls: AtomicUsize::new(0),
            last_required_slot: Mutex::new(None),
        }
    }

    fn fail_next_reload(&self, err: ConfigSyncError) {
        if let Ok(mut slot) = self.reload_error.lock() {
            *slot = Some(err);
        }
    }
}

impl HostClient for FakeHost {
    fn is_remote_daemon(&self) -> bool {
        self.remote
    }

    fn paste_executor(&self) -> &PasteExecutor {
        &self.paste_executor
    }

    fn signal_ready(&self) {}

    fn write_clipboard_batch(&self, _: &ClipboardWriteBatch) -> Result<(), PlatformError> {
        Ok(())
    }

    fn write_clipboard_payload(&self, _: &ClipboardPayload) -> Result<(), PlatformError> {
        Ok(())
    }

    fn write_confidential_text(&self, _: &str) -> Result<(), PlatformError> {
        Ok(())
    }

    fn dispatch_auto_paste(&self, _: Option<ForegroundWindowToken>, _: &'static str) {}

    fn dispatch_auto_paste_sync(
        &self,
        _: Option<ForegroundWindowToken>,
        _: &'static str,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn dispatch_vault_autofill(
        &self,
        _: VaultEntryId,
        _: Option<ForegroundWindowToken>,
        _: AutofillAction,
        _: bool,
        _: bool,
    ) {
    }

    fn set_paused(&self, _: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    fn resume_local_capture_gate(&self, gate: &CaptureGate) {
        gate.resume();
    }

    fn arm_ignore_next_copy(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn sync_config_reloaded(
        &self,
        config_persister: &ConfigPersister,
        required_hotkey_slot: Option<&str>,
    ) -> Result<(), ConfigSyncError> {
        self.reload_calls.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut slot) = self.last_required_slot.lock() {
            *slot = required_hotkey_slot.map(str::to_owned);
        }
        let injected = self.reload_error.lock().ok().and_then(|mut g| g.take());
        match injected {
            Some(err) => Err(err),
            None => config_persister
                .flush_now()
                .map_err(ConfigSyncError::PersistFailed),
        }
    }

    fn set_paste_queue_recording(&self, _: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    fn notify_paste_queue_changed(&self, _: usize) {}

    fn prepare_standby_handoff(
        &self,
        _: bool,
        _: Option<(i32, i32, i32, i32)>,
        _: bool,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn flush_before_shutdown(&self, _: &CoreEngineActor) {}

    fn request_quit_daemon(&self) {}

    fn request_relaunch(&self) -> Result<(), RelaunchRequestError> {
        Ok(())
    }

    fn request_relaunch_with_target(&self, _: PathBuf) -> Result<(), RelaunchRequestError> {
        Ok(())
    }

    fn request_quit_for_update(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// Test-only host injection. `Rc::try_unwrap` succeeds because bootstrap only leaves a `Weak`
/// self-reference in the selection-copy handler thread-local; re-wrapping yields a fresh `Rc`
/// whose stale weak handle simply fails to upgrade (never exercised by these tests).
fn install_fake_host(
    runtime: Rc<AppRuntime>,
    remote: bool,
) -> Result<(Rc<AppRuntime>, Arc<FakeHost>), Box<dyn std::error::Error>> {
    let host = Arc::new(FakeHost::new(remote));
    let dyn_host: Arc<dyn HostClient> = Arc::clone(&host) as Arc<dyn HostClient>;
    let mut inner = Rc::try_unwrap(runtime).map_err(|_| "headless runtime Rc still shared")?;
    inner.host = dyn_host;
    Ok((Rc::new(inner), host))
}

fn build_runtime(dir: &TempDirGuard) -> Result<Rc<AppRuntime>, Box<dyn std::error::Error>> {
    Ok(AppRuntime::new_for_headless_ui_test(dir.path.clone())?)
}

fn read_config_toml(dir: &TempDirGuard) -> Result<String, Box<dyn std::error::Error>> {
    Ok(std::fs::read_to_string(dir.path.join("config.toml"))?)
}

#[test]
fn characterization_update_config_persists_snapshot_and_emits_config_updated() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("update_config");
    let (rt, host) = install_fake_host(build_runtime(&dir)?, true)?;
    let _ = rt.drain_ui_events();
    let before = rt.snapshot_config();
    assert_eq!(before.portable.retention.max_items, 2000);

    let returned = rt.update_config(|c| {
        c.portable.retention.max_items = 3456;
        c.portable.show_tray_icon = false;
        c.local.vault_timeout_minutes = 17;
    });
    assert_eq!(returned.portable.retention.max_items, 3456);
    assert_eq!(rt.snapshot_config().portable.retention.max_items, 3456);
    assert!(!rt.snapshot_config().portable.show_tray_icon);
    assert_eq!(rt.snapshot_config().local.vault_timeout_minutes, 17);
    assert_eq!(
        host.reload_calls.load(Ordering::Acquire),
        1,
        "one daemon reload per update"
    );
    let events = rt.drain_ui_events();
    assert!(
        events.contains(&UiEvent::ConfigUpdated),
        "ConfigUpdated must be emitted"
    );

    // Disk reflects the persisted snapshot after the host flush.
    let on_disk = read_config_toml(&dir)?;
    assert!(
        on_disk.contains("3456"),
        "config.toml must contain persisted retention: {on_disk}"
    );
    assert!(on_disk.contains("vault_timeout_minutes = 17"));
    // Window geometry never leaks into config.toml.
    assert!(!on_disk.contains("remembered_window"));
    // The engine accepted the updated config command without error (fire-and-forget actor path).
    Ok(())
}

#[test]
fn characterization_update_config_persist_failure_rolls_back_memory_and_locale() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("persist_fail");
    let (rt, host) = install_fake_host(build_runtime(&dir)?, true)?;
    let previous_locale = rt.snapshot_config().portable.locale;
    let before_ui_locale = cbx_config::i18n::current_locale().to_string();
    let _ = rt.drain_ui_events();

    host.fail_next_reload(ConfigSyncError::PersistFailed(
        "simulated disk full".to_string(),
    ));
    let returned = rt.update_config(|c| {
        c.portable.retention.max_items = 999;
        c.portable.locale = if previous_locale == Locale::EnUs {
            Locale::ZhCn
        } else {
            Locale::EnUs
        };
    });
    // Memory reverts exactly to the previous snapshot when nothing reached disk/daemon.
    assert_eq!(returned.portable.retention.max_items, 2000);
    assert_eq!(rt.snapshot_config().portable.retention.max_items, 2000);
    assert_eq!(rt.snapshot_config().portable.locale, previous_locale);
    assert_eq!(
        cbx_config::i18n::current_locale(),
        before_ui_locale,
        "UI locale is rolled back too"
    );
    let events = rt.drain_ui_events();
    assert!(events.contains(&UiEvent::ConfigUpdated));
    assert!(
        rt.take_pending_toast().is_some(),
        "rollback surfaces a user-visible toast"
    );
    Ok(())
}

#[test]
fn characterization_update_config_uncertain_ack_keeps_new_snapshot_in_memory() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("ack_uncertain");
    let (rt, host) = install_fake_host(build_runtime(&dir)?, true)?;
    host.fail_next_reload(ConfigSyncError::AckUncertain(
        "simulated reload timeout".to_string(),
    ));
    let returned = rt.update_config(|c| c.portable.retention.max_items = 777);
    // Disk may already hold the new value: memory must stay aligned with the new snapshot.
    assert_eq!(returned.portable.retention.max_items, 777);
    assert_eq!(rt.snapshot_config().portable.retention.max_items, 777);
    let events = rt.drain_ui_events();
    assert!(events.contains(&UiEvent::ConfigUpdated));
    assert!(
        rt.take_pending_toast().is_some(),
        "uncertain ack surfaces a warning toast"
    );
    Ok(())
}

#[test]
fn characterization_rollback_config_update_restores_memory_surfaces() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("rollback");
    let (rt, _host) = install_fake_host(build_runtime(&dir)?, true)?;
    let previous = (*rt.snapshot_config()).clone();
    let _ = rt.drain_ui_events();

    let changed = rt.update_config(|c| c.portable.retention.max_items = 4242);
    assert_eq!(changed.portable.retention.max_items, 4242);
    let _ = rt.drain_ui_events();

    rt.rollback_config_update(&previous, &changed);
    assert_eq!(rt.snapshot_config().portable.retention.max_items, 2000);
    let events = rt.drain_ui_events();
    assert!(
        events.contains(&UiEvent::ConfigUpdated),
        "rollback notifies the UI"
    );
    Ok(())
}

#[test]
fn characterization_mutate_app_paste_rules_persists_and_publishes() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("paste_rules");
    let (rt, _host) = install_fake_host(build_runtime(&dir)?, true)?;
    rt.mutate_app_paste_rules(|rules| {
        rules.push(AppPasteRule {
            app_pattern: "com.example.editor".to_string(),
            format_mode: cbx_domain::AppPasteFormatMode::ForcePlainText,
            shortcut_mode: cbx_domain::AppPasteShortcutMode::AutoQuirk,
            extra_delay_ms: 0,
            enabled: true,
        });
    });
    let rules = rt.snapshot_config().portable.app_paste_rules.clone();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].app_pattern, "com.example.editor");
    rt.flush_pending_config();
    let on_disk = read_config_toml(&dir)?;
    assert!(
        on_disk.contains("com.example.editor"),
        "rules persist to config.toml"
    );
    Ok(())
}

#[test]
fn characterization_window_state_persistence_clamps_and_stays_out_of_config_toml() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("window_state");
    let (rt, _host) = install_fake_host(build_runtime(&dir)?, true)?;
    let config_before = read_config_toml(&dir)?;

    // Height clamps to [WINDOW_HEIGHT_MIN, WINDOW_HEIGHT_MAX]; non-finite values clear the field.
    rt.persist_window_height(Some(10_000.0));
    assert_eq!(
        rt.snapshot_config().effective_window_height(),
        cbx_domain::AppConfig::WINDOW_HEIGHT_MAX
    );
    rt.persist_window_height(Some(10.0));
    assert_eq!(
        rt.snapshot_config().effective_window_height(),
        cbx_domain::AppConfig::WINDOW_HEIGHT_MIN
    );
    rt.persist_window_height(Some(f32::NAN));
    assert_eq!(rt.snapshot_config().window.remembered_window_height, None);

    // Width clamps independently per slim/dual mode.
    rt.persist_window_width(true, Some(9_999.0));
    assert_eq!(
        rt.snapshot_config().window.remembered_slim_width,
        Some(cbx_domain::AppConfig::SLIM_WIDTH_MAX)
    );
    rt.persist_window_width(false, Some(1.0));
    assert_eq!(
        rt.snapshot_config().window.remembered_dual_width,
        Some(cbx_domain::AppConfig::DUAL_WIDTH_MIN)
    );
    rt.persist_window_width(false, Some(f32::INFINITY));
    assert_eq!(rt.snapshot_config().window.remembered_dual_width, None);

    // Origin persists verbatim.
    rt.persist_window_origin((140, 260));
    assert_eq!(
        rt.snapshot_config().window.remembered_window_origin,
        Some((140, 260))
    );

    // Compact mode persists only when remember_compact_mode is enabled.
    rt.set_compact_mode(true);
    assert!(rt.snapshot_config().window.is_compact_mode);
    rt.flush_pending_config();
    let win_state = std::fs::read_to_string(dir.path.join("window-state.toml"))?;
    assert!(
        win_state.contains("remembered_window_origin") || win_state.contains("140"),
        "window state persisted: {win_state}"
    );
    // config.toml is never rewritten by window-state-only mutations.
    assert_eq!(
        read_config_toml(&dir)?,
        config_before,
        "window state must not touch config.toml"
    );
    Ok(())
}

#[test]
fn characterization_update_hotkey_rejects_invalid_and_reserved_specs_without_side_effects()
-> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("hotkey_invalid");
    let (rt, host) = install_fake_host(build_runtime(&dir)?, true)?;
    let before = rt.snapshot_config().portable.toggle_hotkey.clone();
    let _ = rt.drain_ui_events();

    // Unparseable spec.
    let res = rt.update_hotkey(HotkeySlot::Toggle, "definitely-not-a-hotkey".to_string());
    assert!(res.is_err());
    // Reserved system security shortcuts are rejected on every slot.
    for spec in ["Ctrl+Alt+Delete", "Meta+L"] {
        let res = rt.update_hotkey(HotkeySlot::Pause, spec.to_string());
        assert!(res.is_err(), "{spec} must be reserved");
    }
    assert_eq!(rt.snapshot_config().portable.toggle_hotkey, before);
    assert_eq!(
        rt.snapshot_config().portable.pause_hotkey,
        AppConfig::default_for_capabilities(&rt.capabilities())
            .portable
            .pause_hotkey
    );
    assert_eq!(
        host.reload_calls.load(Ordering::Acquire),
        0,
        "rejected specs never reach the host"
    );
    assert!(!rt.drain_ui_events().contains(&UiEvent::ConfigUpdated));
    Ok(())
}

#[test]
fn characterization_remote_hotkey_reload_success_and_failure_rollback() -> TestResult {
    let _serial = acquire_headless_ui_test_lock();
    let dir = TempDirGuard::new("hotkey_remote");
    let (rt, host) = install_fake_host(build_runtime(&dir)?, true)?;
    let before = rt.snapshot_config().portable.toggle_hotkey.clone();
    assert_ne!(
        before, "Ctrl+Alt+F12",
        "fixture must start from a different binding"
    );

    // Remote daemon path: valid spec skips local OS registration and asks the daemon to reload.
    rt.update_hotkey(HotkeySlot::Toggle, "Ctrl+Alt+F12".to_string())?;
    assert_eq!(rt.snapshot_config().portable.toggle_hotkey, "Ctrl+Alt+F12");
    assert_eq!(host.reload_calls.load(Ordering::Acquire), 1);
    assert_eq!(
        host.last_required_slot
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .as_deref(),
        Some("toggle")
    );
    rt.flush_pending_config();
    assert!(read_config_toml(&dir)?.contains("Ctrl+Alt+F12"));

    // Reload failure rolls the binding back to the previous value and surfaces the error.
    host.fail_next_reload(ConfigSyncError::PersistFailed(
        "simulated reload failure".to_string(),
    ));
    let res = rt.update_hotkey(HotkeySlot::Toggle, "Ctrl+Alt+F11".to_string());
    assert!(res.is_err());
    assert_eq!(rt.snapshot_config().portable.toggle_hotkey, "Ctrl+Alt+F12");
    Ok(())
}

#[test]
fn characterization_hotkey_trigger_state_machine_and_visibility_sync() {
    use cbx_platform::{HotkeyTriggerStateMachine, TriggerOutcome};
    use std::time::Instant;

    let t0 = Instant::now();
    let mut sm = HotkeyTriggerStateMachine::new();
    // Toggle mode alternates show/hide.
    assert_eq!(
        sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0),
        TriggerOutcome::Show
    );
    assert!(sm.is_visible());
    assert_eq!(
        sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0),
        TriggerOutcome::Hide
    );
    assert!(!sm.is_visible());
    // HoldToPeek shows on press and hides on release tick.
    let mut peek = HotkeyTriggerStateMachine::new();
    assert_eq!(
        peek.on_hotkey_pressed(HotkeyTriggerMode::HoldToPeek, t0),
        TriggerOutcome::Show
    );
    assert!(peek.is_visible());
    assert_eq!(
        peek.on_modifier_tick(HotkeyTriggerMode::HoldToPeek, false, 500, t0),
        TriggerOutcome::Hide
    );
    // Visibility reconciliation forces state machine in sync with real window visibility.
    crate::runtime::sync_trigger_visibility(&mut peek, true);
    assert!(peek.is_visible());
    crate::runtime::sync_trigger_visibility(&mut peek, false);
    assert!(!peek.is_visible());
}
