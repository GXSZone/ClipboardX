//! Carries out [`cbx_shell_fsm::InputSession`] effects. The session alone decides who owns
//! keyboard input; this module performs its effects on the platform and the panel view, and
//! feeds platform facts (window shown, own-window focus, captured keys) back into it.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cbx_domain::{ForegroundWindowToken, HotkeyKeyDecision, PassivePanelKeyEvent, ShortcutAction};
use cbx_shell_fsm::{
    ACTIVE_INPUT_PROMOTION_BLUR_SUPPRESS_MS, InputEffect, InputEvent, InputPhase, KeyStroke,
    PanelFocusMode, SessionId, SummonKind, resolve_visible_panel_topmost,
};
use cbx_ui_history::HistoryPanel;
use cbx_ui_primitives::{handle_hotkey_key_down, take_active_input_promotion_request};
use gpui_kit::{App, Context, Window};

use crate::effect_executor::{
    MainWindowPlacement, MainWindowShowAction, schedule_main_window_placement,
    sync_passive_overlay_for_summon,
};
use crate::{ShellAction, ShellController};

impl ShellController {
    /// Focus mode the window chrome and dismissal policies apply right now.
    pub(crate) fn panel_focus_mode(&self) -> PanelFocusMode {
        self.input.panel_focus_mode()
    }

    /// External window the passive panel was summoned over, while the panel stays passive.
    pub(crate) fn passive_anchor_target(&self) -> Option<ForegroundWindowToken> {
        if self.panel_focus_mode() == PanelFocusMode::PassiveOverlay {
            self.input.anchor()
        } else {
            None
        }
    }

    /// Starts a new input session for a panel summon anchored on the current foreground window.
    pub(crate) fn summon_input(&mut self, kind: SummonKind, cx: &mut App) {
        let anchor = self.runtime.capture().current_foreground_target();
        self.run_input(InputEvent::Summon { kind, anchor }, cx);
    }

    /// Steps the session with `event` and runs the resulting effects in order; facts produced
    /// while running effects are fed back after the current batch.
    pub(crate) fn run_input(&mut self, event: InputEvent, cx: &mut App) {
        let mut pending = VecDeque::from([event]);
        while let Some(next) = pending.pop_front() {
            for effect in self.input.step(next) {
                if let Some(fact) = self.run_input_effect(effect, cx) {
                    pending.push_back(fact);
                }
            }
        }
    }

    /// The main window is on screen for the current session: bind passive capture to it and
    /// deliver keys captured while it was appearing.
    pub(crate) fn on_main_window_shown(&mut self, cx: &mut App) {
        if self.input.is_capture_armed() && self.passive_epoch != 0 {
            self.runtime
                .platform
                .input
                .commit_passive_overlay_visible(self.passive_epoch, self.main_native_handle);
        }
        let session = self.input.current_session();
        self.run_input(InputEvent::Shown { session }, cx);
    }

    /// The main window gained or lost OS keyboard focus.
    pub(crate) fn on_own_focus_changed(&mut self, gained: bool, cx: &mut App) {
        let session = self.input.current_session();
        self.run_input(InputEvent::OwnFocus { session, gained }, cx);
    }

    /// Schedules placement and show of the main window and reports back once it ran.
    pub(crate) fn schedule_presentation(
        &self,
        placement: Option<MainWindowPlacement>,
        action: Option<MainWindowShowAction>,
        cx: &mut App,
    ) {
        let tx = self.action_tx.clone();
        let wake = Rc::clone(&self.wake_drain);
        schedule_main_window_placement(
            &self.window_bounds_gen,
            &self.window_focus_gen,
            placement,
            action,
            Some(Box::new(move |_| {
                if tx.send(ShellAction::WindowShown).is_ok() {
                    wake();
                }
            })),
            cx,
        );
    }

    /// Feeds keys captured by the passive hook into the session, after the platform-level
    /// filters: the summon chord's own auto-repeat and Esc closing an open context menu.
    pub(crate) fn drain_passive_overlay_keys(&mut self, cx: &mut App) {
        if take_active_input_promotion_request() {
            self.run_input(InputEvent::Promote, cx);
        }
        while let Some(key) = self.runtime.platform.input.poll_passive_overlay_key() {
            let appearing = matches!(self.input.phase(), InputPhase::Summoning { .. });
            if !appearing && (self.main_window_hidden || !self.is_full_panel_visible(cx)) {
                if self.input.is_visible() {
                    self.run_input(InputEvent::Hide, cx);
                } else {
                    self.runtime.platform.input.disarm_passive_overlay_capture();
                }
                break;
            }
            if self.context_popup_window.is_some()
                && key == PassivePanelKeyEvent::Action(ShortcutAction::HideOrClearSearch)
            {
                self.close_external_context_menu(cx);
                continue;
            }
            if let PassivePanelKeyEvent::TypeToSearch(ch) = key
                && matches!(
                    handle_hotkey_key_down(&ch.to_string()),
                    HotkeyKeyDecision::SwallowRepeat
                )
            {
                continue;
            }
            let native_replay = matches!(
                key,
                PassivePanelKeyEvent::TypeToSearch(ch)
                    if self.runtime.platform.input.supports_search_char_replay(ch)
            );
            let session = self.input.current_session();
            self.run_input(
                InputEvent::PassiveKey {
                    session,
                    key,
                    native_replay,
                },
                cx,
            );
        }
        if take_active_input_promotion_request() {
            self.run_input(InputEvent::Promote, cx);
        }
    }

    fn run_input_effect(&mut self, effect: InputEffect, cx: &mut App) -> Option<InputEvent> {
        let platform = Arc::clone(&self.runtime.platform);
        match effect {
            // The summon and hide paths present and remove the window themselves.
            InputEffect::Show { .. } | InputEffect::Hide { .. } => None,
            InputEffect::ArmPassiveCapture { .. } => {
                self.passive_epoch = sync_passive_overlay_for_summon(&platform, true);
                None
            }
            InputEffect::DisarmPassiveCapture => {
                platform.input.disarm_passive_overlay_capture();
                self.passive_epoch = 0;
                None
            }
            InputEffect::ClickActivation { activates } => {
                platform
                    .window_frame
                    .set_main_window_no_activate_click(!activates);
                None
            }
            InputEffect::RouteToPanel { stroke, .. } => {
                self.deliver_stroke(stroke, cx);
                None
            }
            InputEffect::FocusSearch { .. } => {
                self.with_history_panel(cx, |h, window, cx| h.focus_search_for_typing(window, cx));
                None
            }
            InputEffect::RequestActivation { session } => {
                self.request_panel_activation(session, cx)
            }
            InputEffect::ReplayKeys { strokes, .. } => {
                for stroke in strokes {
                    self.deliver_stroke(stroke, cx);
                }
                None
            }
            InputEffect::ReleaseFocus { .. } => {
                self.runtime.paste().restore_foreground_now();
                None
            }
            // Pastes run through the host paste executor, which performs its own foreground
            // hand-off; the shell never sends `InputEvent::Paste`.
            InputEffect::RequestPaste { .. } | InputEffect::AbortPaste { .. } => None,
        }
    }

    fn deliver_stroke(&mut self, stroke: KeyStroke, cx: &mut App) {
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_interacted();
        }
        match stroke.key {
            PassivePanelKeyEvent::Action(action) => {
                self.with_history_panel(cx, |h, window, cx| {
                    if action == ShortcutAction::HideOrClearSearch
                        && h.handle_escape_cascade(window, cx)
                    {
                        return;
                    }
                    if matches!(
                        action,
                        ShortcutAction::NextFilterTab | ShortcutAction::PrevFilterTab
                    ) && h.is_subform_focused(window, cx)
                    {
                        return;
                    }
                    let search_empty = h.search_query.is_empty();
                    let _ = h.dispatch_shortcut_action(action, false, search_empty, window, cx);
                });
            }
            PassivePanelKeyEvent::TypeToSearch(ch) => {
                self.with_history_panel(cx, |h, window, cx| h.type_search_char(ch, window, cx));
            }
        }
    }

    /// Runs `f` on the history panel unless the workspace shows settings.
    fn with_history_panel(
        &self,
        cx: &mut App,
        f: impl FnOnce(&mut HistoryPanel, &mut Window, &mut Context<'_, HistoryPanel>),
    ) {
        let Some((handle, view)) = self.active_window.as_ref().cloned() else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| {
            view.update(cx, |ws, cx| {
                if !ws.is_on_settings() {
                    ws.history.update(cx, |h, cx| f(h, window, cx));
                }
            });
        });
    }

    /// Activates the panel window; when it already holds focus the confirmation is immediate.
    fn request_panel_activation(&mut self, session: SessionId, cx: &mut App) -> Option<InputEvent> {
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_interacted();
        }
        self.blur_started_at = None;
        self.awaiting_initial_focus = false;
        self.last_window_focused = true;
        self.suppress_blur_until =
            Some(Instant::now() + Duration::from_millis(ACTIVE_INPUT_PROMOTION_BLUR_SUPPRESS_MS));

        let mut is_favorite = false;
        let mut on_settings = false;
        let mut already_active = false;
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let _ = handle.update(cx, |_, window, cx| {
                already_active = window.is_window_active();
                view.update(cx, |ws, cx| {
                    is_favorite = ws.is_window_pinned();
                    on_settings = ws.is_on_settings();
                    ws.hover_expanded_panel = false;
                    ws.is_focused = true;
                    cx.notify();
                });
            });
        }
        let keep_topmost = resolve_visible_panel_topmost(
            on_settings,
            self.runtime.shell().has_active_modal_dialog(),
            is_favorite,
        );
        self.last_applied_topmost = Some(keep_topmost);
        schedule_main_window_placement(
            &self.window_bounds_gen,
            &self.window_focus_gen,
            None,
            Some(MainWindowShowAction::Activate { keep_topmost }),
            None,
            cx,
        );
        already_active.then_some(InputEvent::OwnFocus {
            session,
            gained: true,
        })
    }
}
