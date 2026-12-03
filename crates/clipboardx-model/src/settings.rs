use serde::{Deserialize, Serialize};

use crate::{LayoutSpec, ThemeId, ThemeMode};

/// Supported UI locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Locale {
    #[default]
    #[serde(rename = "zh-CN")]
    ZhCn,
    #[serde(rename = "en-US")]
    EnUs,
}

impl Locale {
    pub const fn code(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

/// Global hotkey activation mode (Toggle / Hold-to-Peek / Smart Hybrid).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyTriggerMode {
    /// Press < 260ms toggles persistent visibility; hold >= 260ms hides on key release.
    #[default]
    SmartHybrid,
    /// Stays visible only while holding the hotkey modifier, hides immediately on release.
    HoldToPeek,
    /// Press once to show, press again (or Esc) to hide.
    Toggle,
}

/// Default action when pressing Enter on a selected item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PasteActionMode {
    #[default]
    AutoPaste,
    CopyOnly,
}

/// Behavior when the floating panel loses focus to another desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowBlurBehavior {
    /// Collapse into the compact right-edge floating mini capsule (38x58) on blur.
    #[default]
    DockRightCapsule,
    /// Hide completely to the system tray whenever focus is lost.
    AutoHide,
}

/// Positioning strategy when the main floating panel is invoked via hotkey or tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowPopupPosition {
    /// Dock cleanly near the monitor's right edge without obstructing the central workspace.
    #[default]
    AutoEdge,
    /// Open near the active mouse cursor position, clamped safely inside the cursor monitor.
    FollowCursor,
    /// Restore the last manually dragged window coordinates across invocations (Ditto-style).
    RememberLast,
}

impl WindowPopupPosition {
    pub const ALL: &'static [Self] = &[Self::AutoEdge, Self::FollowCursor, Self::RememberLast];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::AutoEdge => "settings.general.popup_pos_edge",
            Self::FollowCursor => "settings.general.popup_pos_cursor",
            Self::RememberLast => "settings.general.popup_pos_remember",
        }
    }

    pub const fn desc_i18n_key(self) -> &'static str {
        match self {
            Self::AutoEdge => "settings.general.popup_pos_edge_sub",
            Self::FollowCursor => "settings.general.popup_pos_cursor_sub",
            Self::RememberLast => "settings.general.popup_pos_remember_sub",
        }
    }
}

/// Gesture that expands the docked `38x58` mini-capsule into the full floating panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapsuleExpandTrigger {
    /// Automatically expands when hovering the pointer over the mini-capsule (`default`).
    #[default]
    Hover,
    /// Plays a subtle liquid-glass spring highlight on hover and expands only on left-click.
    Click,
}

/// Unlock policy for the separate encrypted account vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VaultUnlockPolicy {
    /// Store the vault DEK in the OS keyring for passwordless local access.
    TrustedDeviceNoPrompt,
    /// Require master password or OS biometrics, cached for `vault_timeout_minutes`.
    #[default]
    PromptWithTimeout,
    /// Prompt once per application session.
    OncePerSession,
}

/// Release channel for background auto-update checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

/// Borderless settings window navigation sections (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Appearance,
    VaultPrivacy,
    StorageBackup,
    OcrPlugins,
    AboutUpdates,
}

impl SettingsTab {
    pub const ALL: &'static [Self] = &[
        Self::General,
        Self::Appearance,
        Self::VaultPrivacy,
        Self::StorageBackup,
        Self::OcrPlugins,
        Self::AboutUpdates,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::General => "settings.nav.general",
            Self::Appearance => "settings.nav.appearance",
            Self::VaultPrivacy => "settings.nav.vault_privacy",
            Self::StorageBackup => "settings.nav.storage_backup",
            Self::OcrPlugins => "settings.nav.ocr_plugins",
            Self::AboutUpdates => "settings.nav.about_updates",
        }
    }
}

/// Retention and size bounds for clipboard history pruning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionPolicy {
    pub max_days: u32,
    pub max_items: u32,
    pub max_item_bytes: u64,
}

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            max_days: 30,
            max_items: 2000,
            max_item_bytes: 20 * 1024 * 1024, // 20 MB
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_ui_scale_percent() -> u16 {
    AppConfig::UI_SCALE_DEFAULT
}

fn default_font_size_px() -> u16 {
    AppConfig::FONT_SIZE_DEFAULT
}

fn default_pin_opacity_percent() -> u8 {
    100
}

/// Persistent application configuration schema (SSOT).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub locale: Locale,
    pub toggle_hotkey: String,
    pub compact_hotkey: String,
    pub pause_hotkey: String,
    pub hotkey_trigger_mode: HotkeyTriggerMode,
    pub hold_threshold_ms: u64,
    pub paste_mode: PasteActionMode,
    #[serde(default)]
    pub blur_behavior: WindowBlurBehavior,
    #[serde(default)]
    pub popup_position: WindowPopupPosition,
    #[serde(default)]
    pub remembered_window_origin: Option<(i32, i32)>,
    #[serde(default = "default_true")]
    pub pin_double_click_close: bool,
    #[serde(default = "default_true")]
    pub pin_hide_panel_after_pin: bool,
    #[serde(default = "default_pin_opacity_percent")]
    pub pin_default_opacity_percent: u8,
    #[serde(default)]
    pub capsule_expand_trigger: CapsuleExpandTrigger,
    #[serde(default = "default_true")]
    pub auto_edge_snap: bool,
    pub launch_at_startup: bool,
    pub remember_compact_mode: bool,
    pub is_compact_mode: bool,
    pub smooth_collapse_animation: bool,
    #[serde(default = "default_true")]
    pub hide_favorites_in_all: bool,
    pub theme_mode: ThemeMode,
    pub dark_theme: ThemeId,
    pub light_theme: ThemeId,
    #[serde(default)]
    pub custom_surface_hex: Option<String>,
    #[serde(default)]
    pub custom_accent_hex: Option<String>,
    #[serde(default)]
    pub ui_font_family: Option<String>,
    #[serde(default)]
    pub mono_font_family: Option<String>,
    #[serde(default = "default_font_size_px")]
    pub font_size_px: u16,
    #[serde(default = "default_ui_scale_percent")]
    pub ui_scale_percent: u16,
    pub window_vibrancy: bool,
    pub vault_unlock_policy: VaultUnlockPolicy,
    pub vault_timeout_minutes: u32,
    pub ignore_confidential_clipboard: bool,
    pub restore_clipboard_after_autofill: bool,
    pub app_blacklist: Vec<String>,
    pub retention: RetentionPolicy,
    pub auto_ocr_native: bool,
    pub active_ocr_plugin: Option<String>,
    pub background_auto_update: bool,
    pub update_channel: UpdateChannel,
    #[serde(default)]
    pub ignored_update_version: Option<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let toggle_hotkey = if cfg!(target_os = "macos") {
            "Cmd+Shift+V".to_owned()
        } else {
            "Alt+V".to_owned()
        };

        Self {
            locale: Locale::ZhCn,
            toggle_hotkey,
            compact_hotkey: "Ctrl+\\".to_owned(),
            pause_hotkey: "Ctrl+Alt+P".to_owned(),
            hotkey_trigger_mode: HotkeyTriggerMode::SmartHybrid,
            hold_threshold_ms: 260,
            paste_mode: PasteActionMode::AutoPaste,
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
            popup_position: WindowPopupPosition::AutoEdge,
            remembered_window_origin: None,
            pin_double_click_close: true,
            pin_hide_panel_after_pin: true,
            pin_default_opacity_percent: 100,
            capsule_expand_trigger: CapsuleExpandTrigger::Hover,
            auto_edge_snap: true,
            launch_at_startup: false,
            remember_compact_mode: true,
            is_compact_mode: false,
            smooth_collapse_animation: true,
            hide_favorites_in_all: true,
            theme_mode: ThemeMode::System,
            dark_theme: ThemeId::ZedOneDark,
            light_theme: ThemeId::MinimalLight,
            custom_surface_hex: None,
            custom_accent_hex: None,
            ui_font_family: None,
            mono_font_family: None,
            font_size_px: Self::FONT_SIZE_DEFAULT,
            ui_scale_percent: Self::UI_SCALE_DEFAULT,
            window_vibrancy: false,
            vault_unlock_policy: VaultUnlockPolicy::PromptWithTimeout,
            vault_timeout_minutes: 10,
            ignore_confidential_clipboard: true,
            restore_clipboard_after_autofill: true,
            app_blacklist: vec![
                "1Password".to_owned(),
                "Bitwarden".to_owned(),
                "KeePassXC".to_owned(),
                "Enpass".to_owned(),
                "Keychain Access".to_owned(),
            ],
            retention: RetentionPolicy::default(),
            auto_ocr_native: true,
            active_ocr_plugin: None,
            background_auto_update: true,
            update_channel: UpdateChannel::Stable,
            ignored_update_version: None,
        }
    }
}

impl AppConfig {
    /// Default primary UI font family when no custom UI font is selected.
    pub const DEFAULT_UI_FONT_FAMILY: &'static str = "Noto Sans SC";
    /// Default embedded monospace font family when no custom code font is selected.
    pub const DEFAULT_MONO_FONT_FAMILY: &'static str = "Fira Code";

    /// Minimum customizable base font size in logical pixels (`10px`).
    pub const FONT_SIZE_MIN: u16 = 10;
    /// Default base font size in logical pixels (`12px`, matching pixel spec).
    pub const FONT_SIZE_DEFAULT: u16 = 12;
    /// Maximum customizable base font size in logical pixels (`20px`).
    pub const FONT_SIZE_MAX: u16 = 20;
    /// Fine step increment for `-` / `+` font size buttons (`1px`).
    pub const FONT_SIZE_STEP: u16 = 1;

    /// Minimum customizable global UI scale percentage (`90%`).
    pub const UI_SCALE_MIN: u16 = 90;
    /// Default global UI scale percentage (`100%`).
    pub const UI_SCALE_DEFAULT: u16 = 100;
    /// Maximum customizable global UI scale percentage (`150%`).
    pub const UI_SCALE_MAX: u16 = 150;
    /// Fine step increment for `-` / `+` buttons (`5%`).
    pub const UI_SCALE_STEP: u16 = 5;

    /// Effective UI font family, falling back to `DEFAULT_UI_FONT_FAMILY` when unset or blank.
    pub fn resolved_ui_font_family(&self) -> &str {
        self.ui_font_family
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(Self::DEFAULT_UI_FONT_FAMILY)
    }

    /// Effective monospace font family, falling back to `DEFAULT_MONO_FONT_FAMILY` when unset or blank.
    pub fn resolved_mono_font_family(&self) -> &str {
        self.mono_font_family
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(Self::DEFAULT_MONO_FONT_FAMILY)
    }

    /// Returns the active base font size clamped to `[10, 20]`.
    pub const fn normalized_font_size_px(&self) -> u16 {
        if self.font_size_px < Self::FONT_SIZE_MIN {
            Self::FONT_SIZE_MIN
        } else if self.font_size_px > Self::FONT_SIZE_MAX {
            Self::FONT_SIZE_MAX
        } else {
            self.font_size_px
        }
    }

    /// Independent text scale multiplier relative to the `12px` baseline (`0.833..=1.667`).
    pub fn font_scale_factor(&self) -> f32 {
        f32::from(self.normalized_font_size_px()) / f32::from(Self::FONT_SIZE_DEFAULT)
    }

    /// Combined typography multiplier stacking global UI scale and base font size.
    pub fn text_scale_factor(&self) -> f32 {
        self.ui_scale_factor() * self.font_scale_factor()
    }

    /// Scales a base font size or line height by `text_scale_factor`, rounded to `0.5px`.
    pub fn scale_text_px(&self, base: f32) -> f32 {
        ((base * self.text_scale_factor()) * 2.0).round() / 2.0
    }

    /// Steps the base font size safely within `[10, 20]`.
    pub fn step_font_size(current: u16, delta: i16) -> u16 {
        let next = i32::from(current) + i32::from(delta);
        next.clamp(
            i32::from(Self::FONT_SIZE_MIN),
            i32::from(Self::FONT_SIZE_MAX),
        ) as u16
    }

    /// Returns the active global UI scale percentage clamped to `[90, 150]`.
    pub const fn normalized_ui_scale_percent(&self) -> u16 {
        if self.ui_scale_percent < Self::UI_SCALE_MIN {
            Self::UI_SCALE_MIN
        } else if self.ui_scale_percent > Self::UI_SCALE_MAX {
            Self::UI_SCALE_MAX
        } else {
            self.ui_scale_percent
        }
    }

    /// Global proportional UI scale multiplier (`0.90` ..= `1.50`).
    pub fn ui_scale_factor(&self) -> f32 {
        f32::from(self.normalized_ui_scale_percent()) / 100.0
    }

    /// Scales a base logical pixel value proportionally with `ui_scale_factor`, rounded to `0.5px`.
    pub fn scale_px(&self, base: f32) -> f32 {
        ((base * self.ui_scale_factor()) * 2.0).round() / 2.0
    }

    /// Scaled dual-pane logical window width (e.g. `680px` at 100%, `850px` at 125%).
    pub fn scaled_dual_width(&self) -> f32 {
        (LayoutSpec::WINDOW_DUAL_WIDTH * self.ui_scale_factor()).round()
    }

    /// Scaled slim single-column logical window width (e.g. `328px` at 100%, `410px` at 125%).
    pub fn scaled_slim_width(&self) -> f32 {
        (LayoutSpec::WINDOW_SLIM_WIDTH * self.ui_scale_factor()).round()
    }

    /// Scaled default logical window height (e.g. `420px` at 100%, `525px` at 125%).
    pub fn scaled_window_height(&self) -> f32 {
        (LayoutSpec::WINDOW_HEIGHT * self.ui_scale_factor()).round()
    }

    /// Scaled left list column width in dual-pane mode.
    pub fn scaled_left_list_width(&self) -> f32 {
        (LayoutSpec::LEFT_LIST_WIDTH * self.ui_scale_factor()).round()
    }

    /// Scaled settings sidebar navigation width.
    pub fn scaled_settings_nav_width(&self) -> f32 {
        (LayoutSpec::SETTINGS_NAV_WIDTH * self.ui_scale_factor()).round()
    }

    /// Effective list row height scaling cleanly with both `ui_scale_percent` and `font_size_px`
    /// so enlarged titles and subtitles never clip vertically.
    /// At `100%` scale and `12px` default font size this equals `LayoutSpec::LIST_ROW_HEIGHT` (`40px`).
    pub fn scaled_list_row_height(&self) -> f32 {
        let ui = self.ui_scale_factor();
        let font = self.font_scale_factor();
        let text_driven = ((28.5 * font + 11.5) * ui).round();
        text_driven.max((36.0 * ui).round())
    }

    /// Effective list row stride (row height + vertical gap).
    pub fn scaled_list_row_stride(&self) -> f32 {
        self.scaled_list_row_height() + (4.0 * self.ui_scale_factor()).round().max(3.0)
    }

    /// Steps the UI scale percentage safely within `[90, 150]`.
    pub fn step_ui_scale(current: u16, delta: i16) -> u16 {
        let next = i32::from(current) + i32::from(delta);
        next.clamp(i32::from(Self::UI_SCALE_MIN), i32::from(Self::UI_SCALE_MAX)) as u16
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_safe() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.retention.max_days, 30);
        assert_eq!(cfg.retention.max_items, 2000);
        assert!(cfg.ignore_confidential_clipboard);
        assert!(cfg.restore_clipboard_after_autofill);
        assert!(!cfg.window_vibrancy);
        assert_eq!(cfg.ui_scale_percent, 100);
        assert_eq!(cfg.font_size_px, AppConfig::FONT_SIZE_DEFAULT);
        assert!(cfg.ui_font_family.is_none());
        assert!(cfg.mono_font_family.is_none());
        assert_eq!(
            cfg.resolved_ui_font_family(),
            AppConfig::DEFAULT_UI_FONT_FAMILY
        );
        assert_eq!(
            cfg.resolved_mono_font_family(),
            AppConfig::DEFAULT_MONO_FONT_FAMILY
        );
        assert_eq!(cfg.scaled_list_row_height(), LayoutSpec::LIST_ROW_HEIGHT);
        assert!(cfg.custom_surface_hex.is_none());
        assert!(cfg.custom_accent_hex.is_none());
    }

    #[test]
    fn font_settings_clamp_fallback_and_scale_row_height() {
        let mut cfg = AppConfig {
            ui_font_family: Some("  Microsoft YaHei UI  ".to_owned()),
            mono_font_family: Some("   ".to_owned()),
            font_size_px: 16,
            ui_scale_percent: 125,
            ..Default::default()
        };
        assert_eq!(cfg.resolved_ui_font_family(), "Microsoft YaHei UI");
        assert_eq!(
            cfg.resolved_mono_font_family(),
            AppConfig::DEFAULT_MONO_FONT_FAMILY
        );
        assert_eq!(cfg.normalized_font_size_px(), 16);
        assert!((cfg.text_scale_factor() - (1.25 * (16.0 / 12.0))).abs() < 1e-5);
        assert_eq!(cfg.scale_text_px(12.0), 20.0);

        cfg.ui_scale_percent = 100;
        let h10 = AppConfig {
            font_size_px: 10,
            ..Default::default()
        }
        .scaled_list_row_height();
        let h12 = AppConfig {
            font_size_px: 12,
            ..Default::default()
        }
        .scaled_list_row_height();
        let h16 = AppConfig {
            font_size_px: 16,
            ..Default::default()
        }
        .scaled_list_row_height();
        let h20 = AppConfig {
            font_size_px: 20,
            ..Default::default()
        }
        .scaled_list_row_height();
        assert_eq!(h12, 40.0);
        assert!(h10 < h12 && h12 < h16 && h16 < h20);

        cfg.font_size_px = 4;
        assert_eq!(cfg.normalized_font_size_px(), AppConfig::FONT_SIZE_MIN);
        cfg.font_size_px = 48;
        assert_eq!(cfg.normalized_font_size_px(), AppConfig::FONT_SIZE_MAX);
        assert_eq!(AppConfig::step_font_size(12, 1), 13);
        assert_eq!(AppConfig::step_font_size(20, 1), 20);
        assert_eq!(AppConfig::step_font_size(10, -1), 10);
    }

    #[test]
    fn ui_scale_clamps_and_scales_window_geometry_proportionally() {
        let mut cfg = AppConfig {
            ui_scale_percent: 125,
            ..Default::default()
        };
        assert_eq!(cfg.scaled_dual_width(), 850.0);
        assert_eq!(cfg.scaled_slim_width(), 410.0);
        assert_eq!(cfg.scaled_window_height(), 525.0);
        assert_eq!(cfg.scaled_list_row_height(), 50.0);

        cfg.ui_scale_percent = 40;
        assert_eq!(cfg.normalized_ui_scale_percent(), AppConfig::UI_SCALE_MIN);
        cfg.ui_scale_percent = 300;
        assert_eq!(cfg.normalized_ui_scale_percent(), AppConfig::UI_SCALE_MAX);
        assert_eq!(AppConfig::step_ui_scale(100, 5), 105);
        assert_eq!(AppConfig::step_ui_scale(150, 5), 150);
        assert_eq!(AppConfig::step_ui_scale(90, -5), 90);
    }
}
