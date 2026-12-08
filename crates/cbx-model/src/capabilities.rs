//! Single Source of Truth (SSOT) platform capability, credential policy, and self-update contracts.
//!
//! Centralizes operating system classification, desktop display session protocols,
//! clipboard monitoring modes, self-update installation strategies, three-state capability
//! projections, and the unified [`PlatformCapabilities`] table consumed across crates
//! without scattered `target_os` conditionals.

use serde::{Deserialize, Serialize};

/// Logical shadow expansion margin required by transparent custom-shadow windows on Windows.
pub const WINDOWS_CUSTOM_SHADOW_MARGIN_LOGICAL: f32 = 52.0;

/// Target operating system family (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OsKind {
    Windows,
    MacOs,
    Linux,
}

impl OsKind {
    pub const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    pub const fn is_macos(self) -> bool {
        matches!(self, Self::MacOs)
    }

    pub const fn is_linux(self) -> bool {
        matches!(self, Self::Linux)
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
        }
    }

    /// Canonical lowercase OS identifier persisted in portable archive manifests.
    pub const fn as_code(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::MacOs => "macos",
            Self::Linux => "linux",
        }
    }

    /// Parses a portable OS identifier (`"windows"`, `"macos"`, `"darwin"`, `"linux"`).
    pub fn parse_code(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "windows" | "win32" | "win" => Some(Self::Windows),
            "macos" | "darwin" | "mac" => Some(Self::MacOs),
            "linux" => Some(Self::Linux),
            _ => None,
        }
    }

    /// Resolves [`OsKind`] from `std::env::consts::OS` without `cfg(target_os)` conditionals.
    pub fn from_std_env() -> Self {
        match std::env::consts::OS {
            "macos" => Self::MacOs,
            "linux" => Self::Linux,
            _ => Self::Windows,
        }
    }
}

/// Resolves the canonical signed release manifest asset key (e.g. `"windows-x86_64"`) for `(os, arch)`.
pub fn release_platform_key_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("windows", "x86_64") => Some("windows-x86_64"),
        ("windows", "aarch64") => Some("windows-aarch64"),
        ("macos", "aarch64") => Some("macos-aarch64"),
        ("macos", "x86_64") => Some("macos-x86_64"),
        ("linux", "x86_64") => Some("linux-x86_64"),
        ("linux", "aarch64") => Some("linux-aarch64"),
        _ => None,
    }
}

/// Resolves the canonical signed release manifest asset key for the active runtime environment.
pub fn current_release_platform_key() -> Option<&'static str> {
    release_platform_key_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Standardized desktop display session protocol classification (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisplaySession {
    WindowsWin32,
    MacOsCocoa,
    LinuxX11,
    LinuxWaylandWithXWayland,
    LinuxWaylandPure,
}

impl DisplaySession {
    pub const fn os_kind(self) -> OsKind {
        match self {
            Self::WindowsWin32 => OsKind::Windows,
            Self::MacOsCocoa => OsKind::MacOs,
            Self::LinuxX11 | Self::LinuxWaylandWithXWayland | Self::LinuxWaylandPure => {
                OsKind::Linux
            }
        }
    }

    pub const fn is_wayland(self) -> bool {
        matches!(
            self,
            Self::LinuxWaylandWithXWayland | Self::LinuxWaylandPure
        )
    }

    pub const fn is_x11(self) -> bool {
        matches!(self, Self::LinuxX11)
    }

    pub const fn has_x11_bridge(self) -> bool {
        matches!(self, Self::LinuxX11 | Self::LinuxWaylandWithXWayland)
    }

    pub const fn display_label(self) -> &'static str {
        match self {
            Self::WindowsWin32 => "Windows Desktop (Win32)",
            Self::MacOsCocoa => "macOS Cocoa",
            Self::LinuxX11 => "Linux X11",
            Self::LinuxWaylandWithXWayland => "Linux Wayland (XWayland)",
            Self::LinuxWaylandPure => "Linux Wayland (Pure)",
        }
    }
}

/// Background clipboard monitoring mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipboardWatchMode {
    /// OS native event listener or low-overhead change-count watcher (Win32 / macOS / X11 / Wayland data-control stream).
    EventDriven,
    /// Wayland controlled polling fallback (`wl-paste` / `data-control` probe).
    WaylandDataControlPolling,
    /// Wayland compositor restricts background clipboard observation (e.g. GNOME without extension).
    WaylandCompositorRestricted,
    /// Background clipboard access is unavailable in the current session.
    Unavailable,
}

impl ClipboardWatchMode {
    pub const fn is_available(self) -> bool {
        matches!(self, Self::EventDriven | Self::WaylandDataControlPolling)
    }
}

/// Three-state UI capability projection preventing false-ready UI controls on restricted sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CapabilityState {
    Supported,
    Degraded,
    Unsupported,
}

impl CapabilityState {
    pub const fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }

    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Supported | Self::Degraded)
    }
}

/// Cross-platform self-update installation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelfUpdateStrategy {
    AtomicBinarySwap,
    MacOsAppBundleTransaction,
    LinuxAppImageSwap,
    ExternalManual,
}

impl SelfUpdateStrategy {
    pub const fn supports_in_app_update(self) -> bool {
        !matches!(self, Self::ExternalManual)
    }
}

/// Credential storage strategy governing master-key persistence and trusted vault caching.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretStorePolicy {
    OsKeyring,
    LocalProtectedFileWithKeyringMigration,
}

impl SecretStorePolicy {
    pub const fn supports_trusted_vault_keyring(self) -> bool {
        matches!(self, Self::OsKeyring)
    }
}

/// Host window sizing and shadow strategy for the hover preview popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverPopupSurfaceStrategy {
    FixedCanvasWithHitTestPassthrough,
    FitToCardNativeShadow,
}

/// Cross-platform desktop capability matrix (SSOT).
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformCapabilities {
    pub session: DisplaySession,
    pub clipboard_watch_mode: ClipboardWatchMode,
    pub accessibility_granted: bool,
    pub auto_paste: bool,
    pub foreground_window_capture: bool,
    pub confidential_marker_probe: bool,
    pub global_hotkey_supported: bool,
    pub portal_global_shortcuts: bool,
    pub global_hotkey_capture_hook: bool,
    pub native_drag_out: bool,
    pub absolute_screen_coords: bool,
    pub foreground_caret_tracking: bool,
    pub custom_shadow_margin_logical: f32,
    pub hover_popup_strategy: HoverPopupSurfaceStrategy,
    pub native_window_resize: bool,
    pub toolkit_window_move_for_stickers: bool,
    pub atomic_window_transition: bool,
    pub prefer_semibold_for_ui_bold: bool,
    pub capture_protection_supported: bool,
    pub strict_os_foreground_focus: bool,
    pub remember_window_on_launch: bool,
    pub primary_modifier_is_command: bool,
    pub uses_native_tray_menu: bool,
    pub secret_store_policy: SecretStorePolicy,
}

impl PlatformCapabilities {
    pub const fn windows_desktop() -> Self {
        Self {
            session: DisplaySession::WindowsWin32,
            clipboard_watch_mode: ClipboardWatchMode::EventDriven,
            accessibility_granted: true,
            auto_paste: true,
            foreground_window_capture: true,
            confidential_marker_probe: true,
            global_hotkey_supported: true,
            portal_global_shortcuts: false,
            global_hotkey_capture_hook: true,
            native_drag_out: true,
            absolute_screen_coords: true,
            foreground_caret_tracking: true,
            custom_shadow_margin_logical: WINDOWS_CUSTOM_SHADOW_MARGIN_LOGICAL,
            hover_popup_strategy: HoverPopupSurfaceStrategy::FixedCanvasWithHitTestPassthrough,
            native_window_resize: true,
            toolkit_window_move_for_stickers: false,
            atomic_window_transition: true,
            prefer_semibold_for_ui_bold: true,
            capture_protection_supported: true,
            strict_os_foreground_focus: true,
            remember_window_on_launch: false,
            primary_modifier_is_command: false,
            uses_native_tray_menu: false,
            secret_store_policy: SecretStorePolicy::OsKeyring,
        }
    }

    pub const fn macos_cocoa(accessibility_granted: bool) -> Self {
        Self {
            session: DisplaySession::MacOsCocoa,
            clipboard_watch_mode: ClipboardWatchMode::EventDriven,
            accessibility_granted,
            auto_paste: accessibility_granted,
            foreground_window_capture: true,
            confidential_marker_probe: true,
            global_hotkey_supported: true,
            portal_global_shortcuts: false,
            global_hotkey_capture_hook: false,
            native_drag_out: true,
            absolute_screen_coords: true,
            foreground_caret_tracking: accessibility_granted,
            custom_shadow_margin_logical: 0.0,
            hover_popup_strategy: HoverPopupSurfaceStrategy::FitToCardNativeShadow,
            native_window_resize: false,
            toolkit_window_move_for_stickers: true,
            atomic_window_transition: false,
            prefer_semibold_for_ui_bold: false,
            capture_protection_supported: true,
            strict_os_foreground_focus: false,
            remember_window_on_launch: true,
            primary_modifier_is_command: true,
            uses_native_tray_menu: false,
            secret_store_policy: SecretStorePolicy::LocalProtectedFileWithKeyringMigration,
        }
    }

    pub const fn linux_x11() -> Self {
        Self {
            session: DisplaySession::LinuxX11,
            clipboard_watch_mode: ClipboardWatchMode::EventDriven,
            accessibility_granted: true,
            auto_paste: true,
            foreground_window_capture: true,
            confidential_marker_probe: true,
            global_hotkey_supported: true,
            portal_global_shortcuts: false,
            global_hotkey_capture_hook: false,
            native_drag_out: true,
            absolute_screen_coords: true,
            foreground_caret_tracking: false,
            custom_shadow_margin_logical: 0.0,
            hover_popup_strategy: HoverPopupSurfaceStrategy::FitToCardNativeShadow,
            native_window_resize: false,
            toolkit_window_move_for_stickers: true,
            atomic_window_transition: false,
            prefer_semibold_for_ui_bold: false,
            capture_protection_supported: false,
            strict_os_foreground_focus: false,
            remember_window_on_launch: false,
            primary_modifier_is_command: false,
            uses_native_tray_menu: true,
            secret_store_policy: SecretStorePolicy::OsKeyring,
        }
    }

    pub const fn linux_wayland(
        has_xwayland: bool,
        clipboard_watch_mode: ClipboardWatchMode,
    ) -> Self {
        Self {
            session: if has_xwayland {
                DisplaySession::LinuxWaylandWithXWayland
            } else {
                DisplaySession::LinuxWaylandPure
            },
            clipboard_watch_mode,
            accessibility_granted: true,
            auto_paste: false,
            foreground_window_capture: false,
            confidential_marker_probe: has_xwayland,
            global_hotkey_supported: false,
            portal_global_shortcuts: false,
            global_hotkey_capture_hook: false,
            native_drag_out: has_xwayland,
            absolute_screen_coords: has_xwayland,
            foreground_caret_tracking: false,
            custom_shadow_margin_logical: 0.0,
            hover_popup_strategy: HoverPopupSurfaceStrategy::FitToCardNativeShadow,
            native_window_resize: false,
            toolkit_window_move_for_stickers: true,
            atomic_window_transition: false,
            prefer_semibold_for_ui_bold: false,
            capture_protection_supported: false,
            strict_os_foreground_focus: false,
            remember_window_on_launch: false,
            primary_modifier_is_command: false,
            uses_native_tray_menu: true,
            secret_store_policy: SecretStorePolicy::OsKeyring,
        }
    }

    pub const fn with_secret_store_policy(mut self, policy: SecretStorePolicy) -> Self {
        self.secret_store_policy = policy;
        self
    }

    pub const fn with_portal_global_shortcuts(mut self, supported: bool) -> Self {
        self.portal_global_shortcuts = supported;
        self
    }

    pub const fn supports_trusted_vault_keyring(&self) -> bool {
        self.secret_store_policy.supports_trusted_vault_keyring()
    }

    pub const fn os_kind(&self) -> OsKind {
        self.session.os_kind()
    }

    pub const fn display_label(&self) -> &'static str {
        self.session.display_label()
    }

    pub const fn is_restricted_wayland(&self) -> bool {
        self.session.is_wayland() && !self.auto_paste
    }

    pub const fn requires_accessibility_permission(&self) -> bool {
        matches!(self.session, DisplaySession::MacOsCocoa) && !self.accessibility_granted
    }

    pub const fn requires_wayland_toggle_binding(&self) -> bool {
        self.session.is_wayland() && !self.global_hotkey_supported && !self.portal_global_shortcuts
    }

    pub const fn has_custom_shadow_margin(&self) -> bool {
        self.custom_shadow_margin_logical > 0.0
    }

    pub const fn uses_fixed_hover_popup_canvas(&self) -> bool {
        matches!(
            self.hover_popup_strategy,
            HoverPopupSurfaceStrategy::FixedCanvasWithHitTestPassthrough
        )
    }

    pub const fn native_drag_state(&self) -> CapabilityState {
        if self.native_drag_out {
            if self.session.is_wayland() {
                CapabilityState::Degraded
            } else {
                CapabilityState::Supported
            }
        } else {
            CapabilityState::Unsupported
        }
    }

    pub const fn clipboard_watch_state(&self) -> CapabilityState {
        match self.clipboard_watch_mode {
            ClipboardWatchMode::EventDriven => CapabilityState::Supported,
            ClipboardWatchMode::WaylandDataControlPolling => CapabilityState::Degraded,
            ClipboardWatchMode::WaylandCompositorRestricted | ClipboardWatchMode::Unavailable => {
                CapabilityState::Unsupported
            }
        }
    }

    pub const fn auto_paste_state(&self) -> CapabilityState {
        if self.auto_paste {
            CapabilityState::Supported
        } else if self.requires_accessibility_permission() {
            CapabilityState::Degraded
        } else {
            CapabilityState::Unsupported
        }
    }

    pub const fn global_hotkey_state(&self) -> CapabilityState {
        if self.global_hotkey_supported {
            CapabilityState::Supported
        } else if self.portal_global_shortcuts {
            CapabilityState::Degraded
        } else {
            CapabilityState::Unsupported
        }
    }

    pub const fn foreground_caret_state(&self) -> CapabilityState {
        if self.foreground_caret_tracking {
            CapabilityState::Supported
        } else if self.requires_accessibility_permission() {
            CapabilityState::Degraded
        } else {
            CapabilityState::Unsupported
        }
    }

    pub const fn capture_protection_state(&self) -> CapabilityState {
        if self.capture_protection_supported {
            CapabilityState::Supported
        } else {
            CapabilityState::Unsupported
        }
    }

    pub const fn secret_store_state(&self) -> CapabilityState {
        match self.secret_store_policy {
            SecretStorePolicy::OsKeyring => CapabilityState::Supported,
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration => CapabilityState::Degraded,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_session_maps_os_protocol_and_labels() {
        assert_eq!(DisplaySession::WindowsWin32.os_kind(), OsKind::Windows);
        assert_eq!(DisplaySession::MacOsCocoa.os_kind(), OsKind::MacOs);
        assert_eq!(DisplaySession::LinuxX11.os_kind(), OsKind::Linux);
        assert_eq!(
            DisplaySession::LinuxWaylandWithXWayland.os_kind(),
            OsKind::Linux
        );
        assert_eq!(DisplaySession::LinuxWaylandPure.os_kind(), OsKind::Linux);

        assert!(!DisplaySession::WindowsWin32.is_wayland());
        assert!(!DisplaySession::MacOsCocoa.is_wayland());
        assert!(!DisplaySession::LinuxX11.is_wayland());
        assert!(DisplaySession::LinuxWaylandWithXWayland.is_wayland());
        assert!(DisplaySession::LinuxWaylandPure.is_wayland());

        assert!(DisplaySession::LinuxX11.is_x11());
        assert!(!DisplaySession::LinuxWaylandWithXWayland.is_x11());
        assert!(DisplaySession::LinuxX11.has_x11_bridge());
        assert!(DisplaySession::LinuxWaylandWithXWayland.has_x11_bridge());
        assert!(!DisplaySession::LinuxWaylandPure.has_x11_bridge());

        assert_eq!(
            DisplaySession::WindowsWin32.display_label(),
            "Windows Desktop (Win32)"
        );
        assert_eq!(DisplaySession::MacOsCocoa.display_label(), "macOS Cocoa");
        assert_eq!(DisplaySession::LinuxX11.display_label(), "Linux X11");
        assert_eq!(
            DisplaySession::LinuxWaylandWithXWayland.display_label(),
            "Linux Wayland (XWayland)"
        );
        assert_eq!(
            DisplaySession::LinuxWaylandPure.display_label(),
            "Linux Wayland (Pure)"
        );
    }

    #[test]
    fn os_kind_and_watch_and_update_helpers_are_consistent() {
        assert!(OsKind::Windows.is_windows());
        assert!(!OsKind::Windows.is_macos());
        assert!(!OsKind::Windows.is_linux());
        assert_eq!(OsKind::Windows.display_name(), "Windows");

        assert!(OsKind::MacOs.is_macos());
        assert_eq!(OsKind::MacOs.display_name(), "macOS");

        assert!(OsKind::Linux.is_linux());
        assert_eq!(OsKind::Linux.display_name(), "Linux");

        assert!(ClipboardWatchMode::EventDriven.is_available());
        assert!(ClipboardWatchMode::WaylandDataControlPolling.is_available());
        assert!(!ClipboardWatchMode::WaylandCompositorRestricted.is_available());
        assert!(!ClipboardWatchMode::Unavailable.is_available());

        assert!(SelfUpdateStrategy::AtomicBinarySwap.supports_in_app_update());
        assert!(SelfUpdateStrategy::MacOsAppBundleTransaction.supports_in_app_update());
        assert!(SelfUpdateStrategy::LinuxAppImageSwap.supports_in_app_update());
        assert!(!SelfUpdateStrategy::ExternalManual.supports_in_app_update());

        assert!(SecretStorePolicy::OsKeyring.supports_trusted_vault_keyring());
        assert!(
            !SecretStorePolicy::LocalProtectedFileWithKeyringMigration
                .supports_trusted_vault_keyring()
        );
    }

    #[test]
    fn windows_preset_matches_blueprint_contract() {
        let caps = PlatformCapabilities::windows_desktop();
        assert_eq!(caps.os_kind(), OsKind::Windows);
        assert_eq!(caps.display_label(), "Windows Desktop (Win32)");
        assert_eq!(caps.clipboard_watch_mode, ClipboardWatchMode::EventDriven);
        assert_eq!(caps.native_drag_state(), CapabilityState::Supported);
        assert_eq!(caps.clipboard_watch_state(), CapabilityState::Supported);
        assert_eq!(caps.auto_paste_state(), CapabilityState::Supported);
        assert_eq!(caps.global_hotkey_state(), CapabilityState::Supported);
        assert_eq!(caps.capture_protection_state(), CapabilityState::Supported);
        assert_eq!(caps.secret_store_state(), CapabilityState::Supported);
        assert!(caps.has_custom_shadow_margin());
        assert!(caps.uses_fixed_hover_popup_canvas());
    }

    #[test]
    fn macos_and_linux_presets_reflect_capability_states() {
        let untrusted = PlatformCapabilities::macos_cocoa(false);
        assert_eq!(untrusted.auto_paste_state(), CapabilityState::Degraded);
        assert_eq!(untrusted.secret_store_state(), CapabilityState::Degraded);
        assert!(untrusted.requires_accessibility_permission());

        let x11 = PlatformCapabilities::linux_x11();
        assert_eq!(x11.capture_protection_state(), CapabilityState::Unsupported);
        assert!(x11.uses_native_tray_menu);

        let xwayland = PlatformCapabilities::linux_wayland(
            true,
            ClipboardWatchMode::WaylandDataControlPolling,
        );
        assert_eq!(xwayland.native_drag_state(), CapabilityState::Degraded);
        assert_eq!(xwayland.clipboard_watch_state(), CapabilityState::Degraded);
        assert_eq!(xwayland.global_hotkey_state(), CapabilityState::Unsupported);
        assert!(xwayland.requires_wayland_toggle_binding());

        let wayland_portal = xwayland.clone().with_portal_global_shortcuts(true);
        assert_eq!(
            wayland_portal.global_hotkey_state(),
            CapabilityState::Degraded
        );
        assert!(!wayland_portal.requires_wayland_toggle_binding());

        let pure_wayland =
            PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable);
        assert_eq!(
            pure_wayland.native_drag_state(),
            CapabilityState::Unsupported
        );
        assert_eq!(
            pure_wayland.clipboard_watch_state(),
            CapabilityState::Unsupported
        );
    }
}
