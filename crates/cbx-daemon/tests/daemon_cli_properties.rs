//! Property, boundary, and counterexample coverage for the zero-GPU daemon CLI/state helpers.

use cbx_daemon::daemon::{
    DAEMON_SMOKE_CLI_FLAG, EarlyCliAction, ISOLATED_SECRET_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG,
    PASTE_SLOT_CLI_FLAG, PasteSlotCliArg, SINGLE_PROCESS_ENV_VAR, UI_WORKER_CLI_FLAG,
    detect_early_cli_action, is_daemon_smoke_requested, is_start_minimized_requested,
    parse_paste_slot_arg, parse_settings_tab_arg, parse_ui_worker_args, settings_tab_cli_token,
    should_use_ephemeral_ui_worker,
};
use cbx_domain::{ClipboardWatchMode, PlatformCapabilities, SettingsTab};
use proptest::prelude::*;

#[test]
fn boundary_paste_slot_cli_accepts_only_1_through_9_in_both_forms() {
    for slot in [0u8, 1, 9, 10, 255] {
        let expected = if (1..=9).contains(&slot) {
            PasteSlotCliArg::Slot(slot)
        } else {
            PasteSlotCliArg::Invalid
        };
        let separate = vec![
            "clipboardx".to_owned(),
            PASTE_SLOT_CLI_FLAG.to_owned(),
            slot.to_string(),
        ];
        assert_eq!(parse_paste_slot_arg(&separate), expected, "{separate:?}");
        let inline = vec!["clipboardx".to_owned(), format!("--paste-slot={slot}")];
        assert_eq!(parse_paste_slot_arg(&inline), expected, "{inline:?}");
    }

    for bad in [
        vec!["clipboardx".to_owned(), PASTE_SLOT_CLI_FLAG.to_owned()],
        vec!["clipboardx".to_owned(), "--paste-slot=".to_owned()],
        vec!["clipboardx".to_owned(), "--paste-slot=abc".to_owned()],
        vec!["clipboardx".to_owned(), "--paste-slot=-1".to_owned()],
        vec!["clipboardx".to_owned(), "--paste-slot=01".to_owned()],
    ] {
        assert_eq!(
            parse_paste_slot_arg(&bad),
            PasteSlotCliArg::Invalid,
            "{bad:?}"
        );
    }
    assert_eq!(
        parse_paste_slot_arg(&["clipboardx".to_owned()]),
        PasteSlotCliArg::NotProvided
    );
}

#[test]
fn counterexample_last_paste_slot_wins_even_when_invalid() {
    let valid_then_valid = ["clipboardx", "--paste-slot", "1", "--paste-slot=9"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        parse_paste_slot_arg(&valid_then_valid),
        PasteSlotCliArg::Slot(9)
    );

    let valid_then_invalid = ["clipboardx", "--paste-slot", "9", "--paste-slot=0"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        parse_paste_slot_arg(&valid_then_invalid),
        PasteSlotCliArg::Invalid,
        "a later invalid occurrence must not fall back to an earlier valid slot"
    );

    let inline_then_separate_missing = ["clipboardx", "--paste-slot=3", "--paste-slot"]
        .map(String::from)
        .to_vec();
    assert_eq!(
        parse_paste_slot_arg(&inline_then_separate_missing),
        PasteSlotCliArg::Invalid
    );
}

#[test]
fn counterexample_unknown_settings_tab_tokens_are_rejected() {
    for bad in [
        "",
        " ",
        "general2",
        "unknown",
        "window-sticker",
        "vault lock",
    ] {
        assert_eq!(parse_settings_tab_arg(bad), None, "{bad:?}");
    }
    for (token, expected) in [
        ("general", SettingsTab::GeneralPaste),
        ("window", SettingsTab::WindowSticker),
        ("hotkeys", SettingsTab::Hotkeys),
        ("appearance", SettingsTab::AppearanceTheme),
        ("vault", SettingsTab::AccountVault),
        ("privacy", SettingsTab::PrivacyFilter),
        ("storage", SettingsTab::StorageBackup),
        ("ocr", SettingsTab::OcrPlugins),
        ("about", SettingsTab::AboutUpdates),
    ] {
        assert_eq!(parse_settings_tab_arg(token), Some(expected));
        assert_eq!(
            parse_settings_tab_arg(&token.to_ascii_uppercase()),
            Some(expected)
        );
        assert_eq!(
            parse_settings_tab_arg(&format!("  {token}\t")),
            Some(expected)
        );
    }
}

#[test]
fn boundary_ephemeral_ui_worker_policy_and_env_override_equivalence_classes() {
    let mac = PlatformCapabilities::macos_cocoa(true);
    let linux = PlatformCapabilities::linux_wayland(
        true,
        ClipboardWatchMode::WaylandDataControlEventStream,
    );
    let windows = PlatformCapabilities::windows_desktop();

    for value in ["1", "true", "TRUE", "yes", "YeS", " true "] {
        assert!(
            !should_use_ephemeral_ui_worker(&mac, Some(value)),
            "override {value:?} must force single-process mode"
        );
    }
    for value in ["", "0", "false", "no", "2", "enabled"] {
        assert!(
            should_use_ephemeral_ui_worker(&mac, Some(value)),
            "override {value:?} must not force single-process mode"
        );
    }
    assert!(should_use_ephemeral_ui_worker(&linux, None));
    assert!(!should_use_ephemeral_ui_worker(&windows, None));
    assert!(!should_use_ephemeral_ui_worker(&windows, Some("1")));
    assert_ne!(SINGLE_PROCESS_ENV_VAR, "");
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, .. ProptestConfig::default() })]

    #[test]
    fn property_paste_slot_parsing_matches_inclusive_range_equivalence_classes(
        slot in 0u8..=20u8,
        inline in any::<bool>(),
    ) {
        let args = if inline {
            vec!["clipboardx".to_owned(), format!("--paste-slot={slot}")]
        } else {
            vec![
                "clipboardx".to_owned(),
                PASTE_SLOT_CLI_FLAG.to_owned(),
                slot.to_string(),
            ]
        };
        let expected = if (1..=9).contains(&slot) {
            PasteSlotCliArg::Slot(slot)
        } else {
            PasteSlotCliArg::Invalid
        };
        prop_assert_eq!(parse_paste_slot_arg(&args), expected, "{:?}", args);
    }

    #[test]
    fn property_paste_slot_tokens_in_option_value_positions_never_parse_as_slot(
        slot in 1u8..=9u8,
        prefix_idx in 0usize..3,
        at_option_position in any::<bool>(),
    ) {
        let prefix = ["--data-dir", OPEN_SETTINGS_CLI_FLAG, "--"][prefix_idx];
        let args = if at_option_position {
            vec![
                "clipboardx".to_owned(),
                prefix.to_owned(),
                format!("--paste-slot={slot}"),
            ]
        } else {
            vec!["clipboardx".to_owned(), "--data-dir".to_owned(), slot.to_string()]
        };
        prop_assert_eq!(
            parse_paste_slot_arg(&args),
            PasteSlotCliArg::NotProvided,
            "{:?}",
            args
        );
    }

    #[test]
    fn property_settings_tab_cli_tokens_roundtrip_with_case_and_whitespace(
        tab_idx in 0usize..SettingsTab::ALL.len(),
        pad in "[ \\t]{0,3}",
        upper in any::<bool>(),
    ) {
        let tab = SettingsTab::ALL[tab_idx];
        let token = settings_tab_cli_token(tab);
        let cased = if upper {
            token.to_ascii_uppercase()
        } else {
            token.to_owned()
        };
        let raw = format!("{pad}{cased}{pad}");
        prop_assert_eq!(parse_settings_tab_arg(&raw), Some(tab), "{:?}", raw);
    }

    #[test]
    fn property_ui_worker_and_smoke_flags_in_value_positions_are_inert(
        flag_idx in 0usize..4,
        prefix_idx in 0usize..3,
        extra_flag in any::<bool>(),
    ) {
        let flag = [
            UI_WORKER_CLI_FLAG,
            ISOLATED_SECRET_CLI_FLAG,
            DAEMON_SMOKE_CLI_FLAG,
            "--open-settings=vault",
        ][flag_idx];
        let prefix = ["--data-dir", OPEN_SETTINGS_CLI_FLAG, "--"][prefix_idx];
        let mut args = vec!["clipboardx".to_owned(), prefix.to_owned(), flag.to_owned()];
        if extra_flag {
            args.push("--toggle".to_owned());
        }
        let parsed = parse_ui_worker_args(&args);
        prop_assert!(!parsed.is_ui_worker, "{:?}", args);
        prop_assert!(!parsed.isolated_local_secret, "{:?}", args);
        prop_assert!(!is_daemon_smoke_requested(&args), "{:?}", args);
        prop_assert_eq!(
            detect_early_cli_action(&args),
            None,
            "values of option-taking flags never act as early CLI flags: {:?}",
            args
        );
    }

    #[test]
    fn property_minimized_aliases_are_overridden_by_toggle(
        silent_choice in 0usize..4,
        toggle_position in 0usize..3,
    ) {
        let aliases = ["--minimized", "--silent", "--background", "--minimized"];
        let alias = aliases[silent_choice];
        let args = match toggle_position {
            0 => vec!["clipboardx".to_owned(), alias.to_owned()],
            1 => vec!["clipboardx".to_owned(), "--toggle".to_owned(), alias.to_owned()],
            _ => vec!["clipboardx".to_owned(), alias.to_owned(), "--toggle".to_owned()],
        };
        let toggle_requested = args.iter().any(|arg| arg == "--toggle");
        prop_assert_eq!(
            is_start_minimized_requested(&args, toggle_requested),
            !toggle_requested,
            "{:?}",
            args
        );
        prop_assert_eq!(
            detect_early_cli_action(&args),
            Option::<EarlyCliAction>::None,
            "{:?}",
            args
        );
    }
}
