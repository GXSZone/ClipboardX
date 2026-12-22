use proptest::prelude::*;

use super::*;

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "cbx_gnome_ext_{label}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

#[test]
fn embedded_extension_metadata_and_script_match_gnome_45_to_50_v2_contract() {
    assert_eq!(GNOME_BRIDGE_EXTENSION_VERSION, 2);
    assert_eq!(GNOME_BRIDGE_PROTOCOL_VERSION, 2);
    assert!(GNOME_BRIDGE_METADATA_JSON.contains(GNOME_BRIDGE_EXTENSION_UUID));
    assert!(GNOME_BRIDGE_METADATA_JSON.contains("\"version\": 2"));
    for ver in ["\"45\"", "\"46\"", "\"47\"", "\"48\"", "\"49\"", "\"50\""] {
        assert!(
            GNOME_BRIDGE_METADATA_JSON.contains(ver),
            "metadata.json missing shell-version {ver}"
        );
    }
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains(GNOME_BRIDGE_DBUS_NAME));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains(GNOME_BRIDGE_DBUS_PATH));
    assert!(
        GNOME_BRIDGE_EXTENSION_JS.contains("resource:///org/gnome/shell/extensions/extension.js")
    );
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("PROTOCOL_VERSION = 2"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("WriteSelectionAsync"));
    assert!(!GNOME_BRIDGE_EXTENSION_JS.contains("WriteMime"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("load_contents_async"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("constantTimeHexEquals"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("ReadMimeAsync"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("transfer_async"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("transferCap"));
    assert!(!GNOME_BRIDGE_EXTENSION_JS.contains("mimeType,\n                    -1,"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("trimUtf8Subarray"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("Meta.SelectionSourceMemory.new"));
    assert!(GNOME_BRIDGE_EXTENSION_JS.contains("unown_name"));
}

#[test]
fn counterexample_gnome_bridge_token_enforces_0600_permissions_and_constant_time_match() {
    let dir = unique_temp_dir("token");
    let token_path = dir.join("clipboardx").join("gnome-bridge.token");

    let created = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
    assert_eq!(created.len(), GNOME_BRIDGE_TOKEN_HEX_LEN);
    assert!(is_valid_gnome_bridge_token(&created));

    // Second call reuses the exact same private session token idempotently.
    let reused = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
    assert_eq!(created, reused);
    assert!(constant_time_token_eq(
        &created,
        &created.to_ascii_uppercase()
    ));
    assert!(!constant_time_token_eq(
        &created,
        "0000000000000000000000000000000000000000000000000000000000000000"
    ));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
        // World-readable token MUST be rejected by `read_gnome_bridge_token_at` and rotated
        // back to strict `0o600` by `ensure_or_create_gnome_bridge_token_at`.
        assert_eq!(read_gnome_bridge_token_at(&token_path), None);
        let rotated = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
        let mode = fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(is_valid_gnome_bridge_token(&rotated));
    }

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn counterexample_token_path_resolution_matches_gjs_xdg_fallback_order() {
    assert_eq!(
        resolve_gnome_bridge_token_path_from_env(
            Some("/run/user/1000"),
            Some("/custom/state"),
            Some("/home/alice")
        ),
        Some(PathBuf::from(
            "/run/user/1000/clipboardx/gnome-bridge.token"
        ))
    );
    assert_eq!(
        resolve_gnome_bridge_token_path_from_env(
            Some("  "),
            Some("/custom/state"),
            Some("/home/alice")
        ),
        Some(PathBuf::from("/custom/state/clipboardx/gnome-bridge.token"))
    );
    assert_eq!(
        resolve_gnome_bridge_token_path_from_env(None, None, Some("/home/alice")),
        Some(PathBuf::from(
            "/home/alice/.local/state/clipboardx/gnome-bridge.token"
        ))
    );
    assert_eq!(
        resolve_gnome_bridge_token_path_from_env(None, None, None),
        None
    );
}

#[test]
fn counterexample_desktop_env_detection_distinguishes_gnome_from_other_compositors() {
    assert!(is_gnome_desktop_env(Some("ubuntu:GNOME"), None));
    assert!(is_gnome_desktop_env(Some("GNOME"), None));
    assert!(is_gnome_desktop_env(Some("pop:GNOME"), None));
    assert!(is_gnome_desktop_env(Some("GNOME-Classic:GNOME"), None));
    assert!(is_gnome_desktop_env(None, Some("ubuntu-wayland")));

    assert!(!is_gnome_desktop_env(Some("KDE"), Some("plasma")));
    assert!(!is_gnome_desktop_env(Some("Hyprland"), Some("hyprland")));
    assert!(!is_gnome_desktop_env(Some("sway"), Some("sway")));
    assert!(!is_gnome_desktop_env(Some("COSMIC"), Some("cosmic")));
    assert!(!is_gnome_desktop_env(None, None));
}

#[test]
fn counterexample_install_detects_missing_outdated_and_current_idempotently() {
    let root = unique_temp_dir("lifecycle");
    let ext_dir = gnome_bridge_extension_dir(&root);

    assert_eq!(
        inspect_gnome_extension_files(&ext_dir),
        GnomeExtensionDiskState::NotInstalled
    );

    let installed = install_gnome_bridge_extension_to(&root).unwrap();
    assert_eq!(installed, ext_dir);
    assert_eq!(
        inspect_gnome_extension_files(&ext_dir),
        GnomeExtensionDiskState::InstalledCurrent
    );

    fs::write(ext_dir.join("extension.js"), "// older revision").unwrap();
    assert_eq!(
        inspect_gnome_extension_files(&ext_dir),
        GnomeExtensionDiskState::InstalledOutdated
    );

    let upgraded = install_gnome_bridge_extension_to(&root).unwrap();
    assert_eq!(upgraded, ext_dir);
    assert_eq!(
        inspect_gnome_extension_files(&ext_dir),
        GnomeExtensionDiskState::InstalledCurrent
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn counterexample_gnome_extensions_enable_detects_relogin_requirement_for_new_extension() {
    assert_eq!(
        classify_gnome_extensions_enable_result(true, ""),
        (true, false)
    );
    assert_eq!(
        classify_gnome_extensions_enable_result(
            false,
            "Extension \"clipboardx-bridge@gxszone.github.io\" does not exist\n"
        ),
        (false, true)
    );
    assert_eq!(
        classify_gnome_extensions_enable_result(false, "permission denied"),
        (false, false)
    );
}

#[test]
fn counterexample_root_resolution_prefers_xdg_data_home_over_home() {
    assert_eq!(
        resolve_gnome_extensions_root(Some("/custom/data"), Some("/home/alice")),
        Some(PathBuf::from("/custom/data/gnome-shell/extensions"))
    );
    assert_eq!(
        resolve_gnome_extensions_root(Some("   "), Some("/home/alice")),
        Some(PathBuf::from(
            "/home/alice/.local/share/gnome-shell/extensions"
        ))
    );
    assert_eq!(resolve_gnome_extensions_root(None, None), None);
}

proptest! {
    #[test]
    fn property_companion_bridge_status_matrix_never_leaks_to_non_wayland_or_data_control(
        is_wayland in any::<bool>(),
        is_gnome in any::<bool>(),
        has_data_control in any::<bool>(),
        bridge_active in any::<bool>(),
        disk_idx in 0u8..3u8,
    ) {
        let disk = match disk_idx {
            0 => GnomeExtensionDiskState::NotInstalled,
            1 => GnomeExtensionDiskState::InstalledOutdated,
            _ => GnomeExtensionDiskState::InstalledCurrent,
        };
        let status = classify_gnome_companion_bridge_status(
            is_wayland,
            is_gnome,
            has_data_control,
            bridge_active,
            disk,
        );

        if !is_wayland {
            prop_assert_eq!(status, DesktopCompanionBridgeStatus::NotApplicable);
        } else if bridge_active {
            prop_assert_eq!(status, DesktopCompanionBridgeStatus::Active);
        } else if !is_gnome || has_data_control {
            prop_assert_eq!(status, DesktopCompanionBridgeStatus::NotApplicable);
        } else {
            prop_assert!(status.is_applicable());
            prop_assert!(!status.is_active());
        }
    }
}
