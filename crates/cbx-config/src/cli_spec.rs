//! Declarative Single Source of Truth (SSOT) for ClipboardX command-line flags, option arity,
//! `--help` rendering, and bilingual CLI documentation contracts.

/// How a command-line flag consumes subsequent `argv` tokens when encountered in option position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliValueArity {
    /// Standalone boolean switch consuming zero trailing tokens.
    None,
    /// Consumes the immediately following `argv` token as its value (unless passed inline via `=`).
    SingleValue,
    /// Terminates option parsing so all remaining trailing tokens are positional arguments.
    Terminator,
}

/// Canonical specification of a single ClipboardX CLI option.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CliOptionSpec {
    pub primary_flag: &'static str,
    pub aliases: &'static [&'static str],
    pub value_hint: Option<&'static str>,
    pub arity: CliValueArity,
    pub public_in_help_and_docs: bool,
    pub help_summary_en: &'static str,
    pub help_summary_zh: &'static str,
}

pub const HELP_CLI_FLAG: &str = "--help";
pub const VERSION_CLI_FLAG: &str = "--version";
pub const MINIMIZED_CLI_FLAG: &str = "--minimized";
pub const SILENT_CLI_FLAG: &str = "--silent";
pub const BACKGROUND_CLI_FLAG: &str = "--background";
pub const TOGGLE_CLI_FLAG: &str = "--toggle";
pub const PASTE_SLOT_CLI_FLAG: &str = "--paste-slot";
pub const OPEN_SETTINGS_CLI_FLAG: &str = "--open-settings";
pub const DIAGNOSE_CLI_FLAG: &str = "--diagnose";
pub const CHECK_UPDATE_ONCE_CLI_FLAG: &str = "--check-update-once";
pub const SYNC_WEBDAV_ONCE_CLI_FLAG: &str = "--sync-webdav-once";
pub const INSTALL_GNOME_EXTENSION_CLI_FLAG: &str = "--install-gnome-extension";
pub const DATA_DIR_CLI_FLAG: &str = "--data-dir";

pub const UI_WORKER_CLI_FLAG: &str = "--ui-worker";
pub const ISOLATED_SECRET_CLI_FLAG: &str = "--isolated-secret";
pub const SMOKE_TEST_CLI_FLAG: &str = "--smoke-test";
pub const DAEMON_SMOKE_CLI_FLAG: &str = "--daemon-smoke-test";
pub const START_MACOS_UPDATE_CLI_FLAG: &str = "--start-macos-update";
pub const INSTALL_MACOS_UPDATE_CLI_FLAG: &str = "--install-macos-update";

/// Exhaustive registry of every public and internal CLI option accepted by `clipboardx` and
/// `clipboardx-daemon`.
pub const ALL_CLI_OPTION_SPECS: &[CliOptionSpec] = &[
    CliOptionSpec {
        primary_flag: HELP_CLI_FLAG,
        aliases: &["-h"],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Print this command-line usage guide and exit",
        help_summary_zh: "打印用法并退出",
    },
    CliOptionSpec {
        primary_flag: VERSION_CLI_FLAG,
        aliases: &["-V"],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Print version information and exit",
        help_summary_zh: "打印版本并退出",
    },
    CliOptionSpec {
        primary_flag: MINIMIZED_CLI_FLAG,
        aliases: &[SILENT_CLI_FLAG, BACKGROUND_CLI_FLAG],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Start silently in the background without opening the main window",
        help_summary_zh: "静默在后台启动，不打开主窗口",
    },
    CliOptionSpec {
        primary_flag: TOGGLE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Toggle the main panel of an already-running instance",
        help_summary_zh: "切换已运行实例的主面板",
    },
    CliOptionSpec {
        primary_flag: PASTE_SLOT_CLI_FLAG,
        aliases: &[],
        value_hint: Some("<1-9>"),
        arity: CliValueArity::SingleValue,
        public_in_help_and_docs: true,
        help_summary_en: "Paste history slot 1-9 into the active window without opening UI",
        help_summary_zh: "不打开界面直接将第 1-9 条历史记录粘贴至当前活动窗口",
    },
    CliOptionSpec {
        primary_flag: OPEN_SETTINGS_CLI_FLAG,
        aliases: &[],
        value_hint: Some("<TAB>"),
        arity: CliValueArity::SingleValue,
        public_in_help_and_docs: true,
        help_summary_en: "Launch directly into the specified Settings tab",
        help_summary_zh: "启动后直接打开指定设置分页",
    },
    CliOptionSpec {
        primary_flag: DIAGNOSE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Print a privacy-redacted Markdown environment diagnostic report and exit",
        help_summary_zh: "输出脱敏后的 Markdown 环境诊断报告并退出",
    },
    CliOptionSpec {
        primary_flag: CHECK_UPDATE_ONCE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Run a single headless update check and exit",
        help_summary_zh: "执行一次无头更新检查并退出",
    },
    CliOptionSpec {
        primary_flag: SYNC_WEBDAV_ONCE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Run a single headless E2EE WebDAV sync pass and exit",
        help_summary_zh: "执行一次无头 E2EE WebDAV 同步并退出",
    },
    CliOptionSpec {
        primary_flag: INSTALL_GNOME_EXTENSION_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: true,
        help_summary_en: "Install/update the GNOME Shell Wayland companion bridge extension and exit",
        help_summary_zh: "安装或更新 GNOME Shell Wayland 伴生桥接扩展并退出",
    },
    CliOptionSpec {
        primary_flag: DATA_DIR_CLI_FLAG,
        aliases: &[],
        value_hint: Some("<PATH>"),
        arity: CliValueArity::SingleValue,
        public_in_help_and_docs: true,
        help_summary_en: "Override the active data directory (or set `CLIPBOARDX_DATA_DIR`)",
        help_summary_zh: "指定数据目录（也可以设置环境变量 `CLIPBOARDX_DATA_DIR`）",
    },
    // Internal worker, smoke-test, and self-updater handoff flags:
    CliOptionSpec {
        primary_flag: UI_WORKER_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: false,
        help_summary_en: "Spawned ephemeral GPUI UI worker mode",
        help_summary_zh: "双进程按需 GPUI 界面子进程模式",
    },
    CliOptionSpec {
        primary_flag: ISOLATED_SECRET_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: false,
        help_summary_en: "Use isolated local secret store for automated smoke tests",
        help_summary_zh: "在自动化烟雾测试中使用隔离本地密钥存储",
    },
    CliOptionSpec {
        primary_flag: SMOKE_TEST_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: false,
        help_summary_en: "Run automated GUI startup and allocator release smoke test",
        help_summary_zh: "运行自动化 GUI 启动与分配器内存释放烟雾测试",
    },
    CliOptionSpec {
        primary_flag: DAEMON_SMOKE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::None,
        public_in_help_and_docs: false,
        help_summary_en: "Run automated thin-daemon standby and worker-cycle smoke test",
        help_summary_zh: "运行薄守护进程待机与子进程循环烟雾测试",
    },
    CliOptionSpec {
        primary_flag: START_MACOS_UPDATE_CLI_FLAG,
        aliases: &[],
        value_hint: Some("<BUNDLE_PATH>"),
        arity: CliValueArity::SingleValue,
        public_in_help_and_docs: false,
        help_summary_en: "Internal macOS bundle updater handoff option",
        help_summary_zh: "内部 macOS 应用包更新交接参数",
    },
    CliOptionSpec {
        primary_flag: INSTALL_MACOS_UPDATE_CLI_FLAG,
        aliases: &[],
        value_hint: None,
        arity: CliValueArity::Terminator,
        public_in_help_and_docs: false,
        help_summary_en: "Internal macOS updater helper positional command",
        help_summary_zh: "内部 macOS 更新器辅助子命令",
    },
];

/// Returns all user-facing CLI options documented in `--help` and website CLI guides.
pub fn public_cli_option_specs() -> impl Iterator<Item = &'static CliOptionSpec> {
    ALL_CLI_OPTION_SPECS
        .iter()
        .filter(|spec| spec.public_in_help_and_docs)
}

/// Looks up a [`CliOptionSpec`] matching `flag` (either its `primary_flag` or one of `aliases`).
pub fn find_cli_option_spec(flag: &str) -> Option<&'static CliOptionSpec> {
    ALL_CLI_OPTION_SPECS
        .iter()
        .find(|spec| spec.primary_flag == flag || spec.aliases.contains(&flag))
}

/// Resolves the [`CliValueArity`] of an exact option token from [`ALL_CLI_OPTION_SPECS`].
pub fn cli_option_arity(arg: &str) -> CliValueArity {
    if arg == "--" {
        return CliValueArity::Terminator;
    }
    find_cli_option_spec(arg).map_or(CliValueArity::None, |spec| spec.arity)
}

/// Formats the canonical `--help` output directly from [`ALL_CLI_OPTION_SPECS`].
pub fn render_cli_help(bin_name: &str, version: &str) -> String {
    let mut out = format!(
        "ClipboardX {version} — Offline-first cross-platform clipboard manager & encrypted vault\n\
         \n\
         USAGE:\n\
         \x20   {bin_name} [OPTIONS]\n\
         \n\
         OPTIONS:\n"
    );

    for spec in public_cli_option_specs() {
        let short_alias = spec
            .aliases
            .iter()
            .copied()
            .find(|a| a.starts_with('-') && !a.starts_with("--"));
        let long_aliases: Vec<&str> = spec
            .aliases
            .iter()
            .copied()
            .filter(|a| a.starts_with("--"))
            .collect();

        let mut label = match short_alias {
            Some(short) => format!("    {short}, {}", spec.primary_flag),
            None => format!("        {}", spec.primary_flag),
        };
        if let Some(hint) = spec.value_hint {
            label.push(' ');
            label.push_str(hint);
        }

        if label.len() < 30 {
            while label.len() < 30 {
                label.push(' ');
            }
            out.push_str(&label);
            out.push_str(spec.help_summary_en);
            out.push('\n');
        } else {
            out.push_str(&label);
            out.push('\n');
            out.push_str("                              ");
            out.push_str(spec.help_summary_en);
            out.push('\n');
        }

        if !long_aliases.is_empty() {
            let alias_label = format!("        {}", long_aliases.join(", "));
            if alias_label.len() < 30 {
                let mut padded = alias_label;
                while padded.len() < 30 {
                    padded.push(' ');
                }
                out.push_str(&padded);
                out.push_str(&format!("Aliases for `{}`\n", spec.primary_flag));
            } else {
                out.push_str(&alias_label);
                out.push('\n');
                out.push_str(&format!(
                    "                              Aliases for `{}`\n",
                    spec.primary_flag
                ));
            }
        }
    }

    out.push_str(&format!(
        "\n\
         EXAMPLES:\n\
         \x20   # Autostart silently on standalone Wayland compositors (Niri / Hyprland / Sway):\n\
         \x20   {bin_name} --minimized\n\
         \x20   # Bind a compositor shortcut to paste the 1st history item directly:\n\
         \x20   {bin_name} --paste-slot 1"
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_spec_registry_has_unique_flags_and_renders_all_public_options() {
        let mut seen = std::collections::BTreeSet::new();
        for spec in ALL_CLI_OPTION_SPECS {
            assert!(
                seen.insert(spec.primary_flag),
                "duplicate primary CLI flag `{}`",
                spec.primary_flag
            );
            for &alias in spec.aliases {
                assert!(seen.insert(alias), "duplicate CLI alias `{alias}`");
            }
        }
        let help = render_cli_help("clipboardx", "0.8.20");
        for spec in public_cli_option_specs() {
            assert!(
                help.contains(spec.primary_flag),
                "help missing `{}`",
                spec.primary_flag
            );
            for &alias in spec.aliases {
                assert!(help.contains(alias), "help missing alias `{alias}`");
            }
            if let Some(hint) = spec.value_hint {
                assert!(help.contains(hint), "help missing value hint `{hint}`");
            }
        }
    }
}
