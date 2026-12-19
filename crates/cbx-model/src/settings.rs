//! Persistent application configuration schema, retention policies, and proportional UI scaling.

use serde::{Deserialize, Serialize};

use crate::{
    AppPasteRule, LayoutSpec, MouseTriggerButton, OsKind, PlatformCapabilities,
    QuickPasteHotkeyPrefix, ThemeId, ThemeMode,
};

/// Supported UI locales.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyTriggerMode {
    #[default]
    SmartHybrid,
    HoldToPeek,
    Toggle,
}

/// Default action when pressing Enter on a selected item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PasteActionMode {
    #[default]
    AutoPaste,
    CopyOnly,
}

/// Discrete acoustic feedback cues emitted on clipboard capture or paste dispatch when opted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoundCue {
    CopyCaptured,
    PasteDispatched,
}

/// Behavior when the floating panel loses focus to another desktop window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowBlurBehavior {
    #[default]
    DockRightCapsule,
    AutoHide,
}

/// Positioning strategy when the main floating panel is invoked via hotkey or tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowPopupPosition {
    #[default]
    AutoEdge,
    FollowCursor,
    FollowCaret,
    RememberLast,
}

impl WindowPopupPosition {
    pub const ALL: &'static [Self] = &[
        Self::AutoEdge,
        Self::FollowCursor,
        Self::FollowCaret,
        Self::RememberLast,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::AutoEdge => "settings.general.popup_pos_edge",
            Self::FollowCursor => "settings.general.popup_pos_cursor",
            Self::FollowCaret => "settings.general.popup_pos_caret",
            Self::RememberLast => "settings.general.popup_pos_remember",
        }
    }

    pub const fn desc_i18n_key(self) -> &'static str {
        match self {
            Self::AutoEdge => "settings.general.popup_pos_edge_sub",
            Self::FollowCursor => "settings.general.popup_pos_cursor_sub",
            Self::FollowCaret => "settings.general.popup_pos_caret_sub",
            Self::RememberLast => "settings.general.popup_pos_remember_sub",
        }
    }
}

/// Gesture that expands the docked `38x58` mini-capsule into the full floating panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CapsuleExpandTrigger {
    #[default]
    Hover,
    Click,
}

/// Unlock policy for the separate encrypted account vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VaultUnlockPolicy {
    TrustedDeviceNoPrompt,
    #[default]
    PromptWithTimeout,
    OncePerSession,
}

/// Release channel for background auto-update checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Beta,
}

/// Preferred offline OCR recognition language strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OcrLanguageStrategy {
    #[default]
    MixedZhEn,
    ZhHans,
    EnUs,
    Auto,
}

impl OcrLanguageStrategy {
    pub const ALL: &'static [Self] = &[Self::MixedZhEn, Self::ZhHans, Self::EnUs, Self::Auto];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::MixedZhEn => "settings.ocr.lang_mixed",
            Self::ZhHans => "settings.ocr.lang_zh",
            Self::EnUs => "settings.ocr.lang_en",
            Self::Auto => "settings.ocr.lang_auto",
        }
    }

    /// Maps the user-selected language strategy into a canonical provider language hint string.
    pub const fn ocr_lang_hint(self) -> Option<&'static str> {
        match self {
            Self::MixedZhEn => Some("zh,en"),
            Self::ZhHans => Some("zh-Hans"),
            Self::EnUs => Some("en-US"),
            Self::Auto => None,
        }
    }
}

/// List row visual density mode across slim and dual-pane views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ListItemStyle {
    #[default]
    DefaultTwoLine,
    ClassicBadgeTwoLine,
    CompactSingleLine,
}

impl ListItemStyle {
    pub const ALL: &'static [Self] = &[
        Self::DefaultTwoLine,
        Self::ClassicBadgeTwoLine,
        Self::CompactSingleLine,
    ];

    pub const fn is_compact_single_line(self) -> bool {
        matches!(self, Self::CompactSingleLine)
    }

    pub const fn shows_leading_type_badge(self) -> bool {
        matches!(self, Self::ClassicBadgeTwoLine)
    }

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::DefaultTwoLine => "settings.appearance.row_style_two_line",
            Self::ClassicBadgeTwoLine => "settings.appearance.row_style_classic_badge",
            Self::CompactSingleLine => "settings.appearance.row_style_compact_single",
        }
    }
}

/// Nine-page borderless settings center navigation sections organized into three semantic groups.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum SettingsTab {
    #[default]
    GeneralPaste,
    WindowSticker,
    Hotkeys,
    AppearanceTheme,
    AccountVault,
    PrivacyFilter,
    StorageBackup,
    OcrPlugins,
    AboutUpdates,
}

impl SettingsTab {
    pub const GROUP_EXPERIENCE: &'static [Self] = &[
        Self::GeneralPaste,
        Self::WindowSticker,
        Self::Hotkeys,
        Self::AppearanceTheme,
    ];
    pub const GROUP_SECURITY: &'static [Self] = &[Self::AccountVault, Self::PrivacyFilter];
    pub const GROUP_SYSTEM: &'static [Self] =
        &[Self::StorageBackup, Self::OcrPlugins, Self::AboutUpdates];

    pub const GROUPS: &'static [&'static [Self]] = &[
        Self::GROUP_EXPERIENCE,
        Self::GROUP_SECURITY,
        Self::GROUP_SYSTEM,
    ];

    pub const ALL: &'static [Self] = &[
        Self::GeneralPaste,
        Self::WindowSticker,
        Self::Hotkeys,
        Self::AppearanceTheme,
        Self::AccountVault,
        Self::PrivacyFilter,
        Self::StorageBackup,
        Self::OcrPlugins,
        Self::AboutUpdates,
    ];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::GeneralPaste => "settings.nav.general_paste",
            Self::WindowSticker => "settings.nav.window_sticker",
            Self::Hotkeys => "settings.nav.hotkeys",
            Self::AppearanceTheme => "settings.nav.appearance",
            Self::AccountVault => "settings.nav.account_vault",
            Self::PrivacyFilter => "settings.nav.privacy_filter",
            Self::StorageBackup => "settings.nav.storage_backup",
            Self::OcrPlugins => "settings.nav.ocr_plugins",
            Self::AboutUpdates => "settings.nav.about_updates",
        }
    }

    pub const fn subtitle_i18n_key(self) -> &'static str {
        match self {
            Self::GeneralPaste => "settings.nav.general_paste_sub",
            Self::WindowSticker => "settings.nav.window_sticker_sub",
            Self::Hotkeys => "settings.nav.hotkeys_sub",
            Self::AppearanceTheme => "settings.nav.appearance_sub",
            Self::AccountVault => "settings.nav.account_vault_sub",
            Self::PrivacyFilter => "settings.nav.privacy_filter_sub",
            Self::StorageBackup => "settings.nav.storage_backup_sub",
            Self::OcrPlugins => "settings.nav.ocr_plugins_sub",
            Self::AboutUpdates => "settings.nav.about_updates_sub",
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
            max_item_bytes: 20 * 1024 * 1024,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_ui_scale_percent() -> u16 {
    AppConfig::UI_SCALE_DEFAULT
}

fn default_pin_opacity_percent() -> u8 {
    100
}

fn default_capsule_collapse_delay_ms() -> u64 {
    0
}

fn default_queue_paste_hotkey() -> String {
    "Ctrl+Shift+G".to_owned()
}

fn default_mouse_hold_threshold_ms() -> u64 {
    320
}

fn default_vault_timeout_minutes() -> u32 {
    10
}

fn default_hold_threshold_ms() -> u64 {
    AppConfig::DEFAULT_HOLD_THRESHOLD_MS
}

fn default_toggle_hotkey() -> String {
    "Alt+V".to_owned()
}

fn default_compact_hotkey() -> String {
    "Ctrl+\\".to_owned()
}

fn default_pause_hotkey() -> String {
    "Ctrl+Alt+P".to_owned()
}

fn default_dark_theme() -> ThemeId {
    ThemeId::ZedOneDark
}

fn default_light_theme() -> ThemeId {
    ThemeId::MinimalLight
}

/// Automatic background E2EE WebDAV synchronization cadence preset balancing cross-device
/// latency against battery usage and WebDAV provider rate limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebDavSyncCadence {
    /// Zero background timer: syncs only on explicit manual clicks or panel summon (when enabled).
    #[serde(alias = "balanced")]
    OnDemand,
    /// Smart low-power default: 5s PushOnly after copy, 5s summon pull cooldown, 10m 1-RTT fallback pull.
    #[default]
    PowerSaver,
    /// Realtime collaboration: 2s PushOnly after copy, 3s summon pull cooldown, 30s 1-RTT fallback pull.
    Realtime,
}

impl WebDavSyncCadence {
    pub const ALL: &'static [Self] = &[Self::OnDemand, Self::PowerSaver, Self::Realtime];

    /// Delay after a local clipboard mutation before executing a lightweight `PushOnly` upload.
    /// Returns `None` in [`Self::OnDemand`] mode so no background push timer is armed.
    pub const fn mutation_debounce_secs(self) -> Option<u64> {
        match self {
            Self::OnDemand => None,
            Self::PowerSaver => Some(5),
            Self::Realtime => Some(2),
        }
    }

    /// Periodic background 1-RTT pull interval when no local mutation occurred.
    /// Returns `None` in [`Self::OnDemand`] mode so the background worker sleeps with zero wakeups.
    pub const fn periodic_interval_secs(self) -> Option<u64> {
        match self {
            Self::OnDemand => None,
            Self::PowerSaver => Some(10 * 60),
            Self::Realtime => Some(30),
        }
    }

    /// Backoff delay after a failed background sync attempt (unless server supplies `Retry-After`).
    pub const fn retry_delay_secs(self) -> u64 {
        match self {
            Self::OnDemand => 60,
            Self::PowerSaver => 3 * 60,
            Self::Realtime => 30,
        }
    }

    /// Minimum cooldown between panel-summon triggered background pulls.
    pub const fn summon_pull_cooldown_secs(self) -> u64 {
        match self {
            Self::OnDemand => 5,
            Self::PowerSaver => 5,
            Self::Realtime => 3,
        }
    }

    /// Initial startup delay before the first background pull check, or `None` in [`Self::OnDemand`].
    pub const fn initial_delay_secs(self) -> Option<u64> {
        match self {
            Self::OnDemand => None,
            Self::PowerSaver => Some(15),
            Self::Realtime => Some(5),
        }
    }
}

fn default_webdav_remote_dir() -> String {
    "ClipboardX-Sync".to_owned()
}

/// Machine-local settings that are never exported into portable `.cbx` archives and never
/// overwritten by imported archives (local executable hooks, vault unlock policy, OCR plugin
/// selection, update channel state, and remote WebDAV sync endpoints).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalMachineConfig {
    pub external_editor_command: String,
    pub launch_at_startup: bool,
    pub vault_unlock_policy: VaultUnlockPolicy,
    #[serde(default = "default_vault_timeout_minutes")]
    pub vault_timeout_minutes: u32,
    pub active_ocr_plugin: Option<String>,
    #[serde(default = "default_true")]
    pub background_auto_update: bool,
    pub update_channel: UpdateChannel,
    pub ignored_update_version: Option<String>,
    pub webdav_sync_enabled: bool,
    pub webdav_sync_cadence: WebDavSyncCadence,
    #[serde(default = "default_true")]
    pub webdav_pull_on_summon: bool,
    pub webdav_endpoint_url: String,
    pub webdav_username: String,
    #[serde(default = "default_webdav_remote_dir")]
    pub webdav_remote_dir: String,
    pub sync_device_name: String,
}

impl Default for LocalMachineConfig {
    fn default() -> Self {
        Self {
            external_editor_command: String::new(),
            launch_at_startup: false,
            vault_unlock_policy: VaultUnlockPolicy::PromptWithTimeout,
            vault_timeout_minutes: default_vault_timeout_minutes(),
            active_ocr_plugin: None,
            background_auto_update: true,
            update_channel: UpdateChannel::Stable,
            ignored_update_version: None,
            webdav_sync_enabled: false,
            webdav_sync_cadence: WebDavSyncCadence::PowerSaver,
            webdav_pull_on_summon: true,
            webdav_endpoint_url: String::new(),
            webdav_username: String::new(),
            webdav_remote_dir: default_webdav_remote_dir(),
            sync_device_name: String::new(),
        }
    }
}

/// Transient per-machine window coordinates, resized dimensions, and compact-mode state
/// persisted independently in `window-state.toml` so dragging or resizing never rewrites
/// `config.toml` or leaks into portable `.cbx` archives.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowGeometryState {
    pub remembered_window_origin: Option<(i32, i32)>,
    pub remembered_capsule_origin: Option<(i32, i32)>,
    pub remembered_window_height: Option<f32>,
    pub remembered_slim_width: Option<f32>,
    pub remembered_dual_width: Option<f32>,
    pub hover_preview_height: Option<f32>,
    pub is_compact_mode: bool,
}

impl WindowGeometryState {
    /// Returns `true` when every remembered coordinate, dimension, and compact toggle is at its
    /// fresh-install default.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Normalizes invalid or obsolete pre-drawer dual-pane widths without overriding custom values.
    pub fn normalize_legacy_fields(&mut self) {
        if let Some(w) = self.remembered_dual_width
            && (!w.is_finite() || (w - 700.0).abs() <= 0.5)
        {
            self.remembered_dual_width = None;
        }
    }
}

/// Cross-machine portable user preferences safely bundled inside `.cbx` archives.
///
/// Table-serialized fields (`retention` and `app_paste_rules`) are placed at the end of the struct
/// so flat TOML serialization always emits all scalar keys before any `[table]` headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortablePreferences {
    pub locale: Locale,
    #[serde(default = "default_toggle_hotkey")]
    pub toggle_hotkey: String,
    #[serde(default = "default_compact_hotkey")]
    pub compact_hotkey: String,
    #[serde(default = "default_pause_hotkey")]
    pub pause_hotkey: String,
    #[serde(default = "default_queue_paste_hotkey")]
    pub queue_paste_hotkey: String,
    #[serde(default)]
    pub quick_paste_hotkey_prefix: QuickPasteHotkeyPrefix,
    pub hotkey_trigger_mode: HotkeyTriggerMode,
    #[serde(default = "default_hold_threshold_ms")]
    pub hold_threshold_ms: u64,
    pub mouse_trigger_button: MouseTriggerButton,
    #[serde(default = "default_mouse_hold_threshold_ms")]
    pub mouse_hold_threshold_ms: u64,
    pub paste_mode: PasteActionMode,
    pub paste_plain_text_by_default: bool,
    pub sound_on_copy: bool,
    pub sound_on_paste: bool,
    #[serde(default = "default_true")]
    pub dual_channel_image_paste: bool,
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    #[serde(default = "default_true")]
    pub hide_capsule_in_fullscreen: bool,
    #[serde(default = "default_true")]
    pub move_to_top_on_use: bool,
    pub blur_behavior: WindowBlurBehavior,
    pub popup_position: WindowPopupPosition,
    #[serde(default = "default_true")]
    pub pin_double_click_close: bool,
    #[serde(default = "default_true")]
    pub pin_hide_panel_after_pin: bool,
    #[serde(default = "default_pin_opacity_percent")]
    pub pin_default_opacity_percent: u8,
    pub capsule_expand_trigger: CapsuleExpandTrigger,
    #[serde(default = "default_capsule_collapse_delay_ms")]
    pub capsule_collapse_delay_ms: u64,
    #[serde(default = "default_true")]
    pub auto_edge_snap: bool,
    #[serde(default = "default_true")]
    pub remember_compact_mode: bool,
    #[serde(default = "default_true")]
    pub smooth_collapse_animation: bool,
    #[serde(default = "default_true")]
    pub hide_favorites_in_all: bool,
    pub theme_mode: ThemeMode,
    #[serde(default = "default_dark_theme")]
    pub dark_theme: ThemeId,
    #[serde(default = "default_light_theme")]
    pub light_theme: ThemeId,
    pub custom_surface_hex: Option<String>,
    pub custom_accent_hex: Option<String>,
    pub list_item_style: ListItemStyle,
    #[serde(default = "default_ui_scale_percent")]
    pub ui_scale_percent: u16,
    pub window_vibrancy: bool,
    #[serde(default = "default_true")]
    pub ignore_confidential_clipboard: bool,
    pub hide_from_screen_capture: bool,
    #[serde(default = "default_true")]
    pub filter_sensitive_secrets: bool,
    #[serde(default = "default_true")]
    pub ignore_private_browsing: bool,
    pub ignored_window_titles: Vec<String>,
    pub ignore_regex_rules: Vec<String>,
    #[serde(default = "default_true")]
    pub restore_clipboard_after_autofill: bool,
    pub auto_expire_otp_seconds: u32,
    #[serde(default = "default_true")]
    pub mask_sensitive_preview: bool,
    #[serde(default = "default_true")]
    pub capture_file_manager_files: bool,
    pub app_blacklist: Vec<String>,
    #[serde(default = "default_true")]
    pub auto_ocr_native: bool,
    pub ocr_language_strategy: OcrLanguageStrategy,
    pub retention: RetentionPolicy,
    pub app_paste_rules: Vec<AppPasteRule>,
}

impl Default for PortablePreferences {
    fn default() -> Self {
        Self::default_for_os(OsKind::Windows)
    }
}

impl PortablePreferences {
    /// Returns the default portable preferences tailored to `os`.
    pub fn default_for_os(os: OsKind) -> Self {
        let toggle_hotkey = if os.is_macos() {
            "Cmd+Shift+V".to_owned()
        } else {
            default_toggle_hotkey()
        };
        let queue_paste_hotkey = if os.is_macos() {
            "Cmd+Shift+G".to_owned()
        } else {
            default_queue_paste_hotkey()
        };

        Self {
            locale: Locale::ZhCn,
            toggle_hotkey,
            compact_hotkey: default_compact_hotkey(),
            pause_hotkey: default_pause_hotkey(),
            queue_paste_hotkey,
            quick_paste_hotkey_prefix: QuickPasteHotkeyPrefix::Disabled,
            hotkey_trigger_mode: HotkeyTriggerMode::SmartHybrid,
            hold_threshold_ms: AppConfig::DEFAULT_HOLD_THRESHOLD_MS,
            mouse_trigger_button: MouseTriggerButton::Disabled,
            mouse_hold_threshold_ms: default_mouse_hold_threshold_ms(),
            paste_mode: PasteActionMode::AutoPaste,
            paste_plain_text_by_default: false,
            sound_on_copy: false,
            sound_on_paste: false,
            dual_channel_image_paste: true,
            show_tray_icon: true,
            hide_capsule_in_fullscreen: true,
            move_to_top_on_use: true,
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
            popup_position: WindowPopupPosition::AutoEdge,
            pin_double_click_close: true,
            pin_hide_panel_after_pin: true,
            pin_default_opacity_percent: 100,
            capsule_expand_trigger: CapsuleExpandTrigger::Hover,
            capsule_collapse_delay_ms: default_capsule_collapse_delay_ms(),
            auto_edge_snap: true,
            remember_compact_mode: true,
            smooth_collapse_animation: true,
            hide_favorites_in_all: true,
            theme_mode: ThemeMode::System,
            dark_theme: ThemeId::ZedOneDark,
            light_theme: ThemeId::MinimalLight,
            custom_surface_hex: None,
            custom_accent_hex: None,
            list_item_style: ListItemStyle::DefaultTwoLine,
            ui_scale_percent: AppConfig::UI_SCALE_DEFAULT,
            window_vibrancy: false,
            ignore_confidential_clipboard: true,
            hide_from_screen_capture: false,
            filter_sensitive_secrets: true,
            ignore_private_browsing: true,
            ignored_window_titles: Vec::new(),
            ignore_regex_rules: Vec::new(),
            restore_clipboard_after_autofill: true,
            auto_expire_otp_seconds: 0,
            mask_sensitive_preview: true,
            capture_file_manager_files: true,
            app_blacklist: Vec::new(),
            auto_ocr_native: true,
            ocr_language_strategy: OcrLanguageStrategy::MixedZhEn,
            retention: RetentionPolicy::default(),
            app_paste_rules: Vec::new(),
        }
    }

    /// Normalizes obsolete default thresholds loaded from legacy config files without overriding
    /// custom user settings.
    pub fn normalize_legacy_fields(&mut self) {
        if self.capsule_collapse_delay_ms == 300 {
            self.capsule_collapse_delay_ms = 0;
        }
        if self.hold_threshold_ms == AppConfig::LEGACY_HOLD_THRESHOLD_MS {
            self.hold_threshold_ms = AppConfig::DEFAULT_HOLD_THRESHOLD_MS;
        }
    }
}

/// Composite application configuration partitioned into machine-local settings, portable user
/// preferences, and transient window geometry state.
///
/// Uses flat serde layout for backward-compatible reading of existing `config.toml` files while
/// omitting `window` from `config.toml` serialization (persisted separately in `window-state.toml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    #[serde(flatten)]
    pub local: LocalMachineConfig,
    #[serde(flatten)]
    pub portable: PortablePreferences,
    #[serde(flatten, skip_serializing)]
    pub window: WindowGeometryState,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self::default_for_os(OsKind::Windows)
    }
}

impl AppConfig {
    pub const UI_SCALE_MIN: u16 = 90;
    pub const UI_SCALE_DEFAULT: u16 = 100;
    pub const UI_SCALE_MAX: u16 = 150;
    pub const UI_SCALE_STEP: u16 = 5;
    pub const UI_SCALE_PRESETS: &'static [u16] = &[100, 115, 125, 140];
    pub const CAPSULE_COLLAPSE_DELAY_PRESETS_MS: &'static [u64] = &[0, 650, 1000, 2000];
    pub const PIN_OPACITY_PRESETS: &'static [u8] = &[70, 85, 95, 100];
    pub const OTP_EXPIRE_PRESETS_SECS: &'static [u32] = &[0, 60, 180, 300];
    pub const WINDOW_HEIGHT_MIN: f32 = 340.0;
    pub const WINDOW_HEIGHT_MAX: f32 = 1400.0;
    pub const SLIM_WIDTH_MIN: f32 = LayoutSpec::WINDOW_SLIM_MIN_WIDTH;
    pub const SLIM_WIDTH_MAX: f32 = 640.0;
    pub const DUAL_WIDTH_MIN: f32 = LayoutSpec::WINDOW_DUAL_MIN_WIDTH;
    pub const DUAL_WIDTH_MAX: f32 = 1280.0;
    pub const HOVER_PREVIEW_HEIGHT_MIN: f32 = 80.0;
    pub const HOVER_PREVIEW_HEIGHT_MAX: f32 = 560.0;
    pub const DEFAULT_HOLD_THRESHOLD_MS: u64 = 500;
    pub const MAX_CAPTURED_FILE_LIST_ENTRIES: usize = 256;
    const LEGACY_HOLD_THRESHOLD_MS: u64 = 260;

    /// Returns the default configuration tailored to `os` without `target_os` conditional compilation.
    pub fn default_for_os(os: OsKind) -> Self {
        Self {
            local: LocalMachineConfig::default(),
            portable: PortablePreferences::default_for_os(os),
            window: WindowGeometryState::default(),
        }
    }

    /// Curated password-manager preset names available via the manual preset button in Settings.
    pub fn preset_password_manager_blacklist() -> Vec<String> {
        [
            "1Password",
            "Bitwarden",
            "KeePassXC",
            "KeePass",
            "Enpass",
            "Keychain Access",
            "Passwords",
            "LastPass",
            "Proton Pass",
            "Dashlane",
            "NordPass",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    /// Returns the default configuration matching the detected [`PlatformCapabilities`].
    pub fn default_for_capabilities(caps: &PlatformCapabilities) -> Self {
        let mut cfg = Self::default_for_os(caps.os_kind());
        if caps.primary_modifier_is_command {
            cfg.portable.toggle_hotkey = "Cmd+Shift+V".to_owned();
            cfg.portable.queue_paste_hotkey = "Cmd+Shift+G".to_owned();
        }
        cfg
    }

    pub const fn normalized_ui_scale_percent(&self) -> u16 {
        let raw = self.portable.ui_scale_percent;
        if raw < Self::UI_SCALE_MIN {
            Self::UI_SCALE_MIN
        } else if raw > Self::UI_SCALE_MAX {
            Self::UI_SCALE_MAX
        } else {
            raw
        }
    }

    pub fn ui_scale_factor(&self) -> f32 {
        f32::from(self.normalized_ui_scale_percent()) / 100.0
    }

    pub fn scale_px(&self, base: f32) -> f32 {
        ((base * self.ui_scale_factor()) * 2.0).round() / 2.0
    }

    pub fn scaled_dual_width(&self) -> f32 {
        (LayoutSpec::WINDOW_DUAL_WIDTH * self.ui_scale_factor()).round()
    }

    pub fn scaled_slim_width(&self) -> f32 {
        (LayoutSpec::WINDOW_SLIM_WIDTH * self.ui_scale_factor()).round()
    }

    pub fn scaled_window_height(&self) -> f32 {
        (LayoutSpec::WINDOW_HEIGHT * self.ui_scale_factor()).round()
    }

    pub fn clamp_window_height(height: f32) -> f32 {
        if height.is_finite() {
            height
                .round()
                .clamp(Self::WINDOW_HEIGHT_MIN, Self::WINDOW_HEIGHT_MAX)
        } else {
            LayoutSpec::WINDOW_HEIGHT
        }
    }

    pub fn clamp_hover_preview_height(height: f32) -> f32 {
        if height.is_finite() {
            height.round().clamp(
                Self::HOVER_PREVIEW_HEIGHT_MIN,
                Self::HOVER_PREVIEW_HEIGHT_MAX,
            )
        } else {
            240.0
        }
    }

    pub fn clamp_slim_width(width: f32) -> f32 {
        if width.is_finite() {
            width
                .round()
                .clamp(Self::SLIM_WIDTH_MIN, Self::SLIM_WIDTH_MAX)
        } else {
            LayoutSpec::WINDOW_SLIM_WIDTH
        }
    }

    pub fn clamp_dual_width(width: f32) -> f32 {
        if width.is_finite() {
            width
                .round()
                .clamp(Self::DUAL_WIDTH_MIN, Self::DUAL_WIDTH_MAX)
        } else {
            LayoutSpec::WINDOW_DUAL_WIDTH
        }
    }

    pub fn effective_slim_width(&self) -> f32 {
        match self.window.remembered_slim_width {
            Some(w) if w.is_finite() => Self::clamp_slim_width(w),
            _ => self.scaled_slim_width(),
        }
    }

    pub fn effective_dual_width(&self) -> f32 {
        let min_for_slim = self.effective_slim_width() + self.scale_px(340.0);
        let candidate = match self.window.remembered_dual_width {
            Some(w) if w.is_finite() && (w - 700.0).abs() > 0.5 => Self::clamp_dual_width(w),
            _ => self.scaled_dual_width(),
        };
        candidate
            .max(min_for_slim)
            .clamp(Self::DUAL_WIDTH_MIN, Self::DUAL_WIDTH_MAX)
    }

    pub fn effective_window_height(&self) -> f32 {
        match self.window.remembered_window_height {
            Some(h) if h.is_finite() => Self::clamp_window_height(h),
            _ => self.scaled_window_height(),
        }
    }

    /// Resolves the effective focus-loss behavior for `caps`, degrading `DockRightCapsule` to
    /// `AutoHide` on sessions (such as native Wayland) where client-driven screen-edge capsule
    /// docking is unsupported so idle panels tear down their GPU swapchain instead of retaining
    /// ~200 MB of Vulkan/Mesa surface memory without mutating `self.portable.blur_behavior`.
    pub const fn effective_blur_behavior(&self, caps: &PlatformCapabilities) -> WindowBlurBehavior {
        if caps.edge_capsule_docking {
            self.portable.blur_behavior
        } else {
            WindowBlurBehavior::AutoHide
        }
    }

    /// Normalizes legacy configuration fields loaded from disk without overriding custom values.
    pub fn normalize_legacy_fields(&mut self) {
        self.portable.normalize_legacy_fields();
        self.window.normalize_legacy_fields();
    }

    /// Computes the left list column logical width so that the left column in dual-pane mode
    /// has the exact same inner width as the single-column slim mode (`slim_width - 2 * pad_x`).
    pub fn effective_left_column_width(&self) -> f32 {
        let pad_x = self.scale_px(10.0);
        (self.effective_slim_width() - pad_x * 2.0)
            .round()
            .max(self.scale_px(240.0))
    }

    pub fn scaled_left_list_width(&self) -> f32 {
        self.effective_left_column_width()
    }

    pub fn scaled_vault_left_list_width(&self) -> f32 {
        self.effective_left_column_width()
    }

    pub fn scaled_settings_nav_width(&self) -> f32 {
        (LayoutSpec::SETTINGS_NAV_WIDTH * self.ui_scale_factor()).round()
    }

    /// Computes a damped logical list row height so that `UiScale >= 115%` scales text and badges
    /// legibly while keeping vertical inter-row whitespace locked to the comfortable `100%` baseline.
    pub fn compute_damped_row_height(
        base_height: f32,
        text_core_height: f32,
        ui_scale: f32,
    ) -> f32 {
        let s = ui_scale.clamp(0.5, 2.0);
        if s <= 1.001 {
            return (base_height * s).round();
        }
        let core = text_core_height.clamp(12.0, base_height);
        let chrome = (base_height - core).max(0.0);
        (core * s + chrome).round()
    }

    /// Computes a damped logical inter-row gap so `UiScale >= 115%` keeps the same crisp
    /// inter-row spacing as `100%` scale.
    pub fn compute_damped_row_gap(base_gap: f32, ui_scale: f32) -> f32 {
        let s = ui_scale.clamp(0.5, 2.0);
        if s <= 1.001 {
            ((base_gap * s) * 2.0).round() / 2.0
        } else {
            base_gap
        }
    }

    /// Computes the exact logical row height for a list view whose two-line base height is
    /// `two_line_base`, switching seamlessly to `31.0` when `CompactSingleLine` is active.
    ///
    /// Serves as the single source of truth shared between row rendering and virtual scroll hit-testing.
    pub fn scaled_list_row_height_for(&self, two_line_base: f32) -> f32 {
        let (base, core) = match self.portable.list_item_style {
            ListItemStyle::DefaultTwoLine | ListItemStyle::ClassicBadgeTwoLine => {
                (two_line_base, 30.0)
            }
            ListItemStyle::CompactSingleLine => (LayoutSpec::LIST_ROW_COMPACT_SINGLE_HEIGHT, 17.0),
        };
        Self::compute_damped_row_height(base, core, self.ui_scale_factor())
    }

    /// Computes the exact logical row gap for a list view whose two-line base gap is `two_line_gap`.
    pub fn scaled_list_row_gap_for(&self, two_line_gap: f32) -> f32 {
        let base_gap = match self.portable.list_item_style {
            ListItemStyle::DefaultTwoLine | ListItemStyle::ClassicBadgeTwoLine => two_line_gap,
            ListItemStyle::CompactSingleLine => LayoutSpec::LIST_ROW_COMPACT_GAP,
        };
        Self::compute_damped_row_gap(base_gap, self.ui_scale_factor())
    }

    /// Computes the exact virtualized row stride (`row_height + row_gap`) guaranteed to match
    /// [`Self::scaled_list_row_height_for`] + [`Self::scaled_list_row_gap_for`].
    pub fn scaled_list_row_stride_for(&self, two_line_base: f32, two_line_gap: f32) -> f32 {
        self.scaled_list_row_height_for(two_line_base) + self.scaled_list_row_gap_for(two_line_gap)
    }

    pub fn scaled_list_row_height(&self) -> f32 {
        self.scaled_list_row_height_for(LayoutSpec::LIST_ROW_HEIGHT)
    }

    pub fn scaled_list_row_stride(&self) -> f32 {
        self.scaled_list_row_stride_for(LayoutSpec::LIST_ROW_HEIGHT, LayoutSpec::LIST_ROW_GAP)
    }

    pub fn step_ui_scale(current: u16, delta: i16) -> u16 {
        let next = i32::from(current) + i32::from(delta);
        next.clamp(i32::from(Self::UI_SCALE_MIN), i32::from(Self::UI_SCALE_MAX)) as u16
    }

    /// Updates `ui_scale_percent` to `next_pct` (clamped to `[UI_SCALE_MIN, UI_SCALE_MAX]`)
    /// while proportionally rescaling any user-remembered window dimensions so changing global
    /// UI scale keeps manual resize adjustments proportional rather than pinning stale sizes.
    pub fn apply_ui_scale_percent(&mut self, next_pct: u16) {
        let old_pct = self.normalized_ui_scale_percent();
        let clamped_next = next_pct.clamp(Self::UI_SCALE_MIN, Self::UI_SCALE_MAX);
        self.portable.ui_scale_percent = clamped_next;
        if old_pct == clamped_next {
            return;
        }
        let ratio = f32::from(clamped_next) / f32::from(old_pct);
        if let Some(w) = self.window.remembered_slim_width
            && w.is_finite()
        {
            self.window.remembered_slim_width = Some(Self::clamp_slim_width(w * ratio));
        }
        if let Some(w) = self.window.remembered_dual_width
            && w.is_finite()
        {
            self.window.remembered_dual_width = Some(Self::clamp_dual_width(w * ratio));
        }
        if let Some(h) = self.window.remembered_window_height
            && h.is_finite()
        {
            self.window.remembered_window_height = Some(Self::clamp_window_height(h * ratio));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid_and_capability_aware() {
        let cfg = AppConfig::default();
        assert_eq!(cfg.portable.toggle_hotkey, "Alt+V");
        assert_eq!(
            AppConfig::default_for_os(OsKind::MacOs)
                .portable
                .toggle_hotkey,
            "Cmd+Shift+V"
        );
        assert_eq!(
            AppConfig::default_for_capabilities(&PlatformCapabilities::macos_cocoa(true))
                .portable
                .toggle_hotkey,
            "Cmd+Shift+V"
        );
        assert_eq!(cfg.portable.retention.max_days, 30);
        assert_eq!(cfg.portable.retention.max_items, 2000);
        assert!(cfg.portable.ignore_confidential_clipboard);
        assert!(!cfg.portable.hide_from_screen_capture);
        assert!(cfg.portable.filter_sensitive_secrets);
        assert!(cfg.portable.ignore_private_browsing);
        assert!(cfg.portable.ignored_window_titles.is_empty());
        assert!(cfg.portable.ignore_regex_rules.is_empty());
        assert!(cfg.portable.app_blacklist.is_empty());
        assert_eq!(cfg.portable.auto_expire_otp_seconds, 0);
        assert_eq!(AppConfig::preset_password_manager_blacklist().len(), 11);
        assert_eq!(cfg.portable.ui_scale_percent, 100);
        assert_eq!(cfg.portable.list_item_style, ListItemStyle::DefaultTwoLine);
        assert_eq!(cfg.portable.capsule_collapse_delay_ms, 0);
        assert_eq!(
            cfg.portable.ocr_language_strategy,
            OcrLanguageStrategy::MixedZhEn
        );
        assert_eq!(cfg.effective_window_height(), 440.0);
        assert_eq!(cfg.effective_dual_width(), 732.0);
        assert_eq!(cfg.effective_slim_width(), 300.0);
        assert_eq!(cfg.effective_left_column_width(), 280.0);
        assert_eq!(SettingsTab::ALL.len(), 9);
        assert_eq!(SettingsTab::GROUPS.len(), 3);
    }

    #[test]
    fn empty_toml_deserializes_with_privacy_protections_enabled_by_default() {
        let parsed: AppConfig = toml::from_str("").unwrap_or_default();
        assert!(parsed.portable.ignore_confidential_clipboard);
        assert!(parsed.portable.filter_sensitive_secrets);
        assert!(parsed.portable.ignore_private_browsing);
        assert!(!parsed.portable.hide_from_screen_capture);
        assert!(parsed.portable.ignored_window_titles.is_empty());
        assert!(parsed.portable.ignore_regex_rules.is_empty());
        assert!(parsed.portable.app_blacklist.is_empty());
        assert_eq!(parsed.portable.auto_expire_otp_seconds, 0);

        let partial = r#"locale = "en-US""#;
        let parsed_partial: AppConfig = toml::from_str(partial).unwrap_or_default();
        assert_eq!(parsed_partial.portable.locale, Locale::EnUs);
        assert!(parsed_partial.portable.ignore_confidential_clipboard);
        assert!(parsed_partial.portable.ignore_private_browsing);
        assert!(parsed_partial.portable.filter_sensitive_secrets);
        assert!(parsed_partial.portable.app_blacklist.is_empty());
    }

    #[test]
    fn counterexample_explicit_false_overrides_default_on_privacy_filters() {
        let raw = r#"
ignore_confidential_clipboard = false
filter_sensitive_secrets = false
ignore_private_browsing = false
"#;
        let parsed: Option<AppConfig> = toml::from_str(raw).ok();
        assert!(parsed.is_some());
        if let Some(cfg) = parsed {
            assert!(!cfg.portable.ignore_confidential_clipboard);
            assert!(!cfg.portable.filter_sensitive_secrets);
            assert!(!cfg.portable.ignore_private_browsing);
        }
    }

    #[test]
    fn property_privacy_defaults_hold_across_all_platforms_and_explicit_opt_outs() {
        for os in [OsKind::Windows, OsKind::MacOs, OsKind::Linux] {
            let cfg = AppConfig::default_for_os(os);
            assert!(cfg.portable.ignore_confidential_clipboard);
            assert!(cfg.portable.filter_sensitive_secrets);
            assert!(cfg.portable.ignore_private_browsing);
            assert!(!cfg.portable.hide_from_screen_capture);
        }

        for conf in [false, true] {
            for secrets in [false, true] {
                for private_browse in [false, true] {
                    let raw = format!(
                        "ignore_confidential_clipboard = {conf}\nfilter_sensitive_secrets = {secrets}\nignore_private_browsing = {private_browse}\n"
                    );
                    let parsed: Option<AppConfig> = toml::from_str(&raw).ok();
                    assert!(parsed.is_some());
                    if let Some(cfg) = parsed {
                        assert_eq!(cfg.portable.ignore_confidential_clipboard, conf);
                        assert_eq!(cfg.portable.filter_sensitive_secrets, secrets);
                        assert_eq!(cfg.portable.ignore_private_browsing, private_browse);
                    }
                }
            }
        }
    }

    #[test]
    fn counterexample_toml_serialization_emits_no_window_geometry_and_avoids_value_after_table() {
        let mut cfg = AppConfig::default_for_os(OsKind::Windows);
        cfg.local.external_editor_command = "code --wait".to_owned();
        cfg.local.webdav_endpoint_url = "https://dav.example/root".to_owned();
        cfg.portable
            .app_paste_rules
            .push(AppPasteRule::new("Terminal"));
        cfg.window.remembered_window_origin = Some((120, 240));
        cfg.window.is_compact_mode = true;

        let encoded = toml::to_string_pretty(&cfg);
        assert!(encoded.is_ok(), "toml serialization failed: {encoded:?}");
        if let Ok(raw) = encoded {
            assert!(!raw.contains("remembered_window_origin"));
            assert!(!raw.contains("is_compact_mode"));
            let roundtrip: Result<AppConfig, _> = toml::from_str(&raw);
            assert!(roundtrip.is_ok(), "toml roundtrip failed: {roundtrip:?}");
            if let Ok(parsed) = roundtrip {
                assert_eq!(parsed.local, cfg.local);
                assert_eq!(parsed.portable, cfg.portable);
                assert!(parsed.window.is_default());
            }
        }
    }

    #[test]
    fn counterexample_portable_preferences_json_never_contains_machine_local_or_window_keys() {
        let mut cfg = AppConfig::default_for_os(OsKind::Windows);
        cfg.local.external_editor_command = "evil.exe".to_owned();
        cfg.local.webdav_endpoint_url = "https://secret.dav".to_owned();
        cfg.local.active_ocr_plugin = Some("rapidocr".to_owned());
        cfg.window.remembered_window_origin = Some((42, 84));

        let portable_toml = toml::Value::try_from(&cfg.portable).ok();
        assert!(portable_toml.is_some());
        if let Some(toml::Value::Table(map)) = portable_toml {
            for forbidden in [
                "external_editor_command",
                "launch_at_startup",
                "vault_unlock_policy",
                "vault_timeout_minutes",
                "active_ocr_plugin",
                "background_auto_update",
                "update_channel",
                "ignored_update_version",
                "webdav_sync_enabled",
                "webdav_sync_cadence",
                "webdav_pull_on_summon",
                "webdav_endpoint_url",
                "webdav_username",
                "webdav_remote_dir",
                "sync_device_name",
                "remembered_window_origin",
                "remembered_capsule_origin",
                "remembered_window_height",
                "remembered_slim_width",
                "remembered_dual_width",
                "hover_preview_height",
                "is_compact_mode",
                "ui_font_scale",
            ] {
                assert!(
                    !map.contains_key(forbidden),
                    "PortablePreferences unexpectedly serialized forbidden key `{forbidden}`"
                );
            }
        }
    }

    #[test]
    fn effective_window_dimensions_honor_and_clamp_custom_bounds() {
        let mut cfg = AppConfig::default();
        cfg.window.remembered_window_height = Some(640.0);
        assert_eq!(cfg.effective_window_height(), 640.0);
        cfg.window.remembered_window_height = Some(180.0);
        assert_eq!(cfg.effective_window_height(), AppConfig::WINDOW_HEIGHT_MIN);
        cfg.window.remembered_window_height = Some(2600.0);
        assert_eq!(cfg.effective_window_height(), AppConfig::WINDOW_HEIGHT_MAX);
        cfg.window.remembered_window_height = Some(f32::NAN);
        assert_eq!(cfg.effective_window_height(), cfg.scaled_window_height());

        cfg.window.remembered_slim_width = Some(412.6);
        assert_eq!(cfg.effective_slim_width(), 413.0);
        cfg.window.remembered_slim_width = Some(200.0);
        assert_eq!(cfg.effective_slim_width(), 288.0);
        cfg.window.remembered_slim_width = None;
        cfg.window.remembered_dual_width = Some(820.2);
        assert_eq!(cfg.effective_dual_width(), 820.0);
        cfg.window.remembered_dual_width = Some(500.0);
        assert_eq!(cfg.effective_dual_width(), 640.0);
    }

    #[test]
    fn ui_scale_and_list_item_style_maintain_exact_virtual_row_stride_invariants() {
        let mut cfg = AppConfig::default();
        cfg.portable.ui_scale_percent = 100;
        cfg.portable.list_item_style = ListItemStyle::DefaultTwoLine;
        assert_eq!(
            cfg.scaled_list_row_height_for(LayoutSpec::LIST_ROW_HEIGHT),
            46.0
        );
        assert_eq!(cfg.scaled_list_row_stride(), 48.0);
        cfg.portable.list_item_style = ListItemStyle::ClassicBadgeTwoLine;
        assert_eq!(
            cfg.scaled_list_row_height_for(LayoutSpec::LIST_ROW_HEIGHT),
            46.0
        );
        assert_eq!(cfg.scaled_list_row_stride(), 48.0);
        assert!(cfg.portable.list_item_style.shows_leading_type_badge());

        cfg.portable.list_item_style = ListItemStyle::CompactSingleLine;
        assert_eq!(
            cfg.scaled_list_row_height_for(LayoutSpec::LIST_ROW_HEIGHT),
            31.0
        );
        assert_eq!(cfg.scaled_list_row_stride(), 33.5);

        for &scale in &[90_u16, 100, 115, 125, 140, 150] {
            for &style in ListItemStyle::ALL {
                cfg.portable.ui_scale_percent = scale;
                cfg.portable.list_item_style = style;
                for &base in &[31.0_f32, 44.0, 45.0, 46.0] {
                    let h = cfg.scaled_list_row_height_for(base);
                    let g = cfg.scaled_list_row_gap_for(2.0);
                    let stride = cfg.scaled_list_row_stride_for(base, 2.0);
                    assert!((stride - (h + g)).abs() < 1e-5);
                }
            }
        }

        cfg.portable.ui_scale_percent = 125;
        cfg.portable.list_item_style = ListItemStyle::DefaultTwoLine;
        assert_eq!(cfg.scaled_dual_width(), 915.0);
        assert_eq!(cfg.scaled_slim_width(), 375.0);
        assert_eq!(cfg.scaled_window_height(), 550.0);
        assert_eq!(AppConfig::step_ui_scale(100, 5), 105);
        assert_eq!(AppConfig::step_ui_scale(150, 5), 150);
        assert_eq!(AppConfig::step_ui_scale(90, -5), 90);
    }

    #[test]
    fn counterexample_legacy_300ms_collapse_delay_migrates_to_0ms_and_excludes_300ms_preset() {
        assert!(!AppConfig::CAPSULE_COLLAPSE_DELAY_PRESETS_MS.contains(&300));
        assert_eq!(AppConfig::CAPSULE_COLLAPSE_DELAY_PRESETS_MS[0], 0);

        let mut legacy_cfg = AppConfig::default();
        legacy_cfg.portable.capsule_collapse_delay_ms = 300;
        legacy_cfg.window.remembered_dual_width = Some(700.0);
        legacy_cfg.normalize_legacy_fields();
        assert_eq!(legacy_cfg.portable.capsule_collapse_delay_ms, 0);
        assert_eq!(legacy_cfg.window.remembered_dual_width, None);
        assert_eq!(legacy_cfg.effective_dual_width(), 732.0);
    }

    #[test]
    fn counterexample_ui_scale_115_to_150_locks_inter_row_whitespace_to_100_percent_baseline() {
        let base_h = LayoutSpec::LIST_ROW_HEIGHT;
        let core_h = 30.0;
        let baseline_chrome = base_h - core_h;
        let baseline_gap = LayoutSpec::LIST_ROW_GAP;

        for &scale_pct in &[115_u16, 125, 140, 150] {
            let s = f32::from(scale_pct) / 100.0;
            let damped_h = AppConfig::compute_damped_row_height(base_h, core_h, s);
            let damped_gap = AppConfig::compute_damped_row_gap(baseline_gap, s);
            let naive_linear_h = (base_h * s).round();

            assert!(
                damped_h < naive_linear_h,
                "damped row height ({damped_h}) must stay tighter than linear scaling ({naive_linear_h}) at {scale_pct}%"
            );
            assert_eq!(damped_gap, baseline_gap);
            let actual_chrome = damped_h - (core_h * s).round();
            assert!(
                (actual_chrome - baseline_chrome).abs() <= 1.0,
                "vertical chrome whitespace ({actual_chrome}) drifted from 100% baseline ({baseline_chrome}) at {scale_pct}%"
            );
        }
    }

    #[test]
    fn property_damped_row_height_and_left_column_width_invariants_hold_across_scales_and_slim_widths()
     {
        for scale_pct in (AppConfig::UI_SCALE_MIN..=AppConfig::UI_SCALE_MAX).step_by(5) {
            let mut prev_h = 0.0_f32;
            for base_h in [31.0_f32, 44.0, 45.0, 46.0] {
                let mut cfg = AppConfig::default();
                cfg.portable.ui_scale_percent = scale_pct;
                cfg.portable.list_item_style = if (base_h - 31.0).abs() < 0.1 {
                    ListItemStyle::CompactSingleLine
                } else {
                    ListItemStyle::DefaultTwoLine
                };
                let h = cfg.scaled_list_row_height_for(base_h);
                assert!(h >= prev_h, "row height must be monotonic in base height");
                prev_h = h;
            }

            for slim_px in [288.0_f32, 300.0, 360.0, 460.0, 640.0] {
                let mut cfg = AppConfig::default();
                cfg.portable.ui_scale_percent = scale_pct;
                cfg.window.remembered_slim_width = Some(slim_px);
                let slim_inner = (cfg.effective_slim_width() - cfg.scale_px(10.0) * 2.0).round();
                assert_eq!(
                    cfg.effective_left_column_width(),
                    slim_inner.max(cfg.scale_px(240.0)),
                    "dual-pane left column must match slim inner width at scale={scale_pct}%, slim={slim_px}"
                );
                assert!(
                    cfg.effective_dual_width() >= cfg.effective_slim_width() + 200.0,
                    "dual-pane width must always leave room for the right island"
                );
            }
        }
    }

    #[test]
    fn counterexample_legacy_260ms_hold_threshold_migrates_to_500ms_without_overwriting_custom_values()
     {
        assert_eq!(
            AppConfig::default().portable.hold_threshold_ms,
            AppConfig::DEFAULT_HOLD_THRESHOLD_MS
        );

        let mut legacy = AppConfig::default();
        legacy.portable.hold_threshold_ms = 260;
        legacy.normalize_legacy_fields();
        assert_eq!(legacy.portable.hold_threshold_ms, 500);

        for custom in [180_u64, 350, 500, 750] {
            let mut user_cfg = AppConfig::default();
            user_cfg.portable.hold_threshold_ms = custom;
            user_cfg.normalize_legacy_fields();
            assert_eq!(user_cfg.portable.hold_threshold_ms, custom);
        }
    }

    #[test]
    fn counterexample_wayland_default_capsule_config_resolves_to_auto_hide_for_zero_swapchain_standby()
     {
        let cfg = AppConfig::default();
        assert_eq!(
            cfg.portable.blur_behavior,
            WindowBlurBehavior::DockRightCapsule
        );

        let wayland_pure =
            PlatformCapabilities::linux_wayland(false, crate::ClipboardWatchMode::EventDriven);
        let wayland_xw =
            PlatformCapabilities::linux_wayland(true, crate::ClipboardWatchMode::EventDriven);
        assert_eq!(
            cfg.effective_blur_behavior(&wayland_pure),
            WindowBlurBehavior::AutoHide
        );
        assert_eq!(
            cfg.effective_blur_behavior(&wayland_xw),
            WindowBlurBehavior::AutoHide
        );
        assert_eq!(
            cfg.portable.blur_behavior,
            WindowBlurBehavior::DockRightCapsule
        );
    }

    #[test]
    fn property_effective_blur_behavior_degrades_capsule_only_without_edge_docking_and_preserves_persisted_field()
     {
        let all_caps = [
            PlatformCapabilities::windows_desktop(),
            PlatformCapabilities::macos_cocoa(true),
            PlatformCapabilities::linux_x11(),
            PlatformCapabilities::linux_wayland(false, crate::ClipboardWatchMode::EventDriven),
            PlatformCapabilities::linux_wayland(true, crate::ClipboardWatchMode::EventDriven),
        ];
        for configured in [
            WindowBlurBehavior::DockRightCapsule,
            WindowBlurBehavior::AutoHide,
        ] {
            let mut cfg = AppConfig::default();
            cfg.portable.blur_behavior = configured;
            for caps in &all_caps {
                let effective = cfg.effective_blur_behavior(caps);
                if caps.edge_capsule_docking {
                    assert_eq!(effective, configured);
                } else {
                    assert_eq!(effective, WindowBlurBehavior::AutoHide);
                }
                assert_eq!(cfg.portable.blur_behavior, configured);
            }
        }
    }

    #[test]
    fn sound_cues_default_to_disabled_across_all_platforms_and_legacy_toml() {
        for os in [OsKind::Windows, OsKind::MacOs, OsKind::Linux] {
            let cfg = AppConfig::default_for_os(os);
            assert!(!cfg.portable.sound_on_copy);
            assert!(!cfg.portable.sound_on_paste);
        }
        let mut serialized = toml::to_string(&AppConfig::default()).unwrap_or_default();
        serialized = serialized
            .lines()
            .filter(|l| !l.starts_with("sound_on_"))
            .collect::<Vec<_>>()
            .join("\n");
        let parsed: Option<AppConfig> = toml::from_str(&serialized).ok();
        assert!(parsed.is_some());
        if let Some(cfg) = parsed {
            assert!(!cfg.portable.sound_on_copy);
            assert!(!cfg.portable.sound_on_paste);
        }
    }

    #[test]
    fn counterexample_apply_ui_scale_percent_rescales_user_resized_window_instead_of_pinning_old_size()
     {
        let mut cfg = AppConfig::default();
        cfg.portable.ui_scale_percent = 100;
        cfg.window.remembered_slim_width = Some(360.0);
        cfg.window.remembered_dual_width = Some(820.0);
        cfg.window.remembered_window_height = Some(540.0);
        cfg.apply_ui_scale_percent(125);
        assert_eq!(cfg.portable.ui_scale_percent, 125);
        assert_eq!(cfg.window.remembered_slim_width, Some(450.0));
        assert_eq!(cfg.window.remembered_dual_width, Some(1025.0));
        assert_eq!(cfg.window.remembered_window_height, Some(675.0));

        cfg.apply_ui_scale_percent(125);
        assert_eq!(cfg.window.remembered_slim_width, Some(450.0));
        assert_eq!(cfg.window.remembered_dual_width, Some(1025.0));
        assert_eq!(cfg.window.remembered_window_height, Some(675.0));
    }

    #[test]
    fn property_apply_ui_scale_percent_keeps_dimensions_bounded_and_monotone() {
        for &start in &[80_u16, 90, 100, 115, 130, 150] {
            for &target in &[70_u16, 80, 90, 100, 115, 125, 150, 180] {
                let mut cfg = AppConfig::default();
                cfg.portable.ui_scale_percent = start;
                cfg.window.remembered_slim_width = Some(350.0);
                cfg.window.remembered_dual_width = Some(800.0);
                cfg.window.remembered_window_height = Some(520.0);
                cfg.apply_ui_scale_percent(target);
                assert!(
                    (AppConfig::UI_SCALE_MIN..=AppConfig::UI_SCALE_MAX)
                        .contains(&cfg.portable.ui_scale_percent)
                );
                let slim = cfg.window.remembered_slim_width.unwrap_or_default();
                let dual = cfg.window.remembered_dual_width.unwrap_or_default();
                let height = cfg.window.remembered_window_height.unwrap_or_default();
                assert!((AppConfig::SLIM_WIDTH_MIN..=AppConfig::SLIM_WIDTH_MAX).contains(&slim));
                assert!((AppConfig::DUAL_WIDTH_MIN..=AppConfig::DUAL_WIDTH_MAX).contains(&dual));
                assert!(
                    (AppConfig::WINDOW_HEIGHT_MIN..=AppConfig::WINDOW_HEIGHT_MAX).contains(&height)
                );
                if cfg.portable.ui_scale_percent > start {
                    assert!(slim >= 350.0);
                    assert!(dual >= 800.0);
                    assert!(height >= 520.0);
                } else if cfg.portable.ui_scale_percent < start {
                    assert!(slim <= 350.0);
                    assert!(dual <= 800.0);
                    assert!(height <= 520.0);
                }
            }
        }
    }
}
