//! Command-line parsing for the desktop binary: early help/version, launch flags, and the
//! `--paste-slot` / `--open-settings` values.

pub mod launch;

use std::path::Path;

use cbx_config::paths::cli_options;
use cbx_config::render_cli_help;
pub use cbx_config::{
    CHECK_UPDATE_ONCE_CLI_FLAG, INSTALL_GNOME_EXTENSION_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG,
    PASTE_SLOT_CLI_FLAG, SYNC_WEBDAV_ONCE_CLI_FLAG,
};
use cbx_domain::{SettingsTab, parse_quick_paste_slot};

/// Parses the last `--open-settings <tab>` / `--open-settings=<tab>` option; an unknown or
/// missing tab name opens the first settings tab.
pub fn parse_open_settings_arg(args: &[String]) -> Option<SettingsTab> {
    let mut tab = None;
    for (arg, value) in cli_options(args) {
        if arg == OPEN_SETTINGS_CLI_FLAG {
            tab = Some(
                value
                    .and_then(parse_settings_tab_arg)
                    .unwrap_or(SettingsTab::GeneralPaste),
            );
        } else if let Some(val) = arg.strip_prefix("--open-settings=") {
            tab = Some(parse_settings_tab_arg(val).unwrap_or(SettingsTab::GeneralPaste));
        }
    }
    tab
}

/// Serializes a [`SettingsTab`] into a stable lowercase CLI token.
pub const fn settings_tab_cli_token(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::GeneralPaste => "general",
        SettingsTab::WindowSticker => "window",
        SettingsTab::Hotkeys => "hotkeys",
        SettingsTab::AppearanceTheme => "appearance",
        SettingsTab::AccountVault => "vault",
        SettingsTab::PrivacyFilter => "privacy",
        SettingsTab::StorageBackup => "storage",
        SettingsTab::OcrPlugins => "ocr",
        SettingsTab::AboutUpdates => "about",
    }
}

/// Parses a lowercase CLI token back into [`SettingsTab`].
pub fn parse_settings_tab_arg(raw: &str) -> Option<SettingsTab> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "general" => Some(SettingsTab::GeneralPaste),
        "window" => Some(SettingsTab::WindowSticker),
        "hotkeys" => Some(SettingsTab::Hotkeys),
        "appearance" => Some(SettingsTab::AppearanceTheme),
        "vault" => Some(SettingsTab::AccountVault),
        "privacy" => Some(SettingsTab::PrivacyFilter),
        "storage" => Some(SettingsTab::StorageBackup),
        "ocr" => Some(SettingsTab::OcrPlugins),
        "about" => Some(SettingsTab::AboutUpdates),
        _ => None,
    }
}

/// Result of parsing `--paste-slot <1-9>` / `--paste-slot=<1-9>` from CLI arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasteSlotCliArg {
    NotProvided,
    Slot(u8),
    Invalid,
}

/// Extracts the last `--paste-slot <1-9>` or `--paste-slot=<1-9>` option in option position.
pub fn parse_paste_slot_arg(args: &[String]) -> PasteSlotCliArg {
    let mut last_raw: Option<Option<&str>> = None;
    for (arg, value) in cli_options(args) {
        if arg == PASTE_SLOT_CLI_FLAG {
            last_raw = Some(value);
        } else if let Some(inline) = arg.strip_prefix("--paste-slot=") {
            last_raw = Some(Some(inline));
        }
    }
    match last_raw {
        None => PasteSlotCliArg::NotProvided,
        Some(Some(raw)) => match parse_quick_paste_slot(raw) {
            Some(slot) => PasteSlotCliArg::Slot(slot),
            None => PasteSlotCliArg::Invalid,
        },
        Some(None) => PasteSlotCliArg::Invalid,
    }
}

/// Immediate read-only CLI query handled before single-instance locking or GUI initialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EarlyCliAction {
    Help,
    Version,
}

pub fn has_flag(args: &[String], flag: &str) -> bool {
    cli_options(args).any(|(arg, _)| arg == flag)
}

/// Detects the first help or version option in command-line order.
pub fn detect_early_cli_action(args: &[String]) -> Option<EarlyCliAction> {
    cli_options(args).find_map(|(arg, _)| match arg {
        "-h" | "--help" => Some(EarlyCliAction::Help),
        "-V" | "--version" => Some(EarlyCliAction::Version),
        _ => None,
    })
}

/// A toggle takes precedence over all silent launch aliases.
pub fn is_start_minimized_requested(args: &[String], toggle_requested: bool) -> bool {
    !toggle_requested
        && cli_options(args)
            .any(|(arg, _)| matches!(arg, "--minimized" | "--silent" | "--background"))
}

/// Extracts a clean executable basename from `args[0]`, falling back to `default_name`.
pub fn cli_binary_display_name(args: &[String], default_name: &str) -> String {
    args.first()
        .and_then(|raw| Path::new(raw).file_name())
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(default_name)
        .to_owned()
}

/// Formats the single-line `--version` output string.
pub fn format_cli_version(bin_name: &str, version: &str) -> String {
    format!("{bin_name} {version}")
}

/// Formats the user-facing `--help` reference.
pub fn format_cli_help(bin_name: &str, version: &str) -> String {
    render_cli_help(bin_name, version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_settings_arg_parses_tab_tokens_and_only_in_option_position() {
        for &tab in SettingsTab::ALL {
            let token = settings_tab_cli_token(tab);
            assert_eq!(parse_settings_tab_arg(token), Some(tab));
            let separate = ["cbx", OPEN_SETTINGS_CLI_FLAG, token].map(String::from);
            assert_eq!(parse_open_settings_arg(&separate), Some(tab));
            let inline = ["cbx".to_owned(), format!("--open-settings={token}")];
            assert_eq!(parse_open_settings_arg(&inline), Some(tab));
        }
        let unknown = ["cbx", OPEN_SETTINGS_CLI_FLAG, "nope"].map(String::from);
        assert_eq!(
            parse_open_settings_arg(&unknown),
            Some(SettingsTab::GeneralPaste)
        );
        for prefix in ["--data-dir", "--"] {
            let args = ["cbx", prefix, "--open-settings=vault"].map(String::from);
            assert_eq!(parse_open_settings_arg(&args), None, "{args:?}");
        }
        assert_eq!(parse_open_settings_arg(&["cbx".to_owned()]), None);
    }

    #[test]
    fn counterexample_help_and_version_flags_short_circuit_before_window_launch() {
        for flag in ["--help", "-h"] {
            let args = vec!["clipboardx".to_owned(), flag.to_owned()];
            assert_eq!(detect_early_cli_action(&args), Some(EarlyCliAction::Help));
        }
        for flag in ["--version", "-V"] {
            let args = vec!["clipboardx".to_owned(), flag.to_owned()];
            assert_eq!(
                detect_early_cli_action(&args),
                Some(EarlyCliAction::Version)
            );
        }

        // Values bound to `--data-dir` or placed after `--` must never be mistaken for flags.
        assert_eq!(
            detect_early_cli_action(&[
                "clipboardx".to_owned(),
                "--data-dir".to_owned(),
                "--help".to_owned(),
            ]),
            None
        );
        assert_eq!(
            detect_early_cli_action(&[
                "clipboardx".to_owned(),
                "--".to_owned(),
                "--version".to_owned(),
            ]),
            None
        );

        let help = format_cli_help("clipboardx", "0.8.8");
        for expected in [
            "--help",
            "--version",
            "--minimized",
            "--silent",
            "--background",
            "--toggle",
            "--diagnose",
            "--data-dir <PATH>",
            "clipboardx --minimized",
        ] {
            assert!(
                help.contains(expected),
                "help output missing `{expected}`:\n{help}"
            );
        }
        assert_eq!(
            format_cli_version("clipboardx", "0.8.8"),
            "clipboardx 0.8.8"
        );
    }

    #[test]
    fn property_early_cli_and_minimized_parser_invariants_hold_across_arg_permutations() {
        let mut seed: u64 = 0xCB10_0034_5EED_CAFE;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        let silent_flags = ["--minimized", "--silent", "--background"];
        let early_tokens = [
            ("-h", EarlyCliAction::Help),
            ("--help", EarlyCliAction::Help),
            ("-V", EarlyCliAction::Version),
            ("--version", EarlyCliAction::Version),
        ];

        for _ in 0..256 {
            let mut args = vec!["/usr/bin/clipboardx".to_owned()];
            let mut expected_early: Option<EarlyCliAction> = None;
            let mut saw_silent = false;
            let mut saw_terminator = false;
            let len = (next_u64() % 7) as usize;

            for _ in 0..len {
                match next_u64() % 7 {
                    0 => {
                        args.push("--data-dir".to_owned());
                        let val = if next_u64().is_multiple_of(2) {
                            "--help"
                        } else {
                            "--minimized"
                        };
                        args.push(val.to_owned());
                    }
                    1 => {
                        args.push(OPEN_SETTINGS_CLI_FLAG.to_owned());
                        args.push("-V".to_owned());
                    }
                    2 => {
                        let flag = silent_flags[(next_u64() as usize) % silent_flags.len()];
                        args.push(flag.to_owned());
                        if !saw_terminator {
                            saw_silent = true;
                        }
                    }
                    3 => {
                        let (tok, act) = early_tokens[(next_u64() as usize) % early_tokens.len()];
                        args.push(tok.to_owned());
                        if !saw_terminator && expected_early.is_none() {
                            expected_early = Some(act);
                        }
                    }
                    4 => {
                        args.push("--".to_owned());
                        saw_terminator = true;
                    }
                    5 => {
                        args.push("--toggle".to_owned());
                    }
                    _ => {
                        args.push("--unknown-extra-flag".to_owned());
                    }
                }
            }

            assert_eq!(
                detect_early_cli_action(&args),
                expected_early,
                "early action mismatch for args={args:?}"
            );
            assert_eq!(
                is_start_minimized_requested(&args, false),
                saw_silent,
                "minimized detection mismatch when toggle=false for args={args:?}"
            );
            assert!(
                !is_start_minimized_requested(&args, true),
                "`--toggle` must always override minimized startup for args={args:?}"
            );
            assert_eq!(cli_binary_display_name(&args, "clipboardx"), "clipboardx");
        }
    }

    #[test]
    fn property_and_counterexample_paste_slot_cli_parsing_accepts_only_1_to_9() {
        assert_eq!(
            parse_paste_slot_arg(&["clipboardx".to_owned()]),
            PasteSlotCliArg::NotProvided
        );
        for slot in 1u8..=9 {
            let separate = vec![
                "clipboardx".to_owned(),
                PASTE_SLOT_CLI_FLAG.to_owned(),
                slot.to_string(),
            ];
            assert_eq!(parse_paste_slot_arg(&separate), PasteSlotCliArg::Slot(slot));
            let inline = vec!["clipboardx".to_owned(), format!("--paste-slot={slot}")];
            assert_eq!(parse_paste_slot_arg(&inline), PasteSlotCliArg::Slot(slot));
        }

        // Counterexamples: out-of-range, missing value, or non-numeric values fail cleanly.
        for bad in [
            vec!["clipboardx".to_owned(), "--paste-slot".to_owned()],
            vec![
                "clipboardx".to_owned(),
                "--paste-slot".to_owned(),
                "0".to_owned(),
            ],
            vec![
                "clipboardx".to_owned(),
                "--paste-slot".to_owned(),
                "10".to_owned(),
            ],
            vec!["clipboardx".to_owned(), "--paste-slot=abc".to_owned()],
            vec!["clipboardx".to_owned(), "--paste-slot=-1".to_owned()],
        ] {
            assert_eq!(parse_paste_slot_arg(&bad), PasteSlotCliArg::Invalid);
        }

        // Option values after `--` or consumed by `--data-dir` must never trigger `--paste-slot`.
        let after_terminator = vec![
            "clipboardx".to_owned(),
            "--".to_owned(),
            "--paste-slot".to_owned(),
            "2".to_owned(),
        ];
        assert_eq!(
            parse_paste_slot_arg(&after_terminator),
            PasteSlotCliArg::NotProvided
        );
        let as_data_dir_value = vec![
            "clipboardx".to_owned(),
            "--data-dir".to_owned(),
            "--paste-slot=2".to_owned(),
        ];
        assert_eq!(
            parse_paste_slot_arg(&as_data_dir_value),
            PasteSlotCliArg::NotProvided
        );
    }
}
