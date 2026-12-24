use super::*;

#[test]
fn sid_formatter_and_mutex_name_builder_produce_distinct_session_local_names() {
    let sid_bytes: [u8; 16] = [
        1, 2, 0, 0, 0, 0, 0, 5, // S-1-5
        32, 0, 0, 0, // -32
        32, 2, 0, 0, // -544
    ];
    assert_eq!(
        format_binary_sid(&sid_bytes),
        Some("S-1-5-32-544".to_owned())
    );
    assert_eq!(format_binary_sid(&[1, 2, 0, 0]), None);

    let name_a = build_single_instance_mutex_name("S-1-5-21-100-200-1001");
    let name_b = build_single_instance_mutex_name("S-1-5-21-100-200-1002");
    assert!(name_a.starts_with("Local\\ClipboardX_SingleInstance_"));
    assert_ne!(name_a, name_b);

    let non_ascii_a = build_single_instance_mutex_name("用户甲");
    let non_ascii_b = build_single_instance_mutex_name("用户乙");
    assert_ne!(non_ascii_a, non_ascii_b);
}

#[test]
fn counterexample_single_instance_mutex_isolates_custom_data_dirs_case_insensitively() {
    let sid = "S-1-5-21-100-200-1001";
    let default_name = build_single_instance_mutex_name_with_dir(sid, None);
    let empty_name = build_single_instance_mutex_name_with_dir(sid, Some("   "));
    assert_eq!(default_name, empty_name);

    let portable_a =
        build_single_instance_mutex_name_with_dir(sid, Some(r"D:\Portable\ClipboardX"));
    let portable_a_alt =
        build_single_instance_mutex_name_with_dir(sid, Some("d:/portable/clipboardx"));
    let portable_b =
        build_single_instance_mutex_name_with_dir(sid, Some(r"E:\Portable\ClipboardX"));

    assert_ne!(default_name, portable_a);
    assert_eq!(portable_a, portable_a_alt);
    assert_ne!(portable_a, portable_b);
}

#[cfg(target_os = "windows")]
#[test]
fn embedded_brand_tray_icon_and_click_router_behave_accurately() {
    use cbx_domain::TrayAction;
    use cbx_platform_shared::BRAND_TRAY_ICON_PNG;
    use tray_icon::{MouseButton, MouseButtonState};

    let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG);
    assert!(decoded.is_ok());
    if let Ok(img) = decoded {
        let rgba = img.to_rgba8();
        assert_eq!(rgba.dimensions(), (64, 64));
        // Corners must stay fully transparent (no opaque white square frame).
        for (cx, cy) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(
                rgba.get_pixel(cx, cy).0[3],
                0,
                "tray icon corner ({cx}, {cy}) must be transparent"
            );
        }
        // Brand mark must span at least 80% of the canvas width so 16-32px taskbar icons stay crisp.
        let mut min_x = 64u32;
        let mut max_x = 0u32;
        for (x, _y, p) in rgba.enumerate_pixels() {
            if p.0[3] > 24 {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
            }
        }
        let span_w = max_x.saturating_sub(min_x).saturating_add(1);
        assert!(
            span_w >= 52,
            "tray icon foreground width ({span_w}px) is too small for 64x64 canvas"
        );
    }

    assert_eq!(
        win_impl::map_tray_click_event(MouseButton::Left, MouseButtonState::Down, 10.0, 20.0),
        None
    );
    assert_eq!(
        win_impl::map_tray_click_event(MouseButton::Left, MouseButtonState::Up, 10.0, 20.0),
        Some(TrayAction::ShowOrHide)
    );
    assert_eq!(
        win_impl::map_tray_click_event(MouseButton::Right, MouseButtonState::Up, 120.6, 879.4),
        Some(TrayAction::OpenMenu { x: 121, y: 879 })
    );
}

#[cfg(target_os = "windows")]
#[test]
fn named_mutex_enforces_exclusivity_and_releases_cleanly_on_drop() {
    use std::time::{SystemTime, UNIX_EPOCH};

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let test_name = format!("Local\\ClipboardX_TestMutex_{}_{nanos}", std::process::id());

    let first = win_impl::try_acquire_named_mutex(&test_name);
    assert!(matches!(first, win_impl::NamedMutexOutcome::Acquired(_)));
    assert!(matches!(
        win_impl::try_acquire_named_mutex(&test_name),
        win_impl::NamedMutexOutcome::AlreadyRunning
    ));
    drop(first);
    let reacquired = win_impl::try_acquire_named_mutex(&test_name);
    assert!(matches!(
        reacquired,
        win_impl::NamedMutexOutcome::Acquired(_)
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn lifecycle_host_handles_endsession_lock_free_and_probes_startup_approval() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageW, WM_ENDSESSION, WM_QUERYENDSESSION,
    };

    let backend = WinDesktopBackend::new();
    assert!(backend.is_launch_at_startup_approved().is_some());

    static TEST_SLOT: ShutdownFlushSlot = ShutdownFlushSlot::new();
    let reentrant_hits = Arc::new(AtomicUsize::new(0));
    let hits_clone = Arc::clone(&reentrant_hits);
    let guard = TEST_SLOT.register(Arc::new(move || {
        hits_clone.fetch_add(1, Ordering::AcqRel);
        // Re-entrant registration inside callback verifies the slot lock is already released.
        let _nested = TEST_SLOT.register(Arc::new(|| {}));
    }));
    TEST_SLOT.invoke_lock_free();
    assert_eq!(reentrant_hits.load(Ordering::Acquire), 1);
    drop(guard);

    if let Ok(host) = win_impl::WinLifecycleHost::spawn() {
        let wm_hits = Arc::new(AtomicUsize::new(0));
        let wm_hits_clone = Arc::clone(&wm_hits);
        let hook_guard = backend.register_shutdown_flush(Arc::new(move || {
            wm_hits_clone.fetch_add(1, Ordering::AcqRel);
        }));

        // SAFETY: Sends `WM_QUERYENDSESSION` and `WM_ENDSESSION` synchronously to our own
        // hidden top-level lifecycle window and verifies clean teardown on `host` drop.
        unsafe {
            let query = SendMessageW(
                host.hwnd(),
                WM_QUERYENDSESSION,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            );
            assert_eq!(query.0, 1);

            let _ = SendMessageW(host.hwnd(), WM_ENDSESSION, Some(WPARAM(0)), Some(LPARAM(0)));
            assert_eq!(wm_hits.load(Ordering::Acquire), 0);

            let _ = SendMessageW(host.hwnd(), WM_ENDSESSION, Some(WPARAM(1)), Some(LPARAM(0)));
            assert_eq!(wm_hits.load(Ordering::Acquire), 1);

            drop(hook_guard);
            let _ = SendMessageW(host.hwnd(), WM_ENDSESSION, Some(WPARAM(1)), Some(LPARAM(0)));
            assert_eq!(wm_hits.load(Ordering::Acquire), 1);
        }
    }
}

#[cfg(target_os = "windows")]
#[test]
fn isolated_registry_subkey_roundtrips_explorer_disabled_hotkeys_non_destructively()
-> Result<(), PlatformError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegDeleteKeyW, RegSetValueExW,
    };
    use windows::core::PCWSTR;

    use crate::ffi::win32_hwnd::encode_utf16_nul;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct TempRegistrySubkeyGuard {
        subkey: String,
    }

    impl Drop for TempRegistrySubkeyGuard {
        fn drop(&mut self) {
            let wide = encode_utf16_nul(&self.subkey);
            // SAFETY: Deletes only the isolated temporary unit-test subkey created under
            // `HKCU\Software\ClipboardX\UnitTestExplorerAdvanced_*`, never touching Explorer.
            unsafe {
                let _ = RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(wide.as_ptr()));
            }
        }
    }

    fn seed_reg_sz_value(subkey: &str, value_name: &str, content: &str) {
        let subkey_wide = encode_utf16_nul(subkey);
        let value_wide = encode_utf16_nul(value_name);
        let mut raw_key = HKEY::default();
        // SAFETY: Creates or opens the isolated unit-test subkey and writes a UTF-16 `REG_SZ`
        // seed string before closing the handle via `RegCloseKey`.
        unsafe {
            let status = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_wide.as_ptr()),
                Some(0),
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut raw_key,
                None,
            );
            assert_eq!(status, ERROR_SUCCESS);
            let units = encode_utf16_nul(content);
            let mut bytes = Vec::with_capacity(units.len() * 2);
            for u in units {
                bytes.extend_from_slice(&u.to_ne_bytes());
            }
            let set_status = RegSetValueExW(
                raw_key,
                PCWSTR(value_wide.as_ptr()),
                Some(0),
                REG_SZ,
                Some(&bytes),
            );
            let _ = RegCloseKey(raw_key);
            assert_eq!(set_status, ERROR_SUCCESS);
        }
    }

    let backend = WinDesktopBackend::new();
    assert!(backend.supports_native_win_v_takeover());

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let subkey = format!(
        r"Software\ClipboardX\UnitTestExplorerAdvanced_{}_{nanos}_{seq}",
        std::process::id()
    );
    let _cleanup = TempRegistrySubkeyGuard {
        subkey: subkey.clone(),
    };

    // 1. Empty temporary subkey -> enabling writes `"V"`.
    assert_eq!(win_impl::read_disabled_hotkeys_at(&subkey)?, None);
    win_impl::write_win_v_disabled_at(&subkey, true)?;
    let step1 = win_impl::read_disabled_hotkeys_at(&subkey)?;
    assert_eq!(step1.as_deref(), Some("V"));
    assert!(is_explorer_win_v_disabled_in_value(step1.as_deref()));

    // 2. Pre-seeded `"SC"` -> enabling appends `'V'` into `"SCV"` without losing `'S'` or `'C'`.
    seed_reg_sz_value(&subkey, win_impl::DISABLED_HOTKEYS_VALUE_NAME, "SC");
    win_impl::write_win_v_disabled_at(&subkey, true)?;
    let step2 = win_impl::read_disabled_hotkeys_at(&subkey)?;
    assert_eq!(step2.as_deref(), Some("SCV"));
    assert!(is_explorer_win_v_disabled_in_value(step2.as_deref()));

    // 3. Disabling from `"SCV"` -> removes only `'V'`, leaving `"SC"` intact.
    win_impl::write_win_v_disabled_at(&subkey, false)?;
    let step3 = win_impl::read_disabled_hotkeys_at(&subkey)?;
    assert_eq!(step3.as_deref(), Some("SC"));
    assert!(!is_explorer_win_v_disabled_in_value(step3.as_deref()));

    // 4. Disabling when `"V"` is the sole letter -> deletes `DisabledHotkeys` value cleanly.
    seed_reg_sz_value(&subkey, win_impl::DISABLED_HOTKEYS_VALUE_NAME, "V");
    win_impl::write_win_v_disabled_at(&subkey, false)?;
    let step4 = win_impl::read_disabled_hotkeys_at(&subkey)?;
    assert_eq!(step4, None);
    assert!(!is_explorer_win_v_disabled_in_value(step4.as_deref()));

    // Idempotent disable when value is already deleted.
    win_impl::write_win_v_disabled_at(&subkey, false)?;
    assert_eq!(win_impl::read_disabled_hotkeys_at(&subkey)?, None);
    Ok(())
}
