//! Data-driven external application compatibility rules (`QuirkEngine`) covering terminal paste
//! chords, remote-desktop/VM modifier timing, focus bounce before paste, and Office/design-app
//! clipboard read backoff, with Fail-Closed `quirks.override.toml` local hot-patching.

use std::fs;
use std::path::Path;

use cbx_model::OsKind;
use serde::{Deserialize, Serialize};

use crate::PasteShortcut;

const MAX_OVERRIDE_FILE_BYTES: u64 = 64 * 1024;
const MAX_QUIRK_WAIT_MS: u64 = 1_000;

/// Built-in terminal emulators that treat `Ctrl+V` as a control character and require
/// `Ctrl+Shift+V` on Windows and Linux (Windows Terminal is intentionally excluded).
pub const BUILTIN_CTRL_SHIFT_V_TERMINALS: &[&str] = &[
    "alacritty",
    "kitty",
    "wezterm",
    "wezterm-gui",
    "konsole",
    "gnome-terminal",
    "gnome-terminal-server",
    "foot",
    "footclient",
    "ghostty",
    "tilix",
    "terminator",
    "xfce4-terminal",
    "urxvt",
    "rxvt",
    "rxvt-unicode",
    "xterm",
    "st",
    "mintty",
    "sakura",
    "guake",
    "tilda",
    "yakuake",
    "lxterminal",
    "mate-terminal",
    "qterminal",
    "roxterm",
    "hyper",
    "tabby",
    "rio",
    "contour",
    "org.gnome.terminal",
    "org.gnome.console",
    "org.kde.konsole",
    "com.mitchellh.ghostty",
    "org.wezfurlong.wezterm",
    "io.alacritty.alacritty",
];

const BUILTIN_REMOTE_DESKTOP_APPS: &[&str] = &[
    "mstsc",
    "msrdc",
    "windowsapp",
    "microsoft remote desktop",
    "vmware",
    "vmware-vmx",
    "virtualbox",
    "virtualboxvm",
    "parallels",
    "prl_client_app",
    "parsec",
    "moonlight",
    "rustdesk",
    "anydesk",
    "teamviewer",
    "remmina",
];

const BUILTIN_FOCUS_BOUNCE_APPS: &[&str] = &["chrome-remote-desktop", "netbeans"];

const BUILTIN_DEFERRED_READ_APPS: &[&str] = &[
    "winword",
    "excel",
    "powerpnt",
    "wps",
    "et",
    "wpp",
    "microsoft word",
    "microsoft excel",
    "microsoft powerpoint",
    "photoshop",
    "illustrator",
    "figma",
    "blender",
    "acad",
];

/// OS filter for a [`QuirkRule`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuirkOsFilter {
    #[default]
    Any,
    Windows,
    MacOs,
    Linux,
    WindowsOrLinux,
}

impl QuirkOsFilter {
    pub const fn matches(self, os: OsKind) -> bool {
        match self {
            Self::Any => true,
            Self::Windows => matches!(os, OsKind::Windows),
            Self::MacOs => matches!(os, OsKind::MacOs),
            Self::Linux => matches!(os, OsKind::Linux),
            Self::WindowsOrLinux => matches!(os, OsKind::Windows | OsKind::Linux),
        }
    }
}

/// Strongly typed, side-effect-safe quirk action (zero shell or arbitrary command execution).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QuirkAction {
    /// Override the paste shortcut chord (`PrimaryV` or `CtrlShiftV`).
    PasteShortcut {
        #[serde(default)]
        ctrl_shift_v: bool,
    },
    /// Add extra milliseconds after modifier keys release before injecting paste (RDP/VM).
    ExtraModifierWaitMs { ms: u64 },
    /// Bounce focus briefly before pasting so remote desktop clients flush clipboard sync.
    FocusBounceBeforePaste,
    /// Delay clipboard snapshot reading to avoid stalling Office/WPS/design-tool deferred rendering.
    ClipboardReadBackoffMs { ms: u64 },
}

/// Single external-application compatibility rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuirkRule {
    pub id: String,
    pub apps: Vec<String>,
    #[serde(default)]
    pub os: QuirkOsFilter,
    pub action: QuirkAction,
    #[serde(default)]
    pub disabled: bool,
}

/// Resolved execution plan for a specific `(OsKind, app_name)` target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QuirkPlan {
    pub paste_shortcut: Option<PasteShortcut>,
    pub extra_modifier_wait_ms: u64,
    pub focus_bounce_before_paste: bool,
    pub clipboard_read_backoff_ms: u64,
}

#[derive(Debug, Deserialize)]
struct QuirkOverrideFile {
    #[serde(default)]
    rules: Vec<QuirkRule>,
}

/// Normalizes a window-class / executable identifier to its bare lowercase stem.
///
/// Converges to an idempotent fixed point (`normalize(normalize(x)) == normalize(x)`)
/// regardless of path separators, inner quotes, whitespace, or stacked executable suffixes.
pub fn normalize_quirk_app_id(raw: &str) -> String {
    let leaf = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut stem = leaf
        .trim_matches(|c: char| c.is_whitespace() || c == '"')
        .to_ascii_lowercase();
    loop {
        let mut changed = false;
        for suffix in [".exe", ".bin", ".appimage", ".app", ".desktop"] {
            if let Some(stripped) = stem.strip_suffix(suffix) {
                stem = stripped
                    .trim_matches(|c: char| c.is_whitespace() || c == '"')
                    .to_owned();
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }
    stem
}

/// Validates POSIX permission bits for `quirks.override.toml`: rejects group/world access (`0o077`).
pub const fn is_safe_posix_override_mode(mode: u32) -> bool {
    (mode & 0o077) == 0
}

fn rule_matches_app(rule: &QuirkRule, normalized_app: &str) -> bool {
    if normalized_app.is_empty() {
        return false;
    }
    let rdns_tail = normalized_app.rsplit('.').next();
    rule.apps.iter().any(|pattern| {
        let p = normalize_quirk_app_id(pattern);
        !p.is_empty() && (p == normalized_app || rdns_tail == Some(p.as_str()))
    })
}

/// Evaluates built-in and optional user-override external software compatibility rules.
#[derive(Debug, Clone)]
pub struct QuirkEngine {
    rules: Vec<QuirkRule>,
}

impl Default for QuirkEngine {
    fn default() -> Self {
        Self::builtin()
    }
}

impl QuirkEngine {
    /// Constructs the built-in compatibility rule set derived from desktop clipboard issues.
    pub fn builtin() -> Self {
        Self {
            rules: vec![
                QuirkRule {
                    id: "builtin.terminals.ctrl_shift_v".to_owned(),
                    apps: BUILTIN_CTRL_SHIFT_V_TERMINALS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    os: QuirkOsFilter::WindowsOrLinux,
                    action: QuirkAction::PasteShortcut { ctrl_shift_v: true },
                    disabled: false,
                },
                QuirkRule {
                    id: "builtin.remote_desktop.modifier_wait".to_owned(),
                    apps: BUILTIN_REMOTE_DESKTOP_APPS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    os: QuirkOsFilter::Any,
                    action: QuirkAction::ExtraModifierWaitMs { ms: 45 },
                    disabled: false,
                },
                QuirkRule {
                    id: "builtin.remote_desktop.focus_bounce".to_owned(),
                    apps: BUILTIN_FOCUS_BOUNCE_APPS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    os: QuirkOsFilter::Any,
                    action: QuirkAction::FocusBounceBeforePaste,
                    disabled: false,
                },
                QuirkRule {
                    id: "builtin.deferred_render.read_backoff".to_owned(),
                    apps: BUILTIN_DEFERRED_READ_APPS
                        .iter()
                        .map(|s| (*s).to_owned())
                        .collect(),
                    os: QuirkOsFilter::Any,
                    action: QuirkAction::ClipboardReadBackoffMs { ms: 120 },
                    disabled: false,
                },
            ],
        }
    }

    /// Merges TOML override rules (matching by `id` to replace or disable, or appending new rules).
    /// Returns `Err` on invalid TOML so callers can apply Fail-Closed fallback.
    pub fn with_override_toml(mut self, raw_toml: &str) -> Result<Self, String> {
        let parsed: QuirkOverrideFile =
            toml::from_str(raw_toml).map_err(|e| format!("parse quirks override TOML: {e}"))?;
        for mut incoming in parsed.rules {
            let trimmed_id = incoming.id.trim().to_owned();
            if trimmed_id.is_empty() {
                continue;
            }
            incoming.id = trimmed_id;
            if !incoming.disabled
                && incoming
                    .apps
                    .iter()
                    .all(|a| normalize_quirk_app_id(a).is_empty())
            {
                continue;
            }
            if let Some(existing) = self.rules.iter_mut().find(|r| r.id == incoming.id) {
                *existing = incoming;
            } else {
                self.rules.push(incoming);
            }
        }
        Ok(self)
    }

    /// Loads `<path>` (`quirks.override.toml`) in Fail-Closed mode: missing, oversized,
    /// world/group-accessible (POSIX), or malformed files are ignored cleanly.
    pub fn with_override_file(self, path: &Path) -> Self {
        let Ok(meta) = fs::metadata(path) else {
            return self;
        };
        if !meta.is_file() || meta.len() > MAX_OVERRIDE_FILE_BYTES {
            return self;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if !is_safe_posix_override_mode(meta.permissions().mode()) {
                return self;
            }
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return self;
        };
        match self.clone().with_override_toml(&raw) {
            Ok(merged) => merged,
            Err(_) => self,
        }
    }

    /// Evaluates all enabled rules matching `(os, app_name)` into a bounded [`QuirkPlan`].
    pub fn evaluate(&self, os: OsKind, app_name: &str) -> QuirkPlan {
        let normalized = normalize_quirk_app_id(app_name);
        if normalized.is_empty() {
            return QuirkPlan::default();
        }
        let mut plan = QuirkPlan::default();
        for rule in &self.rules {
            if rule.disabled || !rule.os.matches(os) || !rule_matches_app(rule, &normalized) {
                continue;
            }
            match rule.action {
                QuirkAction::PasteShortcut { ctrl_shift_v } => {
                    plan.paste_shortcut = Some(if ctrl_shift_v {
                        PasteShortcut::CtrlShiftV
                    } else {
                        PasteShortcut::PrimaryV
                    });
                }
                QuirkAction::ExtraModifierWaitMs { ms } => {
                    plan.extra_modifier_wait_ms =
                        plan.extra_modifier_wait_ms.max(ms.min(MAX_QUIRK_WAIT_MS));
                }
                QuirkAction::FocusBounceBeforePaste => {
                    plan.focus_bounce_before_paste = true;
                }
                QuirkAction::ClipboardReadBackoffMs { ms } => {
                    plan.clipboard_read_backoff_ms = plan
                        .clipboard_read_backoff_ms
                        .max(ms.min(MAX_QUIRK_WAIT_MS));
                }
            }
        }
        plan
    }

    pub fn rules(&self) -> &[QuirkRule] {
        &self.rules
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn builtin_rules_cover_terminals_rdp_focus_bounce_and_office_wps() {
        let engine = QuirkEngine::builtin();

        assert_eq!(
            engine
                .evaluate(OsKind::Linux, "org.gnome.Terminal")
                .paste_shortcut,
            Some(PasteShortcut::CtrlShiftV)
        );
        assert_eq!(
            engine
                .evaluate(OsKind::Windows, r"C:\Tools\alacritty.EXE")
                .paste_shortcut,
            Some(PasteShortcut::CtrlShiftV)
        );
        assert_eq!(
            engine.evaluate(OsKind::MacOs, "alacritty").paste_shortcut,
            None
        );
        assert_eq!(
            engine
                .evaluate(OsKind::Windows, "WindowsTerminal.exe")
                .paste_shortcut,
            None
        );

        let rdp = engine.evaluate(OsKind::Windows, "mstsc.exe");
        assert!(rdp.extra_modifier_wait_ms >= 40);

        let crd = engine.evaluate(OsKind::MacOs, "chrome-remote-desktop");
        assert!(crd.focus_bounce_before_paste);

        let word = engine.evaluate(OsKind::Windows, "WINWORD.EXE");
        assert!(word.clipboard_read_backoff_ms >= 100);
        let wps = engine.evaluate(OsKind::Windows, "wps.exe");
        assert!(wps.clipboard_read_backoff_ms >= 100);
    }

    #[test]
    fn override_toml_replaces_disables_appends_and_fails_closed_on_invalid_input() {
        let toml_override = r#"
[[rules]]
id = "builtin.remote_desktop.modifier_wait"
apps = ["mstsc"]
os = "windows"
action = { kind = "extra_modifier_wait_ms", ms = 99999 }

[[rules]]
id = "custom.my_terminal"
apps = ["my-custom-term"]
os = "windows_or_linux"
action = { kind = "paste_shortcut", ctrl_shift_v = true }
"#;
        let merged = QuirkEngine::builtin().with_override_toml(toml_override);
        assert!(merged.is_ok());
        if let Ok(engine) = merged {
            assert_eq!(
                engine
                    .evaluate(OsKind::Windows, "mstsc.exe")
                    .extra_modifier_wait_ms,
                1_000
            );
            assert_eq!(
                engine
                    .evaluate(OsKind::Linux, "my-custom-term")
                    .paste_shortcut,
                Some(PasteShortcut::CtrlShiftV)
            );
        }

        assert!(
            QuirkEngine::builtin()
                .with_override_toml("[[rules]\n broken =")
                .is_err()
        );
    }

    #[test]
    fn posix_override_mode_rejects_group_or_world_bits() {
        assert!(is_safe_posix_override_mode(0o600));
        assert!(is_safe_posix_override_mode(0o400));
        assert!(!is_safe_posix_override_mode(0o644));
        assert!(!is_safe_posix_override_mode(0o660));
        assert!(!is_safe_posix_override_mode(0o666));
    }

    proptest! {
        #[test]
        fn normalize_quirk_app_id_is_idempotent_fixed_point(raw in ".*") {
            let once = normalize_quirk_app_id(&raw);
            let twice = normalize_quirk_app_id(&once);
            prop_assert_eq!(once, twice);
        }

        #[test]
        fn quirk_wait_durations_never_exceed_one_second_ceiling(
            wait_ms in 0u64..10_000_000u64,
            backoff_ms in 0u64..10_000_000u64,
        ) {
            let raw = format!(
                r#"
[[rules]]
id = "prop.wait"
apps = ["target-app"]
action = {{ kind = "extra_modifier_wait_ms", ms = {wait_ms} }}

[[rules]]
id = "prop.backoff"
apps = ["target-app"]
action = {{ kind = "clipboard_read_backoff_ms", ms = {backoff_ms} }}
"#
            );
            let engine = QuirkEngine::builtin()
                .with_override_toml(&raw)
                .map_err(TestCaseError::fail)?;
            let plan = engine.evaluate(OsKind::Windows, "target-app.exe");
            prop_assert!(plan.extra_modifier_wait_ms <= MAX_QUIRK_WAIT_MS);
            prop_assert!(plan.clipboard_read_backoff_ms <= MAX_QUIRK_WAIT_MS);
        }
    }
}
