use super::*;
use cbx_domain::HotkeyTriggerMode;

#[test]
fn hotkey_trigger_syncs_after_external_focus_blur_hide() {
    let mut sm = HotkeyTriggerStateMachine::new();
    let t0 = Instant::now();
    assert_eq!(
        sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0),
        TriggerOutcome::Show
    );
    assert!(sm.is_visible());
    sync_trigger_visibility(&mut sm, false);
    assert!(!sm.is_visible());
    assert_eq!(
        sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0),
        TriggerOutcome::Show
    );
}

#[test]
fn paste_plain_mode_resolves_default_toggle_xor_shift_override() {
    assert!(!AppRuntime::resolve_paste_plain_mode(false, false));
    assert!(AppRuntime::resolve_paste_plain_mode(false, true));
    assert!(AppRuntime::resolve_paste_plain_mode(true, false));
    assert!(!AppRuntime::resolve_paste_plain_mode(true, true));
}

#[test]
fn modal_dialog_guard_tracks_nested_native_pickers_with_raii_cleanup() {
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
fn isolated_headless_runtime_bootstraps_and_publishes_empty_snapshot() {
    let dir = std::env::temp_dir().join(format!(
        "cbx_app_runtime_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let rt = AppRuntime::new_for_headless_ui_test(dir.clone());
    assert!(rt.is_ok());
    if let Ok(rt) = rt {
        let snap = rt.render_snapshot();
        assert_eq!(snap.total_clip_count, 0);
        assert!(snap.clips.is_empty());
        assert!(snap.vault_rows.is_empty());
        rt.engine.shutdown();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn counterexample_and_property_foreground_metadata_refresh_invariants() {
    let browser = Some(ForegroundWindowToken(101));
    let editor = Some(ForegroundWindowToken(202));
    assert!(should_refresh_foreground_app_metadata(None, browser, false));
    assert!(!should_refresh_foreground_app_metadata(
        browser, browser, true
    ));
    assert!(should_refresh_foreground_app_metadata(
        browser, editor, true
    ));

    let tokens = [
        None,
        Some(ForegroundWindowToken(1)),
        Some(ForegroundWindowToken(2)),
        Some(ForegroundWindowToken(isize::MAX)),
    ];
    for prev in tokens {
        for next in tokens {
            for has_cached_app in [false, true] {
                let expected = match next {
                    Some(n) => prev != Some(n) || !has_cached_app,
                    None => !has_cached_app,
                };
                assert_eq!(
                    should_refresh_foreground_app_metadata(prev, next, has_cached_app),
                    expected
                );
            }
        }
    }
}
