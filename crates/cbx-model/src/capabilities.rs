//! Single Source of Truth (SSOT) platform capability and self-update contracts.

/// Logical shadow expansion margin required by transparent custom-shadow windows on Windows.
pub const WINDOWS_CUSTOM_SHADOW_MARGIN_LOGICAL: f32 = 52.0;

/// Target operating system family (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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

    /// Default platform-idiomatic global toggle hotkey (eliminates `cfg!(target_os)` in config).
    pub const fn default_toggle_hotkey(self) -> &'static str {
        match self {
            Self::MacOs => "Cmd+Shift+V",
            Self::Windows | Self::Linux => "Alt+V",
        }
    }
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
    EventDriven,
    WaylandDataControlEventStream,
    WaylandAdaptiveBackoff,
    Unavailable,
}

impl ClipboardWatchMode {
    pub const fn is_available(self) -> bool {
        !matches!(self, Self::Unavailable)
    }
}

/// Cross-platform self-update installation strategy (SSOT).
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

/// Credential storage strategy governing master-key persistence and trusted vault caching (SSOT).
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

/// Host window sizing and shadow strategy for the hover preview popup (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoverPopupSurfaceStrategy {
    /// Fixed maximum-height canvas with hit-test passthrough outside the rounded card
    /// (avoids DXGI swapchain resize jitter on Windows while rendering diffused custom shadows).
    FixedCanvasWithHitTestPassthrough,
    /// Window frame tracks the exact card dimensions with zero surplus transparent margin and
    /// delegates outer drop shadow to the native OS compositor (macOS WindowServer / Linux).
    FitToCardNativeShadow,
}

/// Cross-platform desktop capability matrix (SSOT).
///
/// Absorbs every OS-specific UI and shell behavioral flag so `cbx-app` and `cbx-shell-fsm`
/// contain strictly zero `#[cfg(target_os)]` branches.
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformCapabilities {
    pub session: DisplaySession,
    pub clipboard_watch_mode: ClipboardWatchMode,
    pub accessibility_granted: bool,
    pub auto_paste: bool,
    pub foreground_window_capture: bool,
    pub confidential_marker_probe: bool,
    pub global_hotkey_supported: bool,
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
        self.session.is_wayland() && !self.global_hotkey_supported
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_presets_match_platform_contracts() {
        let win = PlatformCapabilities::windows_desktop();
        assert_eq!(win.os_kind(), OsKind::Windows);
        assert!(win.has_custom_shadow_margin());
        assert!(win.uses_fixed_hover_popup_canvas());
        assert!(win.atomic_window_transition);
        assert!(win.global_hotkey_capture_hook);
        assert!(!win.uses_native_tray_menu);

        let mac = PlatformCapabilities::macos_cocoa(false);
        assert_eq!(mac.os_kind(), OsKind::MacOs);
        assert!(!mac.uses_fixed_hover_popup_canvas());
        assert_eq!(
            mac.hover_popup_strategy,
            HoverPopupSurfaceStrategy::FitToCardNativeShadow
        );
        assert!(mac.requires_accessibility_permission());
        assert!(mac.primary_modifier_is_command);
        assert!(!mac.supports_trusted_vault_keyring());

        let x11 = PlatformCapabilities::linux_x11();
        assert_eq!(x11.os_kind(), OsKind::Linux);
        assert!(!x11.uses_fixed_hover_popup_canvas());
        assert!(x11.uses_native_tray_menu);
        assert!(x11.auto_paste);

        let wl = PlatformCapabilities::linux_wayland(
            false,
            ClipboardWatchMode::WaylandDataControlEventStream,
        );
        assert!(!wl.uses_fixed_hover_popup_canvas());
        assert!(wl.is_restricted_wayland());
        assert!(wl.requires_wayland_toggle_binding());
        assert!(wl.clipboard_watch_mode.is_available());
    }
}
