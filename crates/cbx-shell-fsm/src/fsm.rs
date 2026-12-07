//! Pure-functional window shell lifecycle, surface, focus, blur, and standby state machine.
//!
//! Models every floating panel transition as a deterministic pure function
//! `(&mut ShellFsm, ShellEvent) -> Vec<ShellEffect>` without OS calls, timers, or UI toolkit handles.

use std::time::Duration;

use cbx_model::{FilterTab, PlatformCapabilities, WindowBlurBehavior};

use crate::focus_stack::{EscResolution, FocusStack, FocusTarget};
use crate::hover_corridor::{FullscreenCapsuleAction, evaluate_fullscreen_capsule_action};
use crate::policy::{
    IdleReclaimTier, is_panel_initially_focused_for, next_idle_reclaim_tier,
    resolve_panel_focus_for, should_dismiss_on_blur,
};

/// Initial post-open guard window (milliseconds) suppressing transient OS activation jitter.
pub const OPEN_BLUR_SUPPRESS_MS: u64 = 380;

/// Debounce window (milliseconds) before an unfocused active panel collapses into standby.
pub const BLUR_DEBOUNCE_MS: u64 = 120;

/// Minimum elapsed time (milliseconds) after opening behind an OS foreground lock before an
/// outside mouse click is allowed to dismiss the awaiting panel.
pub const FOREGROUND_LOCK_CLICK_GRACE_MS: u64 = 600;

/// Guard window (milliseconds) suppressing unintended focus re-expansion right after paste standby.
pub const PASTE_SUPPRESS_FOCUS_EXPAND_MS: u64 = 420;

/// Guard window (milliseconds) suppressing unintended focus re-expansion after toggling standby.
pub const TOGGLE_HIDE_SUPPRESS_FOCUS_EXPAND_MS: u64 = 360;

/// Guard window (milliseconds) suppressing unintended focus re-expansion after fullscreen exit.
pub const FULLSCREEN_RESTORE_SUPPRESS_FOCUS_EXPAND_MS: u64 = 600;

/// Lifecycle stage of the floating ClipboardX shell window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelLifecycle {
    /// Window is completely hidden or not yet created (`AutoHide` standby).
    Hidden,
    /// Panel has been presented and is settling initial OS/toolkit focus activation.
    Opening {
        awaiting_initial_focus: bool,
        opened_at_ms: u64,
    },
    /// Panel is visibly open and actively focused.
    VisibleFocused,
    /// Window is parked as the compact edge-docked or free mini-capsule.
    DockedCapsuleIdle { hidden_for_fullscreen: bool },
    /// Transitional collapse/hide stage converging into `Hidden` or `DockedCapsuleIdle`.
    Hiding,
}

impl PanelLifecycle {
    /// Returns `true` when the full workspace panel (history, vault, or settings) is visibly open.
    pub const fn is_panel_visible(self) -> bool {
        matches!(self, Self::Opening { .. } | Self::VisibleFocused)
    }

    /// Returns `true` when the shell is resting in quiet standby (`Hidden` or `DockedCapsuleIdle`).
    pub const fn is_quiet_standby(self) -> bool {
        matches!(self, Self::Hidden | Self::DockedCapsuleIdle { .. })
    }
}

/// Active content surface rendered inside the floating panel shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PanelSurfaceMode {
    SlimList,
    #[default]
    DualWorkspace,
    InlineSettings,
}

impl PanelSurfaceMode {
    pub const fn is_settings(self) -> bool {
        matches!(self, Self::InlineSettings)
    }

    pub const fn is_slim(self) -> bool {
        matches!(self, Self::SlimList)
    }
}

/// Pure input events driving [`ShellFsm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    TogglePanel {
        compact_override: Option<bool>,
        default_slim: bool,
        active_tab: FilterTab,
        vault_unlocked: bool,
        now_ms: u64,
    },
    ShowPanel {
        surface: PanelSurfaceMode,
        active_tab: FilterTab,
        vault_unlocked: bool,
        now_ms: u64,
    },
    HidePanel {
        now_ms: u64,
    },
    ToggleCompactSurface,
    OpenSettings {
        now_ms: u64,
    },
    CloseSettings {
        active_tab: FilterTab,
        vault_unlocked: bool,
        now_ms: u64,
    },
    SetPinnedOnTop(bool),
    EnterModalDialog,
    ExitModalDialog,
    SetBlurBehavior {
        blur_behavior: WindowBlurBehavior,
        hide_capsule_in_fullscreen: bool,
    },
    FocusPollTick {
        now_ms: u64,
        os_fg: bool,
        main_active: bool,
        preview_active: bool,
        cursor_over_panel: Option<bool>,
        mouse_just_pressed: bool,
        has_visual_rect: bool,
    },
    CapsuleExpandRequested {
        active_tab: FilterTab,
        vault_unlocked: bool,
        now_ms: u64,
    },
    PasteCompleted {
        now_ms: u64,
    },
    FullscreenPollTick {
        fullscreen_active: bool,
        now_ms: u64,
    },
    PushFocus(FocusTarget),
    RemoveFocus(FocusTarget),
    EscPressed {
        has_search_query: bool,
        now_ms: u64,
    },
    IdlePollTick {
        quiet_elapsed_ms: u64,
    },
}

/// Pure data side-effects emitted by [`ShellFsm::step`] for execution by the platform/UI shell host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEffect {
    /// Captures the currently focused external OS foreground window before activating ClipboardX.
    RememberExternalForeground,
    /// Opens or activates the main floating panel in `surface` mode.
    PresentPanel {
        surface: PanelSurfaceMode,
        keep_topmost: bool,
    },
    /// Transitions an already-visible panel to a different surface mode.
    SwitchSurface(PanelSurfaceMode),
    /// Collapses the floating panel into the docked mini-capsule standby stage.
    EnterCapsuleStandby,
    /// Hides or destroys the floating panel window completely.
    HidePanelWindow,
    /// Restores the docked mini-capsule window after a fullscreen application exits.
    RestoreCapsuleWindow,
    /// Synchronizes the window's native always-on-top z-order attribute.
    SyncWindowTopmost(bool),
    /// Hides or cancels the external hover preview popup.
    CloseHoverPreview,
    /// Closes the custom tray context menu popup.
    CloseTrayMenu,
    /// Immediately dismisses transient in-panel popovers (context menus, group dropdowns).
    DismissTransientPopovers,
    /// Focuses the given keyboard target inside the active workspace.
    ApplyFocus(FocusTarget),
    /// Clears the active search input text.
    ClearSearchQuery,
    /// Restores OS foreground focus to the previously remembered external application.
    RestorePreviousForeground,
    /// Dispatches any pending synthetic auto-paste sequence after foreground restoration.
    DispatchPendingAutoPaste,
    /// Executes progressive standby memory reclamation for `IdleReclaimTier`.
    ReclaimIdleMemory(IdleReclaimTier),
}

/// Pure-functional window shell state machine.
#[derive(Debug, Clone, PartialEq)]
pub struct ShellFsm {
    caps: PlatformCapabilities,
    lifecycle: PanelLifecycle,
    surface: PanelSurfaceMode,
    prev_non_settings_surface: PanelSurfaceMode,
    pinned_on_top: bool,
    modal_dialog_depth: u32,
    blur_behavior: WindowBlurBehavior,
    hide_capsule_in_fullscreen: bool,
    blur_started_at_ms: Option<u64>,
    suppress_blur_until_ms: Option<u64>,
    suppress_focus_expand_until_ms: Option<u64>,
    idle_tier: IdleReclaimTier,
    focus_stack: FocusStack,
}

impl Default for ShellFsm {
    fn default() -> Self {
        Self::with_capabilities(PlatformCapabilities::windows_desktop())
    }
}

impl ShellFsm {
    /// Constructs a new [`ShellFsm`] configured with explicit capabilities and initial preferences.
    pub fn new(
        caps: PlatformCapabilities,
        blur_behavior: WindowBlurBehavior,
        hide_capsule_in_fullscreen: bool,
        default_slim: bool,
    ) -> Self {
        let initial_surface = if default_slim {
            PanelSurfaceMode::SlimList
        } else {
            PanelSurfaceMode::DualWorkspace
        };
        Self {
            caps,
            lifecycle: PanelLifecycle::Hidden,
            surface: initial_surface,
            prev_non_settings_surface: initial_surface,
            pinned_on_top: false,
            modal_dialog_depth: 0,
            blur_behavior,
            hide_capsule_in_fullscreen,
            blur_started_at_ms: None,
            suppress_blur_until_ms: None,
            suppress_focus_expand_until_ms: None,
            idle_tier: IdleReclaimTier::Active,
            focus_stack: FocusStack::new(FocusTarget::SearchInput),
        }
    }

    /// Constructs a new [`ShellFsm`] for `caps` with default capsule blur and dual-pane settings.
    pub fn with_capabilities(caps: PlatformCapabilities) -> Self {
        Self::new(caps, WindowBlurBehavior::DockRightCapsule, true, false)
    }

    pub const fn capabilities(&self) -> &PlatformCapabilities {
        &self.caps
    }

    pub const fn lifecycle(&self) -> PanelLifecycle {
        self.lifecycle
    }

    pub const fn surface(&self) -> PanelSurfaceMode {
        self.surface
    }

    pub const fn prev_non_settings_surface(&self) -> PanelSurfaceMode {
        self.prev_non_settings_surface
    }

    pub const fn pinned_on_top(&self) -> bool {
        self.pinned_on_top
    }

    pub const fn modal_dialog_depth(&self) -> u32 {
        self.modal_dialog_depth
    }

    pub const fn blur_behavior(&self) -> WindowBlurBehavior {
        self.blur_behavior
    }

    pub const fn hide_capsule_in_fullscreen(&self) -> bool {
        self.hide_capsule_in_fullscreen
    }

    pub const fn blur_started_at_ms(&self) -> Option<u64> {
        self.blur_started_at_ms
    }

    pub const fn suppress_blur_until_ms(&self) -> Option<u64> {
        self.suppress_blur_until_ms
    }

    pub const fn suppress_focus_expand_until_ms(&self) -> Option<u64> {
        self.suppress_focus_expand_until_ms
    }

    pub const fn idle_tier(&self) -> IdleReclaimTier {
        self.idle_tier
    }

    pub const fn focus_stack(&self) -> &FocusStack {
        &self.focus_stack
    }

    pub fn current_focus(&self) -> FocusTarget {
        self.focus_stack.current()
    }

    pub const fn is_panel_visible(&self) -> bool {
        self.lifecycle.is_panel_visible()
    }

    pub const fn is_blur_exempt(&self) -> bool {
        self.pinned_on_top || self.modal_dialog_depth > 0 || self.surface.is_settings()
    }

    pub const fn should_keep_window_topmost(&self) -> bool {
        self.pinned_on_top || !matches!(self.blur_behavior, WindowBlurBehavior::AutoHide)
    }

    /// Advances the shell state machine by one [`ShellEvent`] and returns the ordered side-effects.
    pub fn step(&mut self, event: ShellEvent) -> Vec<ShellEffect> {
        let mut effects = Vec::new();
        match event {
            ShellEvent::TogglePanel {
                compact_override,
                default_slim,
                active_tab,
                vault_unlocked,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                if self.lifecycle.is_panel_visible() {
                    self.enter_standby(
                        now_ms,
                        Some(TOGGLE_HIDE_SUPPRESS_FOCUS_EXPAND_MS),
                        &mut effects,
                    );
                } else {
                    let use_slim = compact_override.unwrap_or(default_slim);
                    let target_surface = if use_slim {
                        PanelSurfaceMode::SlimList
                    } else {
                        PanelSurfaceMode::DualWorkspace
                    };
                    self.open_with_surface(
                        target_surface,
                        active_tab,
                        vault_unlocked,
                        now_ms,
                        &mut effects,
                    );
                }
            }
            ShellEvent::ShowPanel {
                surface,
                active_tab,
                vault_unlocked,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                self.open_with_surface(surface, active_tab, vault_unlocked, now_ms, &mut effects);
            }
            ShellEvent::HidePanel { now_ms } => {
                self.reconcile_clock(now_ms);
                if self.pinned_on_top {
                    self.pinned_on_top = false;
                }
                if self.surface == PanelSurfaceMode::InlineSettings {
                    self.surface = self.sanitized_non_settings_surface();
                    self.focus_stack.replace_root(FocusTarget::SearchInput);
                }
                if self.lifecycle != PanelLifecycle::Hidden {
                    self.enter_standby(
                        now_ms,
                        Some(TOGGLE_HIDE_SUPPRESS_FOCUS_EXPAND_MS),
                        &mut effects,
                    );
                    effects.push(ShellEffect::RestorePreviousForeground);
                }
            }
            ShellEvent::ToggleCompactSurface => {
                let flipped = match self.sanitized_non_settings_surface() {
                    PanelSurfaceMode::SlimList => PanelSurfaceMode::DualWorkspace,
                    PanelSurfaceMode::DualWorkspace | PanelSurfaceMode::InlineSettings => {
                        PanelSurfaceMode::SlimList
                    }
                };
                self.prev_non_settings_surface = flipped;
                if self.surface != PanelSurfaceMode::InlineSettings {
                    self.surface = flipped;
                    if self.lifecycle.is_panel_visible() {
                        effects.push(ShellEffect::CloseHoverPreview);
                        effects.push(ShellEffect::SwitchSurface(flipped));
                    }
                }
            }
            ShellEvent::OpenSettings { now_ms } => {
                self.reconcile_clock(now_ms);
                let was_visible = self.lifecycle.is_panel_visible();
                if self.surface != PanelSurfaceMode::InlineSettings {
                    self.prev_non_settings_surface = self.surface;
                }
                self.surface = PanelSurfaceMode::InlineSettings;
                self.idle_tier = IdleReclaimTier::Active;
                self.blur_started_at_ms = None;
                self.suppress_blur_until_ms = Some(now_ms.saturating_add(OPEN_BLUR_SUPPRESS_MS));
                self.suppress_focus_expand_until_ms = None;

                if was_visible {
                    self.focus_stack.push(FocusTarget::SettingsPanel);
                    effects.push(ShellEffect::CloseHoverPreview);
                    effects.push(ShellEffect::CloseTrayMenu);
                    effects.push(ShellEffect::SwitchSurface(PanelSurfaceMode::InlineSettings));
                    effects.push(ShellEffect::ApplyFocus(FocusTarget::SettingsPanel));
                } else {
                    self.focus_stack = FocusStack::new(FocusTarget::SettingsPanel);
                    self.lifecycle = PanelLifecycle::Opening {
                        awaiting_initial_focus: true,
                        opened_at_ms: now_ms,
                    };
                    effects.push(ShellEffect::RememberExternalForeground);
                    effects.push(ShellEffect::CloseHoverPreview);
                    effects.push(ShellEffect::CloseTrayMenu);
                    effects.push(ShellEffect::PresentPanel {
                        surface: PanelSurfaceMode::InlineSettings,
                        keep_topmost: self.should_keep_window_topmost(),
                    });
                    effects.push(ShellEffect::ApplyFocus(FocusTarget::SettingsPanel));
                }
            }
            ShellEvent::CloseSettings {
                active_tab,
                vault_unlocked,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                self.blur_started_at_ms = None;
                if self.surface == PanelSurfaceMode::InlineSettings {
                    let restored = self.sanitized_non_settings_surface();
                    self.surface = restored;
                    let focus = self
                        .focus_stack
                        .reset_for_panel_open(active_tab, vault_unlocked);
                    if self.lifecycle.is_panel_visible() {
                        effects.push(ShellEffect::SwitchSurface(restored));
                        effects.push(ShellEffect::ApplyFocus(focus));
                    }
                } else if self
                    .focus_stack
                    .as_slice()
                    .contains(&FocusTarget::SettingsPanel)
                {
                    let focus = self.focus_stack.remove(FocusTarget::SettingsPanel);
                    if self.lifecycle.is_panel_visible() {
                        effects.push(ShellEffect::ApplyFocus(focus));
                    }
                }
            }
            ShellEvent::SetPinnedOnTop(pinned) => {
                self.pinned_on_top = pinned;
                if pinned {
                    self.blur_started_at_ms = None;
                }
                if self.lifecycle != PanelLifecycle::Hidden {
                    effects.push(ShellEffect::SyncWindowTopmost(
                        self.should_keep_window_topmost(),
                    ));
                }
            }
            ShellEvent::EnterModalDialog => {
                self.modal_dialog_depth = self.modal_dialog_depth.saturating_add(1);
                self.blur_started_at_ms = None;
            }
            ShellEvent::ExitModalDialog => {
                self.modal_dialog_depth = self.modal_dialog_depth.saturating_sub(1);
                self.blur_started_at_ms = None;
            }
            ShellEvent::SetBlurBehavior {
                blur_behavior,
                hide_capsule_in_fullscreen,
            } => {
                self.blur_behavior = blur_behavior;
                self.hide_capsule_in_fullscreen = hide_capsule_in_fullscreen;

                if let PanelLifecycle::DockedCapsuleIdle {
                    hidden_for_fullscreen,
                } = self.lifecycle
                {
                    match blur_behavior {
                        WindowBlurBehavior::AutoHide => {
                            self.lifecycle = PanelLifecycle::Hidden;
                            if !hidden_for_fullscreen {
                                effects.push(ShellEffect::HidePanelWindow);
                            }
                        }
                        WindowBlurBehavior::DockRightCapsule => {
                            if !hide_capsule_in_fullscreen && hidden_for_fullscreen {
                                self.lifecycle = PanelLifecycle::DockedCapsuleIdle {
                                    hidden_for_fullscreen: false,
                                };
                                effects.push(ShellEffect::RestoreCapsuleWindow);
                            }
                        }
                    }
                } else if self.lifecycle.is_panel_visible() {
                    effects.push(ShellEffect::SyncWindowTopmost(
                        self.should_keep_window_topmost(),
                    ));
                }
            }
            ShellEvent::FocusPollTick {
                now_ms,
                os_fg,
                main_active,
                preview_active,
                cursor_over_panel,
                mouse_just_pressed,
                has_visual_rect,
            } => {
                self.handle_focus_poll_tick(
                    now_ms,
                    os_fg,
                    main_active,
                    preview_active,
                    cursor_over_panel,
                    mouse_just_pressed,
                    has_visual_rect,
                    &mut effects,
                );
            }
            ShellEvent::CapsuleExpandRequested {
                active_tab,
                vault_unlocked,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                let target_surface = self.sanitized_non_settings_surface();
                self.open_with_surface(
                    target_surface,
                    active_tab,
                    vault_unlocked,
                    now_ms,
                    &mut effects,
                );
            }
            ShellEvent::PasteCompleted { now_ms } => {
                self.reconcile_clock(now_ms);
                effects.push(ShellEffect::CloseHoverPreview);
                if !self.pinned_on_top {
                    self.enter_standby(now_ms, Some(PASTE_SUPPRESS_FOCUS_EXPAND_MS), &mut effects);
                }
                effects.push(ShellEffect::RestorePreviousForeground);
                effects.push(ShellEffect::DispatchPendingAutoPaste);
            }
            ShellEvent::FullscreenPollTick {
                fullscreen_active,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                if let PanelLifecycle::DockedCapsuleIdle {
                    hidden_for_fullscreen,
                } = self.lifecycle
                {
                    let action = evaluate_fullscreen_capsule_action(
                        self.hide_capsule_in_fullscreen,
                        self.blur_behavior,
                        !hidden_for_fullscreen,
                        hidden_for_fullscreen,
                        fullscreen_active,
                    );
                    match action {
                        FullscreenCapsuleAction::None => {}
                        FullscreenCapsuleAction::HideCapsule => {
                            self.lifecycle = PanelLifecycle::DockedCapsuleIdle {
                                hidden_for_fullscreen: true,
                            };
                            effects.push(ShellEffect::HidePanelWindow);
                        }
                        FullscreenCapsuleAction::RestoreCapsule => {
                            self.lifecycle = PanelLifecycle::DockedCapsuleIdle {
                                hidden_for_fullscreen: false,
                            };
                            self.suppress_focus_expand_until_ms = Some(
                                now_ms.saturating_add(FULLSCREEN_RESTORE_SUPPRESS_FOCUS_EXPAND_MS),
                            );
                            effects.push(ShellEffect::RestoreCapsuleWindow);
                        }
                    }
                }
            }
            ShellEvent::PushFocus(target) => {
                self.focus_stack.push(target);
                effects.push(ShellEffect::ApplyFocus(target));
            }
            ShellEvent::RemoveFocus(target) => {
                let current = self.focus_stack.remove(target);
                effects.push(ShellEffect::ApplyFocus(current));
            }
            ShellEvent::EscPressed {
                has_search_query,
                now_ms,
            } => {
                self.reconcile_clock(now_ms);
                match self.focus_stack.handle_escape(has_search_query) {
                    EscResolution::ClearSearch => {
                        effects.push(ShellEffect::ClearSearchQuery);
                    }
                    EscResolution::RestoredFocus(restored) => {
                        if self.surface == PanelSurfaceMode::InlineSettings
                            && restored != FocusTarget::SettingsPanel
                            && !self
                                .focus_stack
                                .as_slice()
                                .contains(&FocusTarget::SettingsPanel)
                        {
                            let non_settings = self.sanitized_non_settings_surface();
                            self.surface = non_settings;
                            if self.lifecycle.is_panel_visible() {
                                effects.push(ShellEffect::SwitchSurface(non_settings));
                            }
                        }
                        effects.push(ShellEffect::ApplyFocus(restored));
                    }
                    EscResolution::DismissPanel => {
                        if self.surface == PanelSurfaceMode::InlineSettings {
                            self.surface = self.sanitized_non_settings_surface();
                            self.focus_stack.replace_root(FocusTarget::SearchInput);
                        }
                        if self.lifecycle.is_panel_visible()
                            || self.lifecycle == PanelLifecycle::Hiding
                        {
                            self.enter_standby(
                                now_ms,
                                Some(TOGGLE_HIDE_SUPPRESS_FOCUS_EXPAND_MS),
                                &mut effects,
                            );
                            effects.push(ShellEffect::RestorePreviousForeground);
                        }
                    }
                }
            }
            ShellEvent::IdlePollTick { quiet_elapsed_ms } => {
                if self.lifecycle.is_quiet_standby()
                    && let Some(next_tier) = next_idle_reclaim_tier(
                        self.idle_tier,
                        Duration::from_millis(quiet_elapsed_ms),
                    )
                {
                    self.idle_tier = next_tier;
                    effects.push(ShellEffect::ReclaimIdleMemory(next_tier));
                }
            }
        }
        effects
    }

    fn sanitized_non_settings_surface(&self) -> PanelSurfaceMode {
        match self.prev_non_settings_surface {
            PanelSurfaceMode::SlimList => PanelSurfaceMode::SlimList,
            PanelSurfaceMode::DualWorkspace | PanelSurfaceMode::InlineSettings => {
                PanelSurfaceMode::DualWorkspace
            }
        }
    }

    fn open_with_surface(
        &mut self,
        surface: PanelSurfaceMode,
        active_tab: FilterTab,
        vault_unlocked: bool,
        now_ms: u64,
        effects: &mut Vec<ShellEffect>,
    ) {
        let was_visible = self.lifecycle.is_panel_visible();
        self.idle_tier = IdleReclaimTier::Active;
        self.blur_started_at_ms = None;
        self.suppress_blur_until_ms = Some(now_ms.saturating_add(OPEN_BLUR_SUPPRESS_MS));
        self.suppress_focus_expand_until_ms = None;

        let focus = if surface == PanelSurfaceMode::InlineSettings {
            if self.surface != PanelSurfaceMode::InlineSettings {
                self.prev_non_settings_surface = self.surface;
            }
            self.surface = PanelSurfaceMode::InlineSettings;
            self.focus_stack = FocusStack::new(FocusTarget::SettingsPanel);
            FocusTarget::SettingsPanel
        } else {
            self.surface = surface;
            self.prev_non_settings_surface = surface;
            self.focus_stack
                .reset_for_panel_open(active_tab, vault_unlocked)
        };

        if self.lifecycle != PanelLifecycle::VisibleFocused {
            self.lifecycle = PanelLifecycle::Opening {
                awaiting_initial_focus: true,
                opened_at_ms: now_ms,
            };
        }

        if !was_visible {
            effects.push(ShellEffect::RememberExternalForeground);
        }
        effects.push(ShellEffect::CloseHoverPreview);
        effects.push(ShellEffect::CloseTrayMenu);
        effects.push(ShellEffect::PresentPanel {
            surface: self.surface,
            keep_topmost: self.should_keep_window_topmost(),
        });
        effects.push(ShellEffect::ApplyFocus(focus));
    }

    fn enter_standby(
        &mut self,
        now_ms: u64,
        suppress_expand_ms: Option<u64>,
        effects: &mut Vec<ShellEffect>,
    ) {
        self.blur_started_at_ms = None;
        self.idle_tier = IdleReclaimTier::Active;
        if let Some(guard_ms) = suppress_expand_ms {
            self.suppress_focus_expand_until_ms = Some(now_ms.saturating_add(guard_ms));
        }

        if !effects.contains(&ShellEffect::CloseHoverPreview) {
            effects.push(ShellEffect::CloseHoverPreview);
        }

        match self.blur_behavior {
            WindowBlurBehavior::AutoHide => {
                self.lifecycle = PanelLifecycle::Hidden;
                effects.push(ShellEffect::HidePanelWindow);
            }
            WindowBlurBehavior::DockRightCapsule => {
                self.lifecycle = PanelLifecycle::DockedCapsuleIdle {
                    hidden_for_fullscreen: false,
                };
                effects.push(ShellEffect::EnterCapsuleStandby);
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Focus poll evaluation consumes distinct OS and toolkit focus signals directly"
    )]
    fn handle_focus_poll_tick(
        &mut self,
        now_ms: u64,
        os_fg: bool,
        main_active: bool,
        preview_active: bool,
        cursor_over_panel: Option<bool>,
        mouse_just_pressed: bool,
        has_visual_rect: bool,
        effects: &mut Vec<ShellEffect>,
    ) {
        self.reconcile_clock(now_ms);

        match self.lifecycle {
            PanelLifecycle::Hidden => return,
            PanelLifecycle::Hiding => {
                self.enter_standby(now_ms, None, effects);
                return;
            }
            PanelLifecycle::DockedCapsuleIdle { .. } => {
                return;
            }
            PanelLifecycle::Opening {
                mut awaiting_initial_focus,
                opened_at_ms,
            } => {
                if awaiting_initial_focus
                    && !mouse_just_pressed
                    && now_ms.saturating_sub(opened_at_ms) < OPEN_BLUR_SUPPRESS_MS
                    && is_panel_initially_focused_for(&self.caps, os_fg, has_visual_rect)
                {
                    awaiting_initial_focus = false;
                    self.lifecycle = PanelLifecycle::Opening {
                        awaiting_initial_focus,
                        opened_at_ms,
                    };
                }
            }
            PanelLifecycle::VisibleFocused => {}
        }

        let now_focused = resolve_panel_focus_for(&self.caps, os_fg, main_active, preview_active);
        let clicked_outside = mouse_just_pressed && cursor_over_panel == Some(false);

        if clicked_outside || !now_focused {
            effects.push(ShellEffect::DismissTransientPopovers);
            if self.focus_stack.current() == FocusTarget::ContextPopover {
                let next = self.focus_stack.remove(FocusTarget::ContextPopover);
                effects.push(ShellEffect::ApplyFocus(next));
            }
        }

        if now_focused {
            self.blur_started_at_ms = None;
            self.lifecycle = PanelLifecycle::VisibleFocused;
            return;
        }

        let blur_exempt = self.pinned_on_top || self.modal_dialog_depth > 0;
        let on_settings = self.surface == PanelSurfaceMode::InlineSettings;
        if !should_dismiss_on_blur(blur_exempt, on_settings) {
            self.blur_started_at_ms = None;
            return;
        }

        if self
            .suppress_blur_until_ms
            .is_some_and(|until| now_ms < until)
        {
            return;
        }

        match self.lifecycle {
            PanelLifecycle::VisibleFocused
            | PanelLifecycle::Opening {
                awaiting_initial_focus: false,
                ..
            } => {
                if clicked_outside {
                    self.enter_standby(now_ms, None, effects);
                    return;
                }
                let blur_since = *self.blur_started_at_ms.get_or_insert(now_ms);
                if now_ms.saturating_sub(blur_since) >= BLUR_DEBOUNCE_MS {
                    self.enter_standby(now_ms, None, effects);
                }
            }
            PanelLifecycle::Opening {
                awaiting_initial_focus: true,
                opened_at_ms,
            } => {
                let grace_elapsed =
                    now_ms.saturating_sub(opened_at_ms) >= FOREGROUND_LOCK_CLICK_GRACE_MS;
                if grace_elapsed && clicked_outside {
                    self.enter_standby(now_ms, None, effects);
                }
            }
            PanelLifecycle::Hidden
            | PanelLifecycle::DockedCapsuleIdle { .. }
            | PanelLifecycle::Hiding => {}
        }
    }

    fn reconcile_clock(&mut self, now_ms: u64) {
        if let PanelLifecycle::Opening {
            awaiting_initial_focus,
            opened_at_ms,
        } = self.lifecycle
            && opened_at_ms > now_ms
        {
            self.lifecycle = PanelLifecycle::Opening {
                awaiting_initial_focus,
                opened_at_ms: now_ms,
            };
        }
        if let Some(blur_since) = self.blur_started_at_ms
            && blur_since > now_ms
        {
            self.blur_started_at_ms = Some(now_ms);
        }
        if let Some(until) = self.suppress_blur_until_ms {
            let max_until = now_ms.saturating_add(OPEN_BLUR_SUPPRESS_MS);
            if until > max_until {
                self.suppress_blur_until_ms = Some(max_until);
            }
        }
        if let Some(until) = self.suppress_focus_expand_until_ms {
            let max_until = now_ms.saturating_add(FULLSCREEN_RESTORE_SUPPRESS_FOCUS_EXPAND_MS);
            if until > max_until {
                self.suppress_focus_expand_until_ms = Some(max_until);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_show_and_blur_debounce_transition_between_visible_and_standby() {
        let mut fsm = ShellFsm::new(
            PlatformCapabilities::windows_desktop(),
            WindowBlurBehavior::DockRightCapsule,
            true,
            false,
        );
        assert_eq!(fsm.lifecycle(), PanelLifecycle::Hidden);

        let effects = fsm.step(ShellEvent::TogglePanel {
            compact_override: None,
            default_slim: false,
            active_tab: FilterTab::All,
            vault_unlocked: false,
            now_ms: 1_000,
        });
        assert!(fsm.is_panel_visible());
        assert_eq!(fsm.surface(), PanelSurfaceMode::DualWorkspace);
        assert_eq!(fsm.current_focus(), FocusTarget::SearchInput);
        assert!(effects.contains(&ShellEffect::RememberExternalForeground));

        // OS acquires foreground focus.
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 1_050,
            os_fg: true,
            main_active: true,
            preview_active: false,
            cursor_over_panel: Some(true),
            mouse_just_pressed: false,
            has_visual_rect: true,
        });
        assert_eq!(fsm.lifecycle(), PanelLifecycle::VisibleFocused);

        // Blur without click: debounces for 120ms after open blur guard expires (1_380ms).
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 1_500,
            os_fg: false,
            main_active: true, // ignored on strict_os_foreground_focus (Windows)
            preview_active: false,
            cursor_over_panel: None,
            mouse_just_pressed: false,
            has_visual_rect: true,
        });
        assert_eq!(fsm.lifecycle(), PanelLifecycle::VisibleFocused);

        let blur_effects = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 1_625,
            os_fg: false,
            main_active: true,
            preview_active: false,
            cursor_over_panel: None,
            mouse_just_pressed: false,
            has_visual_rect: true,
        });
        assert_eq!(
            fsm.lifecycle(),
            PanelLifecycle::DockedCapsuleIdle {
                hidden_for_fullscreen: false
            }
        );
        assert!(blur_effects.contains(&ShellEffect::EnterCapsuleStandby));
    }

    #[test]
    fn windows_foreground_lock_stays_open_until_600ms_outside_click() {
        let mut fsm = ShellFsm::with_capabilities(PlatformCapabilities::windows_desktop());
        let _ = fsm.step(ShellEvent::ShowPanel {
            surface: PanelSurfaceMode::SlimList,
            active_tab: FilterTab::Accounts,
            vault_unlocked: false,
            now_ms: 2_000,
        });
        assert_eq!(fsm.current_focus(), FocusTarget::VaultUnlockInput);

        // At +500ms (< 600ms), outside click does not collapse an awaiting panel.
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 2_500,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: true,
            has_visual_rect: true,
        });
        assert!(fsm.is_panel_visible());

        // At +700ms without click, still stays open behind ForegroundLock.
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 2_700,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: false,
            has_visual_rect: true,
        });
        assert!(fsm.is_panel_visible());

        // At +700ms with outside click, cleanly collapses to capsule standby.
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 2_710,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: true,
            has_visual_rect: true,
        });
        assert_eq!(
            fsm.lifecycle(),
            PanelLifecycle::DockedCapsuleIdle {
                hidden_for_fullscreen: false
            }
        );
    }

    #[test]
    fn settings_pin_and_modal_exempt_blur_while_outside_click_dismisses_popovers() {
        let mut fsm = ShellFsm::new(
            PlatformCapabilities::macos_cocoa(true),
            WindowBlurBehavior::AutoHide,
            true,
            false,
        );
        let _ = fsm.step(ShellEvent::ShowPanel {
            surface: PanelSurfaceMode::DualWorkspace,
            active_tab: FilterTab::All,
            vault_unlocked: true,
            now_ms: 100,
        });
        let _ = fsm.step(ShellEvent::SetPinnedOnTop(true));
        let _ = fsm.step(ShellEvent::PushFocus(FocusTarget::ContextPopover));

        let fx = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 900,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: true,
            has_visual_rect: true,
        });
        assert!(fx.contains(&ShellEffect::DismissTransientPopovers));
        assert!(fsm.is_panel_visible());
        assert_eq!(fsm.current_focus(), FocusTarget::SearchInput);

        // Unpin, open settings -> still blur-exempt on settings.
        let _ = fsm.step(ShellEvent::SetPinnedOnTop(false));
        let _ = fsm.step(ShellEvent::OpenSettings { now_ms: 1_000 });
        assert_eq!(fsm.surface(), PanelSurfaceMode::InlineSettings);
        assert_eq!(fsm.current_focus(), FocusTarget::SettingsPanel);

        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 1_800,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: true,
            has_visual_rect: true,
        });
        assert!(fsm.is_panel_visible());

        // Close settings -> subsequent outside click blur hides panel under AutoHide.
        let _ = fsm.step(ShellEvent::CloseSettings {
            active_tab: FilterTab::All,
            vault_unlocked: true,
            now_ms: 1_900,
        });
        assert_eq!(fsm.surface(), PanelSurfaceMode::DualWorkspace);
        let _ = fsm.step(ShellEvent::FocusPollTick {
            now_ms: 2_700,
            os_fg: false,
            main_active: false,
            preview_active: false,
            cursor_over_panel: Some(false),
            mouse_just_pressed: true,
            has_visual_rect: true,
        });
        assert_eq!(fsm.lifecycle(), PanelLifecycle::Hidden);
    }

    #[test]
    fn paste_completed_and_idle_reclamation_emit_ordered_effects_once_per_tier() {
        let mut fsm = ShellFsm::with_capabilities(PlatformCapabilities::linux_x11());
        let _ = fsm.step(ShellEvent::ShowPanel {
            surface: PanelSurfaceMode::SlimList,
            active_tab: FilterTab::All,
            vault_unlocked: false,
            now_ms: 500,
        });

        let paste_fx = fsm.step(ShellEvent::PasteCompleted { now_ms: 1_000 });
        assert_eq!(
            fsm.lifecycle(),
            PanelLifecycle::DockedCapsuleIdle {
                hidden_for_fullscreen: false
            }
        );
        assert_eq!(fsm.suppress_focus_expand_until_ms(), Some(1_420));
        assert_eq!(
            paste_fx,
            vec![
                ShellEffect::CloseHoverPreview,
                ShellEffect::EnterCapsuleStandby,
                ShellEffect::RestorePreviousForeground,
                ShellEffect::DispatchPendingAutoPaste,
            ]
        );

        assert!(
            fsm.step(ShellEvent::IdlePollTick {
                quiet_elapsed_ms: 9_999
            })
            .is_empty()
        );
        assert_eq!(
            fsm.step(ShellEvent::IdlePollTick {
                quiet_elapsed_ms: 10_000
            }),
            vec![ShellEffect::ReclaimIdleMemory(
                IdleReclaimTier::LightReclaimed
            )]
        );
        // Duplicate 15s tick does not re-emit light reclaim.
        assert!(
            fsm.step(ShellEvent::IdlePollTick {
                quiet_elapsed_ms: 15_000
            })
            .is_empty()
        );
        assert_eq!(
            fsm.step(ShellEvent::IdlePollTick {
                quiet_elapsed_ms: 60_000
            }),
            vec![ShellEffect::ReclaimIdleMemory(
                IdleReclaimTier::DeepReclaimed
            )]
        );
        assert!(
            fsm.step(ShellEvent::IdlePollTick {
                quiet_elapsed_ms: 90_000
            })
            .is_empty()
        );

        // Re-expanding resets idle tier back to Active.
        let _ = fsm.step(ShellEvent::CapsuleExpandRequested {
            active_tab: FilterTab::All,
            vault_unlocked: false,
            now_ms: 100_000,
        });
        assert_eq!(fsm.idle_tier(), IdleReclaimTier::Active);
        assert!(fsm.is_panel_visible());
    }
}
