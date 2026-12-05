#![forbid(unsafe_code)]

//! Single Source of Truth (SSOT) platform capability and self-update contracts.
//!
//! Centralizes operating system classification, desktop display session protocols,
//! clipboard monitoring modes, self-update installation strategies, and the unified
//! [`PlatformCapabilities`] table consumed across crates without scattered
//! `#[cfg(target_os = ...)]` branches.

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
    /// Returns `true` for Windows.
    pub const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }

    /// Returns `true` for macOS.
    pub const fn is_macos(self) -> bool {
        matches!(self, Self::MacOs)
    }

    /// Returns `true` for Linux.
    pub const fn is_linux(self) -> bool {
        matches!(self, Self::Linux)
    }

    /// Returns the human-readable operating system family name.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
            Self::Linux => "Linux",
        }
    }
}

/// Standardized desktop display session protocol classification (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DisplaySession {
    /// Windows Win32 / DWM desktop session.
    WindowsWin32,
    /// macOS AppKit / Quartz desktop session.
    MacOsCocoa,
    /// Linux native X11 session.
    LinuxX11,
    /// Linux Wayland compositor session with `DISPLAY` (XWayland bridge available).
    LinuxWaylandWithXWayland,
    /// Linux pure Wayland session without `DISPLAY` (strictly isolated mode).
    LinuxWaylandPure,
}

impl DisplaySession {
    /// Maps the desktop session protocol to its parent operating system family.
    pub const fn os_kind(self) -> OsKind {
        match self {
            Self::WindowsWin32 => OsKind::Windows,
            Self::MacOsCocoa => OsKind::MacOs,
            Self::LinuxX11 | Self::LinuxWaylandWithXWayland | Self::LinuxWaylandPure => {
                OsKind::Linux
            }
        }
    }

    /// Returns `true` when running under a Wayland compositor (with or without XWayland).
    pub const fn is_wayland(self) -> bool {
        matches!(
            self,
            Self::LinuxWaylandWithXWayland | Self::LinuxWaylandPure
        )
    }

    /// Returns `true` when running under a native X11 session.
    pub const fn is_x11(self) -> bool {
        matches!(self, Self::LinuxX11)
    }

    /// Returns `true` when an X11 display bridge (`DISPLAY`) is present.
    pub const fn has_x11_bridge(self) -> bool {
        matches!(self, Self::LinuxX11 | Self::LinuxWaylandWithXWayland)
    }

    /// Returns the standardized human-readable display label surfaced in diagnostics and settings.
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
    /// OS native event listener or low-overhead change-count watcher (Win32 / macOS / X11).
    EventDriven,
    /// Wayland `wlr-data-control` / `ext-data-control` controlled polling.
    WaylandDataControlPolling,
    /// Background clipboard access is unavailable in the current session (e.g., pure Wayland without data-control).
    Unavailable,
}

impl ClipboardWatchMode {
    /// Returns `true` when background clipboard observation is operational.
    pub const fn is_available(self) -> bool {
        !matches!(self, Self::Unavailable)
    }
}

/// Cross-platform self-update installation strategy (SSOT, detected by `clipboardx-updater` and consumed by UI).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelfUpdateStrategy {
    /// Windows / user-writable Linux: single-binary atomic rename (`.old` backup + failure rollback).
    AtomicBinarySwap,
    /// macOS installed writable `.app` bundle: staged helper + `renamex_np` atomic swap + startup verification/rollback.
    MacOsAppBundleTransaction,
    /// Linux writable AppImage: atomic swap of the outer `$APPIMAGE` file.
    LinuxAppImageSwap,
    /// Self-update unavailable (read-only dir, macOS App Translocation, Flatpak/Snap, system package manager).
    ExternalManual,
}

impl SelfUpdateStrategy {
    /// Returns `true` when ClipboardX can download, verify, and apply updates in-app.
    pub const fn supports_in_app_update(self) -> bool {
        !matches!(self, Self::ExternalManual)
    }
}

/// Credential storage strategy governing master-key persistence and trusted vault caching (SSOT).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecretStorePolicy {
    /// OS credential store has a stable application identity (Windows Credential Manager,
    /// Developer ID signed macOS Keychain with `TeamIdentifier`, or Linux desktop with an active
    /// D-Bus Secret Service). Both the database master key and optional trusted vault DEK use the
    /// native OS keyring.
    OsKeyring,
    /// Current runtime lacks a stable OS credential store (ad-hoc signed macOS builds whose
    /// `cdhash` changes across upgrades, or minimal Linux environments without a D-Bus Secret
    /// Service). Stores the database master key in a `0o600` local file (`<data_dir>/.master.key`)
    /// with one-time migration from legacy OS keyring, and disables trusted passwordless vault
    /// DEK caching so startup never triggers spurious credential prompts.
    LocalProtectedFileWithKeyringMigration,
}

impl SecretStorePolicy {
    /// Returns `true` when the OS credential store is stable enough to cache a trusted vault DEK.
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
#[derive(Debug, Clone, PartialEq)]
pub struct PlatformCapabilities {
    /// Current desktop display session protocol.
    pub session: DisplaySession,
    /// Background clipboard monitoring mode.
    pub clipboard_watch_mode: ClipboardWatchMode,
    /// Whether OS accessibility / synthetic-input trust is granted (Windows/Linux default `true`; macOS live `AXIsProcessTrusted`).
    pub accessibility_granted: bool,
    /// Whether restoring external focus and simulating paste (`Ctrl+V` / `Cmd+V`) is supported.
    pub auto_paste: bool,
    /// Whether capturing and restoring an external foreground window handle is supported.
    pub foreground_window_capture: bool,
    /// Whether OS native confidential/password-manager clipboard marker probing is available.
    pub confidential_marker_probe: bool,
    /// Whether system-wide global hotkey registration is supported (pure Wayland degrades to `false`).
    pub global_hotkey_supported: bool,
    /// Whether a low-level keyboard hook can capture OS-reserved hotkeys directly (Windows `WH_KEYBOARD_LL` only).
    pub global_hotkey_capture_hook: bool,
    /// Whether dragging clipboard entries natively to external desktop apps is supported (Win OLE / macOS NSDraggingSession / X11 XDND).
    pub native_drag_out: bool,
    /// Whether global absolute screen coordinates can be read and written (pure Wayland is `false`).
    pub absolute_screen_coords: bool,
    /// Whether querying the foreground text caret screen rectangle is supported (for `FollowCaret` placement).
    pub foreground_caret_tracking: bool,
    /// Logical shadow expansion margin required by transparent floating windows (Windows = `52.0`, macOS/Linux = `0.0`).
    pub custom_shadow_margin_logical: f32,
    /// Host window sizing and drop-shadow strategy for the hover preview popup.
    pub hover_popup_strategy: HoverPopupSurfaceStrategy,
    /// Whether borderless window resizing uses OS native resize messages (Windows = `true`, macOS/Linux = `false`).
    pub native_window_resize: bool,
    /// Whether pinned sticker dragging is driven by toolkit `window.start_window_move()` (Windows `HTCAPTION` = `false`, macOS/Linux = `true`).
    pub toolkit_window_move_for_stickers: bool,
    /// Whether zero-tear freeze-curtain atomic window transitions are supported (Windows DWM Cloak = `true`, others = `false`).
    pub atomic_window_transition: bool,
    /// Whether bold UI text should prefer `SEMIBOLD` weight (Windows DirectWrite `NotoSansSC-VF` compensation = `true`, others = `false`).
    pub prefer_semibold_for_ui_bold: bool,
    /// Whether the OS supports excluding our own window from screen capture / screen sharing
    /// (Windows `WDA_EXCLUDEFROMCAPTURE` / macOS `NSWindowSharingNone` = `true`, Linux = `false`).
    pub capture_protection_supported: bool,
    /// Whether panel focus tracking relies strictly on OS foreground window identity without
    /// merging toolkit window activation flags (Windows = `true`, macOS/Linux = `false`).
    pub strict_os_foreground_focus: bool,
    /// Whether the main native window handle should be remembered immediately on launch
    /// (macOS Cocoa panel tracking = `true`, Windows/Linux = `false`).
    pub remember_window_on_launch: bool,
    /// Whether the platform's primary shortcut modifier key is Command (`Cmd`) rather than Control (`Ctrl`)
    /// (macOS = `true`, Windows/Linux = `false`).
    pub primary_modifier_is_command: bool,
    /// Whether the system tray must attach an OS-native menu (`tray_icon::menu::Menu`) instead of
    /// relying solely on raw tray icon click events (Linux AppIndicator/KSNI = `true`, Windows/macOS = `false`).
    pub uses_native_tray_menu: bool,
    /// Credential storage policy for database master keys and trusted-device vault caching.
    pub secret_store_policy: SecretStorePolicy,
}

impl PlatformCapabilities {
    /// Baseline desktop capability preset for Windows Win32 / DWM sessions.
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

    /// Baseline desktop capability preset for macOS Cocoa sessions with live accessibility trust state.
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

    /// Baseline desktop capability preset for native Linux X11 sessions.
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

    /// Baseline desktop capability preset for Linux Wayland sessions (with or without XWayland).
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

    /// Overrides the credential storage policy detected for this runtime session.
    pub const fn with_secret_store_policy(mut self, policy: SecretStorePolicy) -> Self {
        self.secret_store_policy = policy;
        self
    }

    /// Returns `true` when the active OS credential store supports trusted passwordless vault caching.
    pub const fn supports_trusted_vault_keyring(&self) -> bool {
        self.secret_store_policy.supports_trusted_vault_keyring()
    }

    /// Returns the operating system family derived from `session`.
    pub const fn os_kind(&self) -> OsKind {
        self.session.os_kind()
    }

    /// Returns the standardized session label derived from `session`.
    pub const fn display_label(&self) -> &'static str {
        self.session.display_label()
    }

    /// Returns `true` on restricted Wayland compositors requiring copy-only fallback.
    pub const fn is_restricted_wayland(&self) -> bool {
        self.session.is_wayland() && !self.auto_paste
    }

    /// Returns `true` on macOS when Accessibility permission is still missing.
    pub const fn requires_accessibility_permission(&self) -> bool {
        matches!(self.session, DisplaySession::MacOsCocoa) && !self.accessibility_granted
    }

    /// Returns `true` on Wayland sessions where the user should bind a compositor shortcut to `--toggle`.
    pub const fn requires_wayland_toggle_binding(&self) -> bool {
        self.session.is_wayland() && !self.global_hotkey_supported
    }

    /// Returns `true` when transparent floating windows require an outer custom shadow margin.
    pub const fn has_custom_shadow_margin(&self) -> bool {
        self.custom_shadow_margin_logical > 0.0
    }

    /// Returns `true` when the hover preview popup should keep a fixed maximum-size canvas
    /// with transparent hit-test passthrough outside the active card.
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
        assert!(caps.accessibility_granted);
        assert!(caps.auto_paste);
        assert!(caps.foreground_window_capture);
        assert!(caps.confidential_marker_probe);
        assert!(caps.global_hotkey_supported);
        assert!(caps.global_hotkey_capture_hook);
        assert!(caps.native_drag_out);
        assert!(caps.absolute_screen_coords);
        assert!(caps.foreground_caret_tracking);
        assert_eq!(
            caps.custom_shadow_margin_logical,
            WINDOWS_CUSTOM_SHADOW_MARGIN_LOGICAL
        );
        assert!(caps.has_custom_shadow_margin());
        assert!(caps.uses_fixed_hover_popup_canvas());
        assert_eq!(
            caps.hover_popup_strategy,
            HoverPopupSurfaceStrategy::FixedCanvasWithHitTestPassthrough
        );
        assert!(caps.native_window_resize);
        assert!(!caps.toolkit_window_move_for_stickers);
        assert!(caps.atomic_window_transition);
        assert!(caps.prefer_semibold_for_ui_bold);
        assert!(caps.capture_protection_supported);
        assert!(caps.strict_os_foreground_focus);
        assert!(!caps.remember_window_on_launch);
        assert!(!caps.primary_modifier_is_command);
        assert!(!caps.uses_native_tray_menu);
        assert_eq!(caps.secret_store_policy, SecretStorePolicy::OsKeyring);
        assert!(caps.supports_trusted_vault_keyring());
        assert!(!caps.is_restricted_wayland());
        assert!(!caps.requires_accessibility_permission());
        assert!(!caps.requires_wayland_toggle_binding());
    }

    #[test]
    fn macos_preset_reflects_live_accessibility_trust() {
        let untrusted = PlatformCapabilities::macos_cocoa(false);
        assert_eq!(untrusted.os_kind(), OsKind::MacOs);
        assert_eq!(untrusted.display_label(), "macOS Cocoa");
        assert!(!untrusted.accessibility_granted);
        assert!(!untrusted.auto_paste);
        assert!(!untrusted.foreground_caret_tracking);
        assert!(untrusted.requires_accessibility_permission());
        assert!(!untrusted.has_custom_shadow_margin());
        assert!(!untrusted.uses_fixed_hover_popup_canvas());
        assert_eq!(
            untrusted.hover_popup_strategy,
            HoverPopupSurfaceStrategy::FitToCardNativeShadow
        );
        assert!(!untrusted.native_window_resize);
        assert!(untrusted.toolkit_window_move_for_stickers);
        assert!(!untrusted.atomic_window_transition);
        assert!(!untrusted.prefer_semibold_for_ui_bold);
        assert!(untrusted.capture_protection_supported);
        assert!(!untrusted.strict_os_foreground_focus);
        assert!(untrusted.remember_window_on_launch);
        assert!(untrusted.primary_modifier_is_command);
        assert!(!untrusted.uses_native_tray_menu);
        assert_eq!(
            untrusted.secret_store_policy,
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
        assert!(!untrusted.supports_trusted_vault_keyring());
        assert!(!untrusted.is_restricted_wayland());

        let trusted = PlatformCapabilities::macos_cocoa(true)
            .with_secret_store_policy(SecretStorePolicy::OsKeyring);
        assert!(trusted.accessibility_granted);
        assert!(trusted.auto_paste);
        assert!(trusted.foreground_caret_tracking);
        assert!(!trusted.requires_accessibility_permission());
        assert!(trusted.global_hotkey_supported);
        assert!(!trusted.global_hotkey_capture_hook);
        assert_eq!(trusted.secret_store_policy, SecretStorePolicy::OsKeyring);
        assert!(trusted.supports_trusted_vault_keyring());
    }

    #[test]
    fn linux_x11_and_wayland_presets_capture_protocol_boundaries() {
        let x11 = PlatformCapabilities::linux_x11();
        assert_eq!(x11.os_kind(), OsKind::Linux);
        assert_eq!(x11.display_label(), "Linux X11");
        assert!(x11.auto_paste);
        assert!(x11.global_hotkey_supported);
        assert!(x11.native_drag_out);
        assert!(x11.absolute_screen_coords);
        assert!(!x11.prefer_semibold_for_ui_bold);
        assert!(!x11.capture_protection_supported);
        assert!(!x11.strict_os_foreground_focus);
        assert!(!x11.remember_window_on_launch);
        assert!(!x11.primary_modifier_is_command);
        assert!(x11.uses_native_tray_menu);
        assert!(!x11.uses_fixed_hover_popup_canvas());
        assert_eq!(x11.secret_store_policy, SecretStorePolicy::OsKeyring);
        assert!(x11.supports_trusted_vault_keyring());
        assert!(!x11.is_restricted_wayland());
        assert!(!x11.requires_wayland_toggle_binding());

        let xwayland = PlatformCapabilities::linux_wayland(
            true,
            ClipboardWatchMode::WaylandDataControlPolling,
        );
        assert_eq!(xwayland.session, DisplaySession::LinuxWaylandWithXWayland);
        assert_eq!(
            xwayland.clipboard_watch_mode,
            ClipboardWatchMode::WaylandDataControlPolling
        );
        assert!(xwayland.is_restricted_wayland());
        assert!(xwayland.requires_wayland_toggle_binding());
        assert!(xwayland.native_drag_out);
        assert!(xwayland.absolute_screen_coords);
        assert!(xwayland.confidential_marker_probe);
        assert!(!xwayland.capture_protection_supported);
        assert!(!xwayland.strict_os_foreground_focus);
        assert!(!xwayland.remember_window_on_launch);
        assert!(!xwayland.primary_modifier_is_command);
        assert!(xwayland.uses_native_tray_menu);

        let pure_wayland =
            PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable);
        assert_eq!(pure_wayland.session, DisplaySession::LinuxWaylandPure);
        assert!(!pure_wayland.clipboard_watch_mode.is_available());
        assert!(pure_wayland.is_restricted_wayland());
        assert!(pure_wayland.requires_wayland_toggle_binding());
        assert!(!pure_wayland.native_drag_out);
        assert!(!pure_wayland.absolute_screen_coords);
        assert!(!pure_wayland.confidential_marker_probe);
        assert!(!pure_wayland.capture_protection_supported);
        assert!(!pure_wayland.strict_os_foreground_focus);
        assert!(!pure_wayland.remember_window_on_launch);
        assert!(!pure_wayland.primary_modifier_is_command);
        assert!(pure_wayland.uses_native_tray_menu);
        assert!(!pure_wayland.uses_fixed_hover_popup_canvas());

        // If a Wayland compositor eventually supports auto-paste, restricted flag clears.
        let mut capable_wayland = pure_wayland
            .with_secret_store_policy(SecretStorePolicy::LocalProtectedFileWithKeyringMigration);
        assert!(!capable_wayland.supports_trusted_vault_keyring());
        capable_wayland.auto_paste = true;
        assert!(!capable_wayland.is_restricted_wayland());
    }
}
