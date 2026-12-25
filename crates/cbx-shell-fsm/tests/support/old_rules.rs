//! The dismissal rules of the polling shell, kept verbatim as the reference that
//! `focus_policy_properties` replays against [`cbx_shell_fsm::ShellFocusPolicy`].

use std::time::Duration;

use cbx_shell_fsm::{
    HoverExpandLockState, PanelFocusMode, TRAY_MENU_FOCUS_BLUR_GRACE_MS,
    TRAY_MENU_OUTSIDE_CLICK_GRACE_MS, should_promote_hover_expanded_to_focused,
};

/// Evaluates whether a focus-blur event should dismiss or collapse the main floating window.
pub const fn should_dismiss_on_blur(blur_exempt: bool, on_settings: bool) -> bool {
    !blur_exempt && !on_settings
}

/// Inputs deciding whether an unfocused full floating panel (`!now_focused && !in_capsule`)
/// should keep open, arm/advance blur debounce, or collapse into standby immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnfocusedPanelDismissInput {
    pub in_capsule: bool,
    pub closing_to_idle: bool,
    pub hover_expanded: bool,
    pub blur_exempt: bool,
    pub on_settings: bool,
    pub in_open_blur_suppress_window: bool,
    pub last_window_focused: bool,
    pub blur_debounce_elapsed: bool,
    pub clicked_outside: bool,
    pub outside_click_grace_elapsed: bool,
}

/// Disposition returned by [`evaluate_unfocused_panel_dismiss`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnfocusedDismissDecision {
    /// Panel stays open and clears any blur-debounce timestamp (`blur_exempt` / `on_settings`).
    ExemptResetFocus,
    /// Panel stays open without clearing existing focus/debounce state.
    KeepOpen,
    /// Panel was previously focused and just lost focus; arm or continue the 120ms blur debounce.
    ArmOrWaitBlurDebounce,
    /// Panel must collapse into capsule standby (or auto-hide) immediately.
    DismissNow,
}

/// Evaluates whether an unfocused full panel should dismiss into standby on blur or outside click.
///
/// Guarantees no deadlock sink state exists: even if an expanded history panel failed to acquire
/// OS foreground activation (`last_window_focused == false`, e.g. blocked by an OS foreground lock
/// during a screen-capture overlay), an explicit pointer click outside the panel and hover preview
/// dismisses it cleanly once the initial open grace window has elapsed.
pub const fn evaluate_unfocused_panel_dismiss(
    input: UnfocusedPanelDismissInput,
) -> UnfocusedDismissDecision {
    if !should_dismiss_on_blur(input.blur_exempt, input.on_settings) {
        return UnfocusedDismissDecision::ExemptResetFocus;
    }
    if input.in_capsule || input.closing_to_idle || input.in_open_blur_suppress_window {
        return UnfocusedDismissDecision::KeepOpen;
    }
    if input.hover_expanded {
        // Hover-expanded panels run without stealing OS foreground focus and normally collapse via
        // pointer-leave dwell; however, an explicit click outside all ClipboardX surfaces collapses
        // the panel immediately without waiting for the dwell timer.
        return if input.clicked_outside {
            UnfocusedDismissDecision::DismissNow
        } else {
            UnfocusedDismissDecision::KeepOpen
        };
    }
    if input.last_window_focused {
        if input.clicked_outside || input.blur_debounce_elapsed {
            UnfocusedDismissDecision::DismissNow
        } else {
            UnfocusedDismissDecision::ArmOrWaitBlurDebounce
        }
    } else if input.clicked_outside && input.outside_click_grace_elapsed {
        UnfocusedDismissDecision::DismissNow
    } else {
        UnfocusedDismissDecision::KeepOpen
    }
}

/// Inputs evaluating periodic keyboard-authority transitions for a visible panel running in
/// [`PanelFocusMode::PassiveOverlay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassiveOverlayPollInput {
    pub in_capsule: bool,
    pub closing_to_idle: bool,
    pub hover_expanded: bool,
    /// Explicit user window-pin toggle (`ws.is_window_pinned()`). Only an explicit user pin may
    /// transition into [`PanelFocusMode::PinnedBystander`].
    pub window_pinned: bool,
    /// Transient blur exemptions (native modal dialog, active borderless resize, open context menu,
    /// held summon trigger). These keep the panel alive in [`PanelFocusMode::PassiveOverlay`]
    /// without ever disarming passive keyboard capture into a split-brain unfocused state.
    pub transient_blur_exempt: bool,
    pub on_settings: bool,
    pub in_open_blur_suppress_window: bool,
    pub clicked_outside: bool,
    pub outside_click_grace_elapsed: bool,
    pub has_anchor_target: bool,
    pub anchor_still_foreground: bool,
    pub anchor_switch_grace_elapsed: bool,
}

/// Exhaustive periodic decision for a panel running in [`PanelFocusMode::PassiveOverlay`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassiveOverlayPollDecision {
    /// Keep the panel visible and retain passive keyboard hook capture.
    KeepPassiveHooked,
    /// Disarm passive keyboard capture and immediately dismiss the panel into standby/hide.
    DismissToStandby,
    /// User explicitly pinned the panel (`window_pinned == true`) and interacted with an external
    /// window: disarm passive keyboard capture and enter [`PanelFocusMode::PinnedBystander`].
    YieldPinnedToBystander,
}

/// Evaluates the periodic poll transition for a visible panel in [`PanelFocusMode::PassiveOverlay`],
/// guaranteeing zero split-brain states where an unpinned panel stays visible without keyboard routing.
pub const fn evaluate_passive_overlay_poll(
    input: PassiveOverlayPollInput,
) -> PassiveOverlayPollDecision {
    if input.on_settings
        || input.in_capsule
        || input.closing_to_idle
        || input.in_open_blur_suppress_window
        || input.transient_blur_exempt
    {
        return PassiveOverlayPollDecision::KeepPassiveHooked;
    }

    let external_activity = (input.clicked_outside
        && (input.hover_expanded || input.outside_click_grace_elapsed))
        || (!input.hover_expanded
            && input.has_anchor_target
            && input.anchor_switch_grace_elapsed
            && !input.anchor_still_foreground);

    if !external_activity {
        return PassiveOverlayPollDecision::KeepPassiveHooked;
    }

    if input.window_pinned {
        PassiveOverlayPollDecision::YieldPinnedToBystander
    } else {
        PassiveOverlayPollDecision::DismissToStandby
    }
}

/// Inputs deciding whether a periodic focus-poll tick should close transient popovers inside an
/// expanded floating panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransientPopoverPollInput {
    pub in_capsule: bool,
    pub closing_to_idle: bool,
    pub hover_expanded: bool,
    pub focus_mode: PanelFocusMode,
    pub passive_hook_supported: bool,
    pub now_focused: bool,
    pub last_window_focused: bool,
    pub in_open_blur_suppress_window: bool,
    pub clicked_outside: bool,
    pub has_anchor_target: bool,
    pub anchor_still_foreground: bool,
    pub anchor_switch_grace_elapsed: bool,
}

/// Evaluates whether a periodic focus-poll tick must dismiss transient popovers.
///
/// In [`PanelFocusMode::PassiveOverlay`] and capsule hover-expanded states, `now_focused == false`
/// is the expected non-activating steady state rather than a focus-loss event, so popovers and
/// dual-pane batch controls must remain open until an explicit outside pointer press or external
/// foreground window switch occurs.
pub const fn should_dismiss_transient_popovers_on_poll(input: TransientPopoverPollInput) -> bool {
    if input.in_capsule || input.closing_to_idle {
        return false;
    }
    if input.clicked_outside {
        return true;
    }
    if input.now_focused || input.in_open_blur_suppress_window {
        return false;
    }
    if matches!(input.focus_mode, PanelFocusMode::PassiveOverlay) && input.passive_hook_supported {
        return !input.hover_expanded
            && input.has_anchor_target
            && input.anchor_switch_grace_elapsed
            && !input.anchor_still_foreground;
    }
    if input.hover_expanded {
        return false;
    }
    input.last_window_focused
}

/// Inputs deciding whether a hover-expanded panel should collapse back into the standby capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverExpandedCollapseInput {
    pub lock: HoverExpandLockState,
    pub already_closing: bool,
    pub pointer_over_any_surface: bool,
    pub elapsed_since_leave: Option<Duration>,
    pub collapse_delay: Duration,
}

/// Evaluates whether a hover-expanded full panel should collapse back to the mini-capsule now.
///
/// Even if the process passively holds OS foreground focus, leaving the main panel, hover preview,
/// and external context menu surfaces for at least `collapse_delay` collapses the panel cleanly
/// whenever the user has not explicitly locked focus via [`should_promote_hover_expanded_to_focused`].
pub fn should_collapse_hover_expanded_panel(input: HoverExpandedCollapseInput) -> bool {
    if !input.lock.hover_expanded
        || should_promote_hover_expanded_to_focused(input.lock)
        || input.already_closing
        || input.pointer_over_any_surface
    {
        return false;
    }
    input
        .elapsed_since_leave
        .is_some_and(|elapsed| elapsed >= input.collapse_delay)
}

fn is_outside_menu_press(elapsed: Duration, pressed: bool, cursor_over: Option<bool>) -> bool {
    elapsed >= Duration::from_millis(TRAY_MENU_OUTSIDE_CLICK_GRACE_MS)
        && pressed
        && cursor_over == Some(false)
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
    if is_outside_menu_press(elapsed, mouse_just_pressed, cursor_over_tray) {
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

/// Inputs governing whether the standalone slim-mode external context menu should close on a
/// focus-polling tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalContextMenuCloseInput {
    pub elapsed: Duration,
    pub non_activating: bool,
    pub transient_target_alive: bool,
    pub strict_os_fg: bool,
    pub os_fg: bool,
    pub popup_active: bool,
    pub main_active: bool,
    pub mouse_just_pressed: bool,
    pub cursor_over_popup: Option<bool>,
}

/// Evaluates whether the standalone external context-menu popup should dismiss on the current tick.
///
/// Key invariants across Windows, macOS (`NonactivatingPanel`), and Linux:
/// 1. Outside clicks only dismiss after [`TRAY_MENU_OUTSIDE_CLICK_GRACE_MS`] so the opening
///    right-click release/bounce never kills a freshly opened menu.
/// 2. In `non_activating` mode (passive overlay or hover-expanded capsule), dismissal occurs only
///    on outside clicks or when focus moves to a *different* external application (`!os_fg &&
///    !transient_target_alive`)—never when ClipboardX itself holds foreground.
/// 3. In activating mode, the companion main panel stays open right beside the popup; keeping
///    either the popup or the main panel active while our own process owns OS foreground (`os_fg`)
///    must never dismiss the menu.
pub fn should_close_external_context_menu(input: ExternalContextMenuCloseInput) -> bool {
    if input.non_activating {
        return is_outside_menu_press(
            input.elapsed,
            input.mouse_just_pressed,
            input.cursor_over_popup,
        ) || (input.elapsed >= Duration::from_millis(TRAY_MENU_FOCUS_BLUR_GRACE_MS)
            && !input.os_fg
            && !input.transient_target_alive);
    }
    should_close_tray_menu(
        input.elapsed,
        input.strict_os_fg,
        input.os_fg,
        input.popup_active || input.main_active,
        input.mouse_just_pressed,
        input.cursor_over_popup,
    )
}
