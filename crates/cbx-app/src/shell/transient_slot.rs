//! Production bridge binding [`ShellController`] to [`ShellMachine`], mutually exclusive
//! transient popup slot ownership (`WindowRole::TrayMenu`), and the unified geometry pipeline.

use cbx_model::SettingsTab;
use cbx_shell_fsm::{ShellEffect, ShellInput, ShellLifecycle, TransientPopupSlotKind};
use gpui_kit::App;

use super::ShellController;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsOpenTarget {
    Default,
    Tab(SettingsTab),
    ReleaseNotesExpanded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivePage {
    History,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FloatingStage {
    FullPanel,
    MiniCapsuleIdle,
}

/// Single entry point encapsulating geometry guard decisions shared between `AppWorkspaceView`
/// and `ShellController`.
pub(super) struct WindowGeometryPipeline;

impl WindowGeometryPipeline {
    /// Returns `true` when an idle capsule frame renders against a full-panel viewport and must
    /// reconcile back to `FullPanel` without erasing an active user resize.
    pub(super) fn should_heal_oversized_capsule(
        stage: FloatingStage,
        morph_active: bool,
        locked_shell_rect: bool,
        pending_stage_transition: bool,
        user_resizing_now: bool,
        live_visual_size: (f32, f32),
        os_visual_size: Option<(f32, f32)>,
    ) -> bool {
        super::should_guard_oversized_capsule_render(
            stage,
            morph_active,
            locked_shell_rect,
            pending_stage_transition,
            user_resizing_now,
            live_visual_size,
            os_visual_size,
        )
    }
}

impl ShellController {
    /// Advances the authoritative [`cbx_shell_fsm::ShellMachine`] and mirrors its derived lifecycle
    /// flags back onto `ShellController`.
    pub(super) fn transition_machine(&mut self, input: ShellInput) {
        let effects = self.machine.step(input);
        self.capsule_hidden_for_fullscreen = matches!(
            self.machine.lifecycle(),
            ShellLifecycle::DockedCapsuleIdle {
                hidden_for_fullscreen: true
            }
        );
        for effect in effects {
            match effect {
                ShellEffect::ReclaimTierChanged(tier) => {
                    self.idle_reclaim_tier = tier;
                }
            }
        }
    }

    /// Claims the single shared native transient popup slot (`WindowRole::TrayMenu`) for `kind`,
    /// closing any different transient popup that previously occupied it.
    pub(super) fn claim_transient_popup_slot(
        &mut self,
        kind: TransientPopupSlotKind,
        cx: &mut App,
    ) {
        if let Some(evicted) = self.machine.claim_transient_popup(kind) {
            match evicted {
                TransientPopupSlotKind::TrayMenu => self.close_tray_menu(cx),
                TransientPopupSlotKind::ContextMenu => self.close_external_context_menu(cx),
                TransientPopupSlotKind::ColorLoupe => self.close_color_loupe_picker(cx),
            }
        }
    }

    /// Releases `kind`'s ownership of the shared native transient popup slot when it closes.
    pub(super) fn release_transient_popup_slot(&mut self, kind: TransientPopupSlotKind) {
        self.machine.release_transient_popup(kind);
    }
}
