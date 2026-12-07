//! Pure capability-driven desktop window shell policies, focus arbitration helpers,
//! and progressive standby memory reclamation schedules.

use std::time::Duration;

use cbx_model::PlatformCapabilities;

/// Grace period (milliseconds) before outside mouse clicks dismiss a freshly opened tray menu.
pub const TRAY_MENU_OUTSIDE_CLICK_GRACE_MS: u64 = 80;

/// Grace period (milliseconds) before focus-loss polling dismisses a freshly opened tray menu
/// while the OS settles foreground activation.
pub const TRAY_MENU_FOCUS_BLUR_GRACE_MS: u64 = 220;

/// Quiet standby duration (seconds) before light cache reclamation runs.
pub const IDLE_LIGHT_RECLAIM_SECS: u64 = 10;

/// Quiet standby duration (seconds) before deep GPU/window/SQLite reclamation runs.
pub const IDLE_DEEP_RECLAIM_SECS: u64 = 60;

/// Desktop-entry identity emitted on native Wayland so compositors match `clipboardx.desktop`
/// and user window rules before the main panel maps.
pub const MAIN_PANEL_WAYLAND_APP_ID: &str = "clipboardx";

/// Returns whether the hover preview popup uses a fixed maximum-size canvas with transparent
/// hit-test passthrough outside the card.
pub const fn uses_fixed_hover_popup_canvas_for(caps: &PlatformCapabilities) -> bool {
    caps.uses_fixed_hover_popup_canvas()
}

/// Resolves the logical visual canvas `(width, height)` for a hover preview popup card according
/// to [`PlatformCapabilities::hover_popup_strategy`].
pub fn hover_popup_canvas_size_for(
    caps: &PlatformCapabilities,
    card_w: f32,
    card_h: f32,
    fixed_w: f32,
    fixed_h: f32,
) -> (f32, f32) {
    if caps.uses_fixed_hover_popup_canvas() {
        (fixed_w.max(card_w), fixed_h.max(card_h))
    } else {
        (card_w.max(24.0), card_h.max(24.0))
    }
}

/// Maps [`PlatformCapabilities`] to its primary shortcut modifier display label (`"Cmd"` or `"Ctrl"`).
pub const fn primary_shortcut_modifier_label_for(caps: &PlatformCapabilities) -> &'static str {
    if caps.primary_modifier_is_command {
        "Cmd"
    } else {
        "Ctrl"
    }
}

/// Maps [`PlatformCapabilities`] to its hotkey meta/super key token (`"Cmd"` or `"Win"`).
pub const fn platform_meta_key_label_for(caps: &PlatformCapabilities) -> &'static str {
    if caps.primary_modifier_is_command {
        "Cmd"
    } else {
        "Win"
    }
}

/// Returns `true` when the main window handle should be captured immediately after desktop setup.
pub const fn should_remember_window_on_launch_for(caps: &PlatformCapabilities) -> bool {
    caps.remember_window_on_launch
}

/// Evaluates whether the floating panel should be treated as focused immediately after opening.
///
/// On sessions without strict OS foreground tracking where native visual rect introspection is
/// unavailable (such as Wayland), a freshly shown panel is trusted to avoid immediate auto-hide.
pub const fn is_panel_initially_focused_for(
    caps: &PlatformCapabilities,
    os_fg: bool,
    has_visual_rect: bool,
) -> bool {
    os_fg || (!caps.strict_os_foreground_focus && !has_visual_rect)
}

/// Decides whether a focus poll tick needs to query toolkit window activation state.
pub const fn needs_window_active_poll_for(
    caps: &PlatformCapabilities,
    hover_state_changed: bool,
    capsule_timer_pending: bool,
    os_fg: bool,
) -> bool {
    !caps.strict_os_foreground_focus || hover_state_changed || capsule_timer_pending || !os_fg
}

/// Resolves whether the main floating workspace is considered focused across OS and toolkit signals.
///
/// Platforms with `strict_os_foreground_focus == true` rely strictly on OS foreground window state;
/// other sessions combine OS foreground state with toolkit main and hover-preview activation flags.
pub const fn resolve_panel_focus_for(
    caps: &PlatformCapabilities,
    os_fg: bool,
    main_active: bool,
    preview_active: bool,
) -> bool {
    if caps.strict_os_foreground_focus {
        os_fg
    } else {
        os_fg || main_active || preview_active
    }
}

/// Returns whether the focus arbiter should query toolkit hover-preview window activation state.
pub const fn should_poll_hover_preview_activation_for(caps: &PlatformCapabilities) -> bool {
    !caps.strict_os_foreground_focus
}

/// Resolves the `app_id` for the main ClipboardX panel based on the active compositor name,
/// targeting native Wayland while leaving X11 (`WM_CLASS`), Windows, and macOS untouched.
pub fn resolve_main_panel_app_id(compositor_name: &str) -> Option<String> {
    (compositor_name == "Wayland").then(|| MAIN_PANEL_WAYLAND_APP_ID.to_owned())
}

/// Evaluates whether the custom tray context menu should close based on outside clicks and focus.
pub fn should_close_tray_menu(
    elapsed: Duration,
    strict_os_foreground_focus: bool,
    os_fg: bool,
    window_active: bool,
    mouse_just_pressed: bool,
    cursor_over_tray: Option<bool>,
) -> bool {
    if elapsed >= Duration::from_millis(TRAY_MENU_OUTSIDE_CLICK_GRACE_MS)
        && mouse_just_pressed
        && cursor_over_tray == Some(false)
    {
        return true;
    }
    if elapsed < Duration::from_millis(TRAY_MENU_FOCUS_BLUR_GRACE_MS) {
        return false;
    }
    if strict_os_foreground_focus {
        !os_fg || !window_active
    } else {
        !window_active
    }
}

/// Evaluates whether a focus-blur event should dismiss or collapse the main floating window.
pub const fn should_dismiss_on_blur(blur_exempt: bool, on_settings: bool) -> bool {
    !blur_exempt && !on_settings
}

/// Progressive memory reclamation tiers while resting quietly in capsule or tray standby.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IdleReclaimTier {
    /// Active panel or quiet standby for less than [`IDLE_LIGHT_RECLAIM_SECS`].
    #[default]
    Active,
    /// Quiet for at least [`IDLE_LIGHT_RECLAIM_SECS`]: lazy settings view, parsed preview cache,
    /// and editor buffers cleared.
    LightReclaimed,
    /// Quiet for at least [`IDLE_DEEP_RECLAIM_SECS`]: hidden hover preview window destroyed,
    /// GPU thumbnail textures dropped, SQLite caches shrunk, and OS working set trimmed.
    DeepReclaimed,
}

/// Evaluates whether a quiet standby duration crosses into the next memory reclamation tier.
pub fn next_idle_reclaim_tier(
    current: IdleReclaimTier,
    idle_elapsed: Duration,
) -> Option<IdleReclaimTier> {
    match current {
        IdleReclaimTier::Active if idle_elapsed >= Duration::from_secs(IDLE_LIGHT_RECLAIM_SECS) => {
            Some(IdleReclaimTier::LightReclaimed)
        }
        IdleReclaimTier::LightReclaimed
            if idle_elapsed >= Duration::from_secs(IDLE_DEEP_RECLAIM_SECS) =>
        {
            Some(IdleReclaimTier::DeepReclaimed)
        }
        _ => None,
    }
}

/// Adaptive event-pump interval policy that runs at 60Hz during active pointer/hotkey gestures
/// and backs off progressively in quiet capsule/tray standby to eliminate idle CPU wakeups.
pub fn compute_standby_poll_interval(
    active_gesture: bool,
    quiet_standby: bool,
    tier: IdleReclaimTier,
) -> Duration {
    if active_gesture {
        Duration::from_millis(16)
    } else if !quiet_standby {
        Duration::from_millis(32)
    } else {
        match tier {
            IdleReclaimTier::Active => Duration::from_millis(120),
            IdleReclaimTier::LightReclaimed => Duration::from_millis(240),
            IdleReclaimTier::DeepReclaimed => Duration::from_millis(360),
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::ClipboardWatchMode;

    use super::*;

    #[test]
    fn shortcut_labels_and_launch_policies_follow_semantic_capabilities() {
        let win = PlatformCapabilities::windows_desktop();
        let mac = PlatformCapabilities::macos_cocoa(true);
        let linux_x11 = PlatformCapabilities::linux_x11();
        let linux_wayland =
            PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable);

        assert_eq!(primary_shortcut_modifier_label_for(&mac), "Cmd");
        assert_eq!(primary_shortcut_modifier_label_for(&win), "Ctrl");
        assert_eq!(primary_shortcut_modifier_label_for(&linux_x11), "Ctrl");
        assert_eq!(primary_shortcut_modifier_label_for(&linux_wayland), "Ctrl");

        assert_eq!(platform_meta_key_label_for(&mac), "Cmd");
        assert_eq!(platform_meta_key_label_for(&win), "Win");
        assert_eq!(platform_meta_key_label_for(&linux_x11), "Win");

        assert!(should_remember_window_on_launch_for(&mac));
        assert!(!should_remember_window_on_launch_for(&win));
        assert!(!should_remember_window_on_launch_for(&linux_x11));

        assert!(uses_fixed_hover_popup_canvas_for(&win));
        assert!(!uses_fixed_hover_popup_canvas_for(&mac));
        assert!(!uses_fixed_hover_popup_canvas_for(&linux_x11));
        assert!(!uses_fixed_hover_popup_canvas_for(&linux_wayland));

        assert_eq!(
            hover_popup_canvas_size_for(&win, 260.0, 146.0, 340.0, 560.0),
            (340.0, 560.0)
        );
        assert_eq!(
            hover_popup_canvas_size_for(&mac, 260.0, 146.0, 340.0, 560.0),
            (260.0, 146.0)
        );
        assert_eq!(
            hover_popup_canvas_size_for(&linux_x11, 260.0, 146.0, 340.0, 560.0),
            (260.0, 146.0)
        );
    }

    #[test]
    fn focus_policies_follow_strict_os_foreground_focus_capability() {
        let strict = PlatformCapabilities::windows_desktop();
        let merged_mac = PlatformCapabilities::macos_cocoa(true);
        let merged_linux = PlatformCapabilities::linux_x11();

        assert!(!is_panel_initially_focused_for(&strict, false, false));
        assert!(is_panel_initially_focused_for(&merged_linux, false, false));
        assert!(!is_panel_initially_focused_for(&merged_linux, false, true));

        assert!(!needs_window_active_poll_for(&strict, false, false, true));
        assert!(needs_window_active_poll_for(&strict, false, false, false));
        assert!(needs_window_active_poll_for(
            &merged_mac,
            false,
            false,
            true
        ));

        assert!(!resolve_panel_focus_for(&strict, false, true, true));
        assert!(resolve_panel_focus_for(&strict, true, false, false));
        assert!(resolve_panel_focus_for(&merged_linux, false, true, false));
        assert!(resolve_panel_focus_for(&merged_mac, false, false, true));

        assert!(!should_poll_hover_preview_activation_for(&strict));
        assert!(should_poll_hover_preview_activation_for(&merged_mac));
        assert!(should_poll_hover_preview_activation_for(&merged_linux));
    }

    #[test]
    fn custom_capability_toggles_drive_policy_independently_of_os_family() {
        let mut synthetic = PlatformCapabilities::linux_x11();
        synthetic.strict_os_foreground_focus = true;
        synthetic.primary_modifier_is_command = true;
        synthetic.remember_window_on_launch = true;

        assert_eq!(primary_shortcut_modifier_label_for(&synthetic), "Cmd");
        assert_eq!(platform_meta_key_label_for(&synthetic), "Cmd");
        assert!(should_remember_window_on_launch_for(&synthetic));
        assert!(!resolve_panel_focus_for(&synthetic, false, true, true));
        assert!(!should_poll_hover_preview_activation_for(&synthetic));
    }

    #[test]
    fn main_panel_app_id_only_targets_native_wayland_compositor() {
        assert_eq!(
            resolve_main_panel_app_id("Wayland"),
            Some("clipboardx".to_owned())
        );
        assert_eq!(resolve_main_panel_app_id("X11"), None);
        assert_eq!(resolve_main_panel_app_id("headless"), None);
        assert_eq!(resolve_main_panel_app_id(""), None);
    }

    #[test]
    fn blur_dismiss_respects_settings_and_exemption_guards() {
        assert!(should_dismiss_on_blur(false, false));
        assert!(!should_dismiss_on_blur(true, false));
        assert!(!should_dismiss_on_blur(false, true));
        assert!(!should_dismiss_on_blur(true, true));
    }

    #[test]
    fn tiered_idle_reclamation_transitions_at_10s_and_60s() {
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(9)),
            None
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(10)),
            Some(IdleReclaimTier::LightReclaimed)
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(59)),
            None
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(60)),
            Some(IdleReclaimTier::DeepReclaimed)
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::DeepReclaimed, Duration::from_secs(600)),
            None
        );
    }

    #[test]
    fn standby_poll_interval_backs_off_progressively_while_idle() {
        assert_eq!(
            compute_standby_poll_interval(true, false, IdleReclaimTier::Active),
            Duration::from_millis(16)
        );
        assert_eq!(
            compute_standby_poll_interval(false, false, IdleReclaimTier::Active),
            Duration::from_millis(32)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::Active),
            Duration::from_millis(120)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::LightReclaimed),
            Duration::from_millis(240)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::DeepReclaimed),
            Duration::from_millis(360)
        );
    }

    #[test]
    fn tray_menu_closes_on_outside_click_and_strict_os_foreground_loss() {
        let early = Duration::from_millis(40);
        let after_click_grace = Duration::from_millis(100);
        let after_blur_grace = Duration::from_millis(260);

        assert!(!should_close_tray_menu(
            early,
            true,
            false,
            false,
            true,
            Some(false),
        ));
        assert!(should_close_tray_menu(
            after_click_grace,
            true,
            true,
            true,
            true,
            Some(false),
        ));
        assert!(!should_close_tray_menu(
            after_click_grace,
            true,
            true,
            true,
            true,
            Some(true),
        ));
        assert!(should_close_tray_menu(
            after_blur_grace,
            true,
            false,
            true,
            false,
            None,
        ));
        assert!(!should_close_tray_menu(
            after_blur_grace,
            true,
            true,
            true,
            false,
            None,
        ));
        assert!(!should_close_tray_menu(
            after_blur_grace,
            false,
            false,
            true,
            false,
            None,
        ));
        assert!(should_close_tray_menu(
            after_blur_grace,
            false,
            false,
            false,
            false,
            None,
        ));
    }
}
