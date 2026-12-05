//! Mutually exclusive window lifecycle state machine coupled tightly to [`FocusStack`].

use cbx_model::{ClipItemId, WindowBlurBehavior};

use crate::focus_stack::{EscapeOutcome, FocusLayer, FocusStack};

/// Active main panel layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PanelLayoutMode {
    DualPane,
    SlimSingleColumn,
    Settings,
}

/// How the floating panel was expanded from standby.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpandReason {
    Hotkey,
    TrayClick,
    CapsuleClick,
    CapsuleHover,
    ExternalWakeup,
}

/// Exclusive top-level overlay active inside the panel (at most one can exist at a time).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActiveOverlay {
    CardContextMenu(ClipItemId),
    GroupPicker(ClipItemId),
    ConfirmQuickClear,
    VaultUnlockDialog,
    InlineAliasEditor(ClipItemId),
}

/// Authoritative mutually exclusive shell visibility and interaction state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellState {
    Hidden,
    Capsule,
    Panel {
        mode: PanelLayoutMode,
        expand_reason: ExpandReason,
        locked: bool,
        overlay: Option<ActiveOverlay>,
    },
}

/// External or UI events driving [`ShellFsm::handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    ToggleHotkeyPressed {
        default_mode: PanelLayoutMode,
        blur_behavior: WindowBlurBehavior,
    },
    CapsuleHoverTriggered {
        default_mode: PanelLayoutMode,
    },
    CapsuleClicked {
        default_mode: PanelLayoutMode,
    },
    PointerLeftPanel {
        blur_behavior: WindowBlurBehavior,
    },
    WindowDeactivated {
        blur_behavior: WindowBlurBehavior,
    },
    OutsideClick {
        blur_behavior: WindowBlurBehavior,
    },
    RightClickCard(ClipItemId),
    RequestQuickClearConfirm,
    DismissOverlay,
    ToggleLock,
    SwitchLayoutMode(PanelLayoutMode),
    FocusSearchInput,
    ClickBlankArea,
    EscapePressed {
        blur_behavior: WindowBlurBehavior,
    },
    CommitPaste {
        blur_behavior: WindowBlurBehavior,
    },
}

/// Declarative side-effects emitted by [`ShellFsm`] and executed outside `render()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEffect {
    ShowPanel(PanelLayoutMode),
    CollapseToCapsule,
    HideWindow,
    SyncFocus(FocusLayer),
    LockTransitionWidth(PanelLayoutMode),
    TriggerTier0MemoryReclaim,
    ExecuteQuickClearHistory,
}

/// Single-source-of-truth shell coordinator owning both [`ShellState`] and [`FocusStack`].
#[derive(Debug, Clone)]
pub struct ShellFsm {
    state: ShellState,
    focus: FocusStack,
}

impl Default for ShellFsm {
    fn default() -> Self {
        Self::new(ShellState::Capsule)
    }
}

impl ShellFsm {
    pub fn new(initial: ShellState) -> Self {
        let mut focus = FocusStack::new();
        if matches!(
            initial,
            ShellState::Panel {
                overlay: Some(_),
                ..
            }
        ) {
            focus.push(FocusLayer::OverlayMenu);
        }
        Self {
            state: initial,
            focus,
        }
    }

    pub fn state(&self) -> &ShellState {
        &self.state
    }

    pub fn focus_layer(&self) -> FocusLayer {
        self.focus.top()
    }

    /// Applies `event` deterministically and returns ordered side-effects for the window driver.
    pub fn handle(&mut self, event: ShellEvent) -> Vec<ShellEffect> {
        let mut effects = Vec::new();
        match event {
            ShellEvent::ToggleHotkeyPressed {
                default_mode,
                blur_behavior,
            } => match self.state {
                ShellState::Hidden | ShellState::Capsule => {
                    self.expand_panel(default_mode, ExpandReason::Hotkey, &mut effects);
                }
                ShellState::Panel { .. } => {
                    self.collapse_or_hide(blur_behavior, &mut effects);
                }
            },
            ShellEvent::CapsuleHoverTriggered { default_mode } => {
                if matches!(self.state, ShellState::Capsule) {
                    self.expand_panel(default_mode, ExpandReason::CapsuleHover, &mut effects);
                }
            }
            ShellEvent::CapsuleClicked { default_mode } => {
                if matches!(self.state, ShellState::Capsule) {
                    self.expand_panel(default_mode, ExpandReason::CapsuleClick, &mut effects);
                }
            }
            ShellEvent::PointerLeftPanel { blur_behavior } => {
                if let ShellState::Panel {
                    expand_reason: ExpandReason::CapsuleHover,
                    locked: false,
                    overlay: None,
                    ..
                } = self.state
                {
                    self.collapse_or_hide(blur_behavior, &mut effects);
                }
            }
            ShellEvent::WindowDeactivated { blur_behavior }
            | ShellEvent::OutsideClick { blur_behavior } => {
                if let ShellState::Panel {
                    locked,
                    ref mut overlay,
                    ..
                } = self.state
                {
                    if overlay.take().is_some() {
                        let next_focus = self.focus.remove(FocusLayer::OverlayMenu);
                        effects.push(ShellEffect::SyncFocus(next_focus));
                    }
                    if !locked {
                        self.collapse_or_hide(blur_behavior, &mut effects);
                    }
                }
            }
            ShellEvent::RightClickCard(item_id) => {
                if let ShellState::Panel {
                    ref mut overlay, ..
                } = self.state
                {
                    // Atomically replaces any previous card context menu in one click.
                    *overlay = Some(ActiveOverlay::CardContextMenu(item_id));
                    let top = self.focus.push(FocusLayer::OverlayMenu);
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::RequestQuickClearConfirm => {
                if let ShellState::Panel {
                    ref mut overlay, ..
                } = self.state
                {
                    *overlay = Some(ActiveOverlay::ConfirmQuickClear);
                    let top = self.focus.push(FocusLayer::OverlayMenu);
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::DismissOverlay => {
                if let ShellState::Panel {
                    ref mut overlay, ..
                } = self.state
                    && overlay.take().is_some()
                {
                    let top = self.focus.remove(FocusLayer::OverlayMenu);
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::ToggleLock => {
                if let ShellState::Panel { ref mut locked, .. } = self.state {
                    *locked = !*locked;
                }
            }
            ShellEvent::SwitchLayoutMode(next_mode) => {
                if let ShellState::Panel {
                    ref mut mode,
                    ref mut overlay,
                    ..
                } = self.state
                    && *mode != next_mode
                {
                    *mode = next_mode;
                    *overlay = None;
                    let top = self.focus.remove(FocusLayer::OverlayMenu);
                    effects.push(ShellEffect::LockTransitionWidth(next_mode));
                    effects.push(ShellEffect::ShowPanel(next_mode));
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::FocusSearchInput => {
                if matches!(self.state, ShellState::Panel { overlay: None, .. }) {
                    let top = self.focus.push(FocusLayer::SearchInput);
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::ClickBlankArea => {
                if let ShellState::Panel {
                    ref mut overlay, ..
                } = self.state
                {
                    if overlay.take().is_some() {
                        self.focus.remove(FocusLayer::OverlayMenu);
                    }
                    let top = self.focus.on_click_non_input_area();
                    effects.push(ShellEffect::SyncFocus(top));
                }
            }
            ShellEvent::EscapePressed { blur_behavior } => {
                if let ShellState::Panel {
                    ref mut overlay, ..
                } = self.state
                {
                    if overlay.take().is_some() {
                        let top = self.focus.remove(FocusLayer::OverlayMenu);
                        effects.push(ShellEffect::SyncFocus(top));
                        return effects;
                    }
                    match self.focus.on_escape() {
                        EscapeOutcome::PoppedLayer { new_top, .. } => {
                            effects.push(ShellEffect::SyncFocus(new_top));
                        }
                        EscapeOutcome::CollapsePanel => {
                            self.collapse_or_hide(blur_behavior, &mut effects);
                        }
                    }
                }
            }
            ShellEvent::CommitPaste { blur_behavior } => {
                if matches!(self.state, ShellState::Panel { .. }) {
                    self.collapse_or_hide(blur_behavior, &mut effects);
                }
            }
        }
        effects
    }

    /// Confirms the active quick-clear overlay and emits [`ShellEffect::ExecuteQuickClearHistory`].
    pub fn confirm_quick_clear(&mut self) -> Vec<ShellEffect> {
        let mut effects = Vec::new();
        if let ShellState::Panel {
            ref mut overlay, ..
        } = self.state
            && *overlay == Some(ActiveOverlay::ConfirmQuickClear)
        {
            *overlay = None;
            let top = self.focus.remove(FocusLayer::OverlayMenu);
            effects.push(ShellEffect::SyncFocus(top));
            effects.push(ShellEffect::ExecuteQuickClearHistory);
        }
        effects
    }

    fn expand_panel(
        &mut self,
        mode: PanelLayoutMode,
        reason: ExpandReason,
        effects: &mut Vec<ShellEffect>,
    ) {
        self.state = ShellState::Panel {
            mode,
            expand_reason: reason,
            locked: false,
            overlay: None,
        };
        let top = self.focus.reset_to_root();
        effects.push(ShellEffect::ShowPanel(mode));
        effects.push(ShellEffect::SyncFocus(top));
    }

    fn collapse_or_hide(
        &mut self,
        blur_behavior: WindowBlurBehavior,
        effects: &mut Vec<ShellEffect>,
    ) {
        let top = self.focus.reset_to_root();
        effects.push(ShellEffect::SyncFocus(top));
        effects.push(ShellEffect::TriggerTier0MemoryReclaim);
        match blur_behavior {
            WindowBlurBehavior::DockRightCapsule => {
                self.state = ShellState::Capsule;
                effects.push(ShellEffect::CollapseToCapsule);
            }
            WindowBlurBehavior::AutoHide => {
                self.state = ShellState::Hidden;
                effects.push(ShellEffect::HideWindow);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_click_switches_card_context_menu_in_one_action() {
        let mut fsm = ShellFsm::new(ShellState::Capsule);
        fsm.handle(ShellEvent::CapsuleClicked {
            default_mode: PanelLayoutMode::DualPane,
        });
        fsm.handle(ShellEvent::RightClickCard(ClipItemId(10)));
        assert_eq!(fsm.focus_layer(), FocusLayer::OverlayMenu);
        assert!(matches!(
            fsm.state(),
            ShellState::Panel {
                overlay: Some(ActiveOverlay::CardContextMenu(ClipItemId(10))),
                ..
            }
        ));

        // Second right-click on card 20 must switch atomically without intermediate dismiss click.
        fsm.handle(ShellEvent::RightClickCard(ClipItemId(20)));
        assert!(matches!(
            fsm.state(),
            ShellState::Panel {
                overlay: Some(ActiveOverlay::CardContextMenu(ClipItemId(20))),
                ..
            }
        ));
    }

    #[test]
    fn hover_expand_collapses_on_pointer_leave_unless_locked_or_overlay_open() {
        let mut fsm = ShellFsm::new(ShellState::Capsule);
        fsm.handle(ShellEvent::CapsuleHoverTriggered {
            default_mode: PanelLayoutMode::SlimSingleColumn,
        });
        fsm.handle(ShellEvent::RightClickCard(ClipItemId(1)));
        // Open overlay must block premature collapse when cursor leaves.
        let blocked = fsm.handle(ShellEvent::PointerLeftPanel {
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
        });
        assert!(blocked.is_empty());

        // Dismiss overlay, then pointer leave collapses cleanly and resets focus.
        fsm.handle(ShellEvent::DismissOverlay);
        let collapsed = fsm.handle(ShellEvent::PointerLeftPanel {
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
        });
        assert!(collapsed.contains(&ShellEffect::CollapseToCapsule));
        assert!(collapsed.contains(&ShellEffect::TriggerTier0MemoryReclaim));
        assert_eq!(*fsm.state(), ShellState::Capsule);
        assert_eq!(fsm.focus_layer(), FocusLayer::PanelHost);
    }

    #[test]
    fn commit_paste_always_resets_search_focus_to_panel_host() {
        let mut fsm = ShellFsm::new(ShellState::Capsule);
        fsm.handle(ShellEvent::ToggleHotkeyPressed {
            default_mode: PanelLayoutMode::DualPane,
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
        });
        fsm.handle(ShellEvent::FocusSearchInput);
        assert_eq!(fsm.focus_layer(), FocusLayer::SearchInput);

        let effects = fsm.handle(ShellEvent::CommitPaste {
            blur_behavior: WindowBlurBehavior::DockRightCapsule,
        });
        assert!(effects.contains(&ShellEffect::SyncFocus(FocusLayer::PanelHost)));
        assert_eq!(fsm.focus_layer(), FocusLayer::PanelHost);
        assert_eq!(*fsm.state(), ShellState::Capsule);
    }

    #[test]
    fn quick_clear_requires_confirmation_overlay_before_executing() {
        let mut fsm = ShellFsm::new(ShellState::Capsule);
        fsm.handle(ShellEvent::CapsuleClicked {
            default_mode: PanelLayoutMode::DualPane,
        });
        // Calling confirm without opening dialog must be a safe no-op.
        assert!(fsm.confirm_quick_clear().is_empty());

        fsm.handle(ShellEvent::RequestQuickClearConfirm);
        let effects = fsm.confirm_quick_clear();
        assert!(effects.contains(&ShellEffect::ExecuteQuickClearHistory));
        assert_eq!(fsm.focus_layer(), FocusLayer::PanelHost);
    }

    #[test]
    fn switching_dual_to_slim_locks_transition_width_to_prevent_tab_jitter() {
        let mut fsm = ShellFsm::new(ShellState::Capsule);
        fsm.handle(ShellEvent::CapsuleClicked {
            default_mode: PanelLayoutMode::DualPane,
        });
        let effects = fsm.handle(ShellEvent::SwitchLayoutMode(
            PanelLayoutMode::SlimSingleColumn,
        ));
        assert!(effects.contains(&ShellEffect::LockTransitionWidth(
            PanelLayoutMode::SlimSingleColumn
        )));
    }
}
