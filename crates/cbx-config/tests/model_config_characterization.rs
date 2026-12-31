//! Characterization tests locking `cbx-domain` shortcut resolution/SSOT tables and configuration
//! serialization/migration behavior as a refactor safety net. Additive tests only.

use std::collections::BTreeSet;

use cbx_config::ConfigStore;
use cbx_config::config::{
    WINDOW_STATE_FILE_NAME, apply_os_hotkey_defaults_for_missing_keys, migrate_legacy_ui_font_scale,
};
use cbx_domain::{
    AppConfig, HotkeyTriggerMode, ListItemStyle, Locale, OsKind, PassivePanelKeyEvent,
    PlatformCapabilities, SHORTCUT_SPECS, SettingsTab, ShortcutAction, UpdateChannel,
    classify_passive_overlay_key, resolve_panel_shortcut,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct TempDirGuard {
    path: std::path::PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "cbx_domain_char_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let _ = std::fs::create_dir_all(&path);
        Self { path }
    }
    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

// ---------------------------------------------------------------------------
// ShortcutAction SSOT registry
// ---------------------------------------------------------------------------

#[test]
fn characterization_shortcut_specs_have_unique_actions_and_wire_codes() {
    assert!(!SHORTCUT_SPECS.is_empty());
    let mut actions = BTreeSet::new();
    let mut codes = BTreeSet::new();
    for spec in SHORTCUT_SPECS {
        assert!(
            actions.insert(format!("{:?}", spec.action)),
            "duplicate action {:?}",
            spec.action
        );
        assert!(
            codes.insert(spec.wire_code),
            "duplicate wire code {}",
            spec.wire_code
        );
        assert_ne!(spec.wire_code, 0, "0 is reserved for the empty ring slot");
        assert!(!spec.badge_cmd.is_empty());
        assert!(!spec.badge_ctrl.is_empty());
        assert!(!spec.cheatsheet_cmd.is_empty());
        assert!(!spec.cheatsheet_ctrl.is_empty());
    }
    // The fixed spec table covers a stable core set of actions.
    assert!(
        SHORTCUT_SPECS.len() >= 30,
        "spec count = {}",
        SHORTCUT_SPECS.len()
    );
    // Quick-paste indexed actions are not in the fixed table (encoded separately).
    assert!(!actions.iter().any(|a| a.contains("QuickPasteIndex")));
}

#[test]
fn characterization_resolve_panel_shortcut_primary_chords_and_modifier_discipline() {
    // Bare Enter/Shift+Enter/Cmd+Enter.
    assert_eq!(
        resolve_panel_shortcut("Enter", false, false, false),
        Some(ShortcutAction::PasteOrAutofill)
    );
    assert_eq!(
        resolve_panel_shortcut("enter", false, true, false),
        Some(ShortcutAction::PastePlainOrPasswordOnly)
    );
    assert_eq!(
        resolve_panel_shortcut("Return", true, false, false),
        Some(ShortcutAction::CopyOnlyAndDismiss)
    );
    assert_eq!(resolve_panel_shortcut("Enter", false, false, true), None);
    // Single-letter chords require primary modifier only.
    assert_eq!(
        resolve_panel_shortcut("c", true, false, false),
        Some(ShortcutAction::CopyOnly)
    );
    assert_eq!(
        resolve_panel_shortcut("C", true, false, false),
        Some(ShortcutAction::CopyOnly)
    );
    assert_eq!(resolve_panel_shortcut("c", false, false, false), None);
    assert_eq!(
        resolve_panel_shortcut("c", true, true, false),
        None,
        "shift+primary is rejected for letters"
    );
    assert_eq!(
        resolve_panel_shortcut("c", true, false, true),
        None,
        "alt+primary is rejected for letters"
    );
    assert_eq!(
        resolve_panel_shortcut("t", true, false, false),
        Some(ShortcutAction::PinToScreen)
    );
    assert_eq!(
        resolve_panel_shortcut("p", true, false, false),
        Some(ShortcutAction::ToggleTopPin)
    );
    assert_eq!(
        resolve_panel_shortcut("s", true, false, false),
        Some(ShortcutAction::ToggleFavorite)
    );
    assert_eq!(
        resolve_panel_shortcut("\\", true, false, false),
        Some(ShortcutAction::ToggleCompactMode)
    );
    assert_eq!(
        resolve_panel_shortcut("backslash", true, false, false),
        Some(ShortcutAction::ToggleCompactMode)
    );
    // Quick paste digits 1..=9 map to 1-based indexes; 0 and other digits are not shortcuts.
    for d in 1u8..=9 {
        let key = d.to_string();
        assert_eq!(
            resolve_panel_shortcut(&key, true, false, false),
            Some(ShortcutAction::QuickPasteIndex(d))
        );
    }
    assert_eq!(resolve_panel_shortcut("0", true, false, false), None);
    // Escape hides/clears only without modifiers.
    assert_eq!(
        resolve_panel_shortcut("Escape", false, false, false),
        Some(ShortcutAction::HideOrClearSearch)
    );
    assert_eq!(resolve_panel_shortcut("esc", true, false, false), None);
    // Empty key is never resolved.
    assert_eq!(resolve_panel_shortcut("   ", false, false, false), None);
    // Unmapped letters return None even with primary modifier.
    assert_eq!(resolve_panel_shortcut("q", true, false, false), None);
    assert_eq!(resolve_panel_shortcut("c", true, true, false), None);
}

#[test]
fn characterization_resolve_navigation_keys_and_shift_variants() {
    // Arrow keys.
    assert_eq!(
        resolve_panel_shortcut("Up", false, false, false),
        Some(ShortcutAction::SelectPrev)
    );
    assert_eq!(
        resolve_panel_shortcut("ArrowDown", false, false, false),
        Some(ShortcutAction::SelectNext)
    );
    assert_eq!(
        resolve_panel_shortcut("Up", false, true, false),
        Some(ShortcutAction::ExtendSelectionUp)
    );
    assert_eq!(
        resolve_panel_shortcut("Down", false, true, false),
        Some(ShortcutAction::ExtendSelectionDown)
    );
    assert_eq!(
        resolve_panel_shortcut("Up", true, true, false),
        Some(ShortcutAction::MovePinnedUp)
    );
    assert_eq!(
        resolve_panel_shortcut("Down", true, true, false),
        Some(ShortcutAction::MovePinnedDown)
    );
    assert_eq!(resolve_panel_shortcut("Up", true, false, false), None);
    // Page/Home/End.
    assert_eq!(
        resolve_panel_shortcut("PageUp", false, false, false),
        Some(ShortcutAction::SelectPageUp)
    );
    assert_eq!(
        resolve_panel_shortcut("PageDown", false, false, false),
        Some(ShortcutAction::SelectPageDown)
    );
    assert_eq!(
        resolve_panel_shortcut("Home", false, false, false),
        Some(ShortcutAction::SelectFirst)
    );
    assert_eq!(
        resolve_panel_shortcut("End", false, false, false),
        Some(ShortcutAction::SelectLast)
    );
    assert_eq!(resolve_panel_shortcut("Home", true, false, false), None);
    // Space toggles preview without primary or alt. A raw single space is trimmed to an empty
    // key and resolves to None; callers pass the normalized token `space`.
    assert_eq!(resolve_panel_shortcut(" ", false, false, false), None);
    assert_eq!(
        resolve_panel_shortcut("space", false, false, false),
        Some(ShortcutAction::ToggleSpacePreview)
    );
    assert_eq!(resolve_panel_shortcut("space", true, false, false), None);
    // Tab cycles filter tabs; shift reverses; alt is rejected.
    assert_eq!(
        resolve_panel_shortcut("Tab", false, false, false),
        Some(ShortcutAction::NextFilterTab)
    );
    assert_eq!(
        resolve_panel_shortcut("tab", false, true, false),
        Some(ShortcutAction::PrevFilterTab)
    );
    assert_eq!(resolve_panel_shortcut("tab", false, false, true), None);
    // F2 edits alias.
    assert_eq!(
        resolve_panel_shortcut("F2", false, false, false),
        Some(ShortcutAction::EditAlias)
    );
    // Delete/Backspace: bare deletes, force with primary/alt, shift forces clear-unprotected prompt.
    assert_eq!(
        resolve_panel_shortcut("Delete", false, false, false),
        Some(ShortcutAction::DeleteItem)
    );
    assert_eq!(
        resolve_panel_shortcut("Backspace", false, false, false),
        Some(ShortcutAction::BackspaceDelete)
    );
    assert_eq!(
        resolve_panel_shortcut("Delete", true, false, false),
        Some(ShortcutAction::ForceDeleteItem)
    );
    assert_eq!(
        resolve_panel_shortcut("Delete", true, true, false),
        Some(ShortcutAction::ClearUnprotectedPrompt)
    );
    assert_eq!(
        resolve_panel_shortcut("Backspace", false, false, true),
        Some(ShortcutAction::ForceDeleteItem)
    );
    assert_eq!(
        resolve_panel_shortcut("Delete", false, true, false),
        None,
        "shift+delete without primary is unmapped"
    );
}

#[test]
fn characterization_passive_overlay_key_event_wire_roundtrip_and_classification() {
    for spec in SHORTCUT_SPECS {
        let ev = PassivePanelKeyEvent::Action(spec.action);
        let raw = ev.to_non_zero_u64();
        assert_ne!(raw, 0);
        assert_eq!(
            PassivePanelKeyEvent::from_non_zero_u64(raw),
            Some(ev),
            "roundtrip {:?}",
            spec.action
        );
    }
    for d in 1u8..=9 {
        let ev = PassivePanelKeyEvent::Action(ShortcutAction::QuickPasteIndex(d));
        let raw = ev.to_non_zero_u64();
        assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(raw), Some(ev));
    }
    let typed = PassivePanelKeyEvent::TypeToSearch('字');
    let raw = typed.to_non_zero_u64();
    assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(raw), Some(typed));
    assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(0), None);

    // Classification of representative keys in passive overlay mode.
    assert_eq!(
        classify_passive_overlay_key("Up", false, false, false, false),
        Some(PassivePanelKeyEvent::Action(ShortcutAction::SelectPrev))
    );
    assert_eq!(
        classify_passive_overlay_key("a", false, false, false, false),
        Some(PassivePanelKeyEvent::TypeToSearch('a')),
        "printable characters become type-to-search"
    );
    assert_eq!(
        classify_passive_overlay_key("a", false, true, false, false),
        Some(PassivePanelKeyEvent::TypeToSearch('A')),
        "shifted printable becomes uppercase"
    );
    assert_eq!(
        classify_passive_overlay_key("a", false, false, false, true),
        None,
        "meta chords pass through untouched"
    );
    assert_eq!(
        classify_passive_overlay_key("F5", false, false, false, false),
        None,
        "unrelated function keys pass through"
    );
}

// ---------------------------------------------------------------------------
// Settings enums / AppConfig serialization and migration
// ---------------------------------------------------------------------------

#[test]
fn characterization_settings_tabs_partition_all_variants_into_three_groups() {
    assert_eq!(SettingsTab::ALL.len(), 9);
    assert_eq!(SettingsTab::GROUPS.len(), 3);
    let mut seen = BTreeSet::new();
    for group in SettingsTab::GROUPS {
        assert!(!group.is_empty());
        for tab in *group {
            assert!(
                seen.insert(format!("{tab:?}")),
                "duplicate settings tab {tab:?}"
            );
        }
    }
    for tab in SettingsTab::ALL {
        assert!(
            seen.contains(&format!("{tab:?}")),
            "tab {tab:?} missing from GROUPS"
        );
        assert!(!tab.i18n_key().is_empty());
        assert!(!tab.subtitle_i18n_key().is_empty());
    }
    // Default tab is the first experience-group tab.
    let default_tab = SettingsTab::default();
    assert!(SettingsTab::GROUP_EXPERIENCE.contains(&default_tab));
}

#[test]
fn characterization_shortcut_action_serde_roundtrip_covers_every_variant() -> TestResult {
    let mut actions: Vec<ShortcutAction> = SHORTCUT_SPECS.iter().map(|s| s.action).collect();
    actions.push(ShortcutAction::QuickPasteIndex(1));
    actions.push(ShortcutAction::QuickPasteIndex(9));
    for action in actions {
        let json = serde_json::to_string(&action)?;
        let back: ShortcutAction = serde_json::from_str(&json)?;
        assert_eq!(back, action);
    }
    Ok(())
}

#[test]
fn characterization_app_config_toml_roundtrip_preserves_user_values_and_hides_window_state()
-> TestResult {
    let mut cfg = AppConfig::default_for_os(OsKind::Windows);
    cfg.portable.locale = Locale::EnUs;
    cfg.portable.toggle_hotkey = "Ctrl+Alt+Space".to_string();
    cfg.portable.favorites_hotkey = "Ctrl+Alt+F".to_string();
    cfg.portable.hotkey_trigger_mode = HotkeyTriggerMode::HoldToPeek;
    cfg.portable.list_item_style = ListItemStyle::CompactSingleLine;
    cfg.portable.ui_scale_percent = 125;
    cfg.portable.retention.max_items = 4321;
    cfg.portable.app_blacklist = vec!["KeePassXC".to_string()];
    cfg.portable.ignored_window_titles = vec!["Private Window".to_string()];
    cfg.portable.ignore_confidential_clipboard = false;
    cfg.window.remembered_window_origin = Some((120, 340));
    cfg.window.remembered_window_height = Some(520.0);

    let encoded = toml::to_string_pretty(&cfg)?;
    assert!(
        !encoded.contains("remembered_window"),
        "window geometry is not serialized into config.toml"
    );
    assert!(!encoded.contains("hover_image_zoom_steps"));
    assert!(encoded.contains("4321"));
    assert!(encoded.contains("125"));
    let back: AppConfig = toml::from_str(&encoded)?;
    assert_eq!(back.portable.locale, Locale::EnUs);
    assert_eq!(back.portable.toggle_hotkey, "Ctrl+Alt+Space");
    assert_eq!(back.portable.favorites_hotkey, "Ctrl+Alt+F");
    assert_eq!(
        back.portable.hotkey_trigger_mode,
        HotkeyTriggerMode::HoldToPeek
    );
    assert_eq!(
        back.portable.list_item_style,
        ListItemStyle::CompactSingleLine
    );
    assert_eq!(back.portable.ui_scale_percent, 125);
    assert_eq!(back.portable.retention.max_items, 4321);
    assert_eq!(back.portable.app_blacklist, vec!["KeePassXC".to_string()]);
    assert_eq!(
        back.portable.ignored_window_titles,
        vec!["Private Window".to_string()]
    );
    assert!(!back.portable.ignore_confidential_clipboard);
    assert!(
        back.window.is_default(),
        "window geometry does not round-trip through config.toml"
    );
    Ok(())
}

#[test]
fn characterization_partial_toml_keeps_defaults_and_unknown_fields_are_ignored_or_rejected() {
    let partial = r#"
locale = "en-US"
ui_scale_percent = 140
"#;
    let parsed: AppConfig = toml::from_str(partial).unwrap_or_default();
    assert_eq!(parsed.portable.locale, Locale::EnUs);
    assert_eq!(parsed.portable.ui_scale_percent, 140);
    // Missing fields keep privacy-safe defaults.
    assert!(parsed.portable.ignore_confidential_clipboard);
    assert!(parsed.portable.filter_sensitive_secrets);
    assert_eq!(parsed.portable.retention.max_items, 2000);
    // Unknown keys are ignored (forward compatibility) rather than failing the whole config.
    let with_unknown = r#"
locale = "en-US"
future_unknown_field = 42
"#;
    let parsed_unknown: AppConfig = toml::from_str(with_unknown).unwrap_or_default();
    assert_eq!(parsed_unknown.portable.locale, Locale::EnUs);
    // Malformed TOML is an error, never silently defaulted by the parser itself.
    let bad: Result<AppConfig, _> = toml::from_str("locale = [unterminated");
    assert!(bad.is_err());
}

#[test]
fn characterization_config_store_roundtrip_and_readonly_load_is_side_effect_free() -> TestResult {
    let dir = TempDirGuard::new("cfg_store");
    let cfg_path = dir.path().join("config.toml");
    let win_path = dir.path().join(WINDOW_STATE_FILE_NAME);
    let store = ConfigStore::with_window_state_path(cfg_path.clone(), win_path.clone());
    // Read-only load of a missing file returns None and creates nothing.
    assert!(
        store
            .load_existing_readonly_for_os(OsKind::Windows)?
            .is_none()
    );
    assert!(!cfg_path.exists());
    assert!(!win_path.exists());

    // load_or_default creates defaults, then a modified config round-trips.
    let mut cfg = store.load_or_default_for_os(OsKind::Windows)?;
    assert!(cfg_path.is_file());
    cfg.portable.retention.max_items = 1234;
    cfg.portable.toggle_hotkey = "Ctrl+Shift+Q".to_string();
    cfg.window.remembered_window_height = Some(560.0);
    store.save(&cfg)?;
    assert!(
        win_path.is_file(),
        "non-default window geometry goes to window-state.toml"
    );
    let loaded = store.load_or_default_for_os(OsKind::Windows)?;
    assert_eq!(loaded.portable.retention.max_items, 1234);
    assert_eq!(loaded.portable.toggle_hotkey, "Ctrl+Shift+Q");
    assert_eq!(loaded.effective_window_height(), 560.0);

    // Read-only load never rewrites the file even when legacy migration rules would apply.
    let before = std::fs::read_to_string(&cfg_path)?;
    let ro = store
        .load_existing_readonly_for_os(OsKind::Windows)?
        .ok_or("config must exist")?;
    assert_eq!(ro.portable.retention.max_items, 1234);
    assert_eq!(std::fs::read_to_string(&cfg_path)?, before);

    // Corrupt config: read-only load fails closed; load_or_default backs up corrupt file and resets.
    std::fs::write(&cfg_path, "this is = not valid toml [[[")?;
    assert!(
        store
            .load_existing_readonly_for_os(OsKind::Windows)
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(&cfg_path)?,
        "this is = not valid toml [[[",
        "readonly load never mutates corrupt file"
    );
    let recovered = store.load_or_default_for_os(OsKind::Windows)?;
    assert_eq!(
        recovered.portable.retention.max_items, 2000,
        "corrupt config resets to defaults"
    );
    let backups = std::fs::read_dir(dir.path())?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .contains("config.toml.corrupt.")
        })
        .count();
    assert_eq!(backups, 1, "corrupt config is backed up before reset");
    Ok(())
}

#[test]
fn characterization_hotkey_defaults_apply_only_to_absent_keys_and_legacy_ui_scale_migrates_once() {
    // Missing toggle key receives OS-specific default; explicit custom value is preserved.
    let raw_missing = "locale = \"en-US\"";
    let mut cfg = AppConfig::default_for_os(OsKind::Windows);
    cfg.portable.toggle_hotkey = "stale".to_string();
    apply_os_hotkey_defaults_for_missing_keys(&mut cfg, raw_missing, OsKind::MacOs);
    assert_eq!(cfg.portable.toggle_hotkey, "Cmd+Shift+V");
    let raw_explicit = "toggle_hotkey = \"Alt+Space\"";
    let mut cfg2: AppConfig = toml::from_str(raw_explicit).unwrap_or_default();
    apply_os_hotkey_defaults_for_missing_keys(&mut cfg2, raw_explicit, OsKind::MacOs);
    assert_eq!(
        cfg2.portable.toggle_hotkey, "Alt+Space",
        "explicit user value is never overwritten"
    );
    assert_eq!(
        cfg2.portable.compact_hotkey,
        AppConfig::default_for_os(OsKind::MacOs)
            .portable
            .compact_hotkey,
        "omitted sibling gets the macOS OS default"
    );

    // Legacy string ui_font_scale migrates into ui_scale_percent without overriding an explicit new key.
    let mut cfg3 = AppConfig::default_for_os(OsKind::Windows);
    migrate_legacy_ui_font_scale(&mut cfg3, "ui_font_scale = \"comfortable\"");
    assert_eq!(cfg3.portable.ui_scale_percent, 125);
    let mut cfg_standard = AppConfig::default_for_os(OsKind::Windows);
    migrate_legacy_ui_font_scale(&mut cfg_standard, "ui_font_scale = \"standard\"");
    assert_eq!(cfg_standard.portable.ui_scale_percent, 110);
    let mut cfg4 = AppConfig::default_for_os(OsKind::Windows);
    cfg4.portable.ui_scale_percent = 115;
    migrate_legacy_ui_font_scale(
        &mut cfg4,
        "ui_font_scale = \"comfortable\"\nui_scale_percent = 115",
    );
    assert_eq!(
        cfg4.portable.ui_scale_percent, 115,
        "explicit ui_scale_percent wins over legacy key"
    );
    let mut cfg5 = AppConfig::default_for_os(OsKind::Windows);
    migrate_legacy_ui_font_scale(&mut cfg5, "ui_font_scale = \"unknown\"");
    assert_eq!(cfg5.portable.ui_scale_percent, 100);
}

#[test]
fn characterization_capability_aware_defaults_for_command_platform() {
    let windows = AppConfig::default_for_os(OsKind::Windows);
    assert_eq!(windows.portable.toggle_hotkey, "Alt+V");
    let mac = AppConfig::default_for_os(OsKind::MacOs);
    assert_eq!(mac.portable.toggle_hotkey, "Cmd+Shift+V");
    let caps = PlatformCapabilities::macos_cocoa(true);
    let from_caps = AppConfig::default_for_capabilities(&caps);
    assert_eq!(from_caps.portable.toggle_hotkey, "Cmd+Shift+V");
    // Update channel enum is part of the stable settings surface.
    let stable = UpdateChannel::default();
    let json = serde_json::to_string(&stable).unwrap_or_default();
    let back: UpdateChannel = serde_json::from_str(&json).unwrap_or_default();
    assert_eq!(back, stable);
}

// ---------------------------------------------------------------------------
// A-04: configuration evolution, explicit-value preservation and fail-closed reads
// ---------------------------------------------------------------------------

#[test]
fn a04_newer_config_with_future_fields_loads_and_preserves_every_explicit_user_value() -> TestResult
{
    let dir = TempDirGuard::new("cfg_evolution");
    let cfg_path = dir.path().join("config.toml");
    let win_path = dir.path().join(WINDOW_STATE_FILE_NAME);
    let store = ConfigStore::with_window_state_path(cfg_path.clone(), win_path.clone());

    // A config written by a future version carries unknown keys at top level and inside tables;
    // reading it must keep every known explicit value and ignore only the unknown ones.
    let future = r#"
locale = "en-US"
ui_scale_percent = 140
future_top_level_flag = true
future_top_level_table = { nested = 1 }
toggle_hotkey = "Alt+Space"
ignore_confidential_clipboard = false
filter_sensitive_secrets = false
[retention]
max_items = 777
future_retention_knob = "keep"
"#;
    std::fs::write(&cfg_path, future)?;
    let loaded = store
        .load_existing_readonly_for_os(OsKind::Windows)?
        .ok_or("config must exist")?;
    assert_eq!(loaded.portable.locale, Locale::EnUs);
    assert_eq!(loaded.portable.ui_scale_percent, 140);
    assert_eq!(loaded.portable.toggle_hotkey, "Alt+Space");
    assert!(!loaded.portable.ignore_confidential_clipboard);
    assert!(!loaded.portable.filter_sensitive_secrets);
    assert_eq!(loaded.portable.retention.max_items, 777);
    // Fields absent from the file still receive their defaults.
    assert_eq!(
        loaded.portable.retention.max_days,
        AppConfig::default().portable.retention.max_days
    );
    // Read-only load never rewrites the future file (unknown keys stay on disk untouched).
    assert_eq!(std::fs::read_to_string(&cfg_path)?, future);
    Ok(())
}

#[test]
fn a04_saving_preserves_explicit_non_default_values_roundtrip_and_never_serializes_window()
-> TestResult {
    let dir = TempDirGuard::new("cfg_roundtrip");
    let cfg_path = dir.path().join("config.toml");
    let win_path = dir.path().join(WINDOW_STATE_FILE_NAME);
    let store = ConfigStore::with_window_state_path(cfg_path.clone(), win_path.clone());
    let mut cfg = AppConfig::default_for_os(OsKind::Windows);
    cfg.portable.locale = Locale::ZhCn;
    cfg.portable.ui_scale_percent = 125;
    cfg.portable.toggle_hotkey = "Ctrl+Shift+Space".to_string();
    cfg.portable.retention.max_days = 7;
    cfg.portable.retention.max_items = 321;
    cfg.window.remembered_window_height = Some(512.0);
    store.save(&cfg)?;
    let raw = std::fs::read_to_string(&cfg_path)?;
    assert!(!raw.contains("remembered_window_height"));
    let reloaded = store.load_or_default_for_os(OsKind::Windows)?;
    assert_eq!(reloaded.portable.locale, Locale::ZhCn);
    assert_eq!(reloaded.portable.ui_scale_percent, 125);
    assert_eq!(reloaded.portable.toggle_hotkey, "Ctrl+Shift+Space");
    assert_eq!(reloaded.portable.retention.max_days, 7);
    assert_eq!(reloaded.portable.retention.max_items, 321);
    assert_eq!(reloaded.effective_window_height(), 512.0);
    Ok(())
}

#[test]
fn a04_readonly_config_fails_closed_without_touching_disk_while_corrupt_window_state_resets_with_backup()
-> TestResult {
    let dir = TempDirGuard::new("cfg_fail_closed");
    let cfg_path = dir.path().join("config.toml");
    let win_path = dir.path().join(WINDOW_STATE_FILE_NAME);
    let store = ConfigStore::with_window_state_path(cfg_path.clone(), win_path.clone());
    // Wrong type for a known config.toml field is rejected, never silently defaulted.
    let wrong_type = "ui_scale_percent = \"not-a-number\"\n";
    std::fs::write(&cfg_path, wrong_type)?;
    let err = store
        .load_existing_readonly_for_os(OsKind::Windows)
        .err()
        .ok_or("wrong-typed config must fail closed")?;
    assert_eq!(err.code(), cbx_domain::ErrorCode::Config);
    assert_eq!(std::fs::read_to_string(&cfg_path)?, wrong_type);
    assert!(!win_path.exists());
    // Transient window geometry is isolated from config.toml: a corrupt window-state.toml is
    // backed up and reset to defaults while config.toml stays byte-identical.
    std::fs::write(&win_path, "remembered_window_height = \"tall\"\n")?;
    let state = store.load_window_state()?;
    assert_eq!(state, cbx_domain::WindowGeometryState::default());
    assert_eq!(std::fs::read_to_string(&cfg_path)?, wrong_type);
    let backups = std::fs::read_dir(dir.path())?
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .contains("window-state.toml.corrupt.")
        })
        .count();
    assert_eq!(
        backups, 1,
        "corrupt window-state must be backed up before reset"
    );
    Ok(())
}
