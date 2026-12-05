//! Single focus driver translating deterministic [`FocusLayer`] values from `cbx-shell-fsm`
//! into GPUI `window.focus(...)` calls.
//!
//! No other UI module invokes `window.focus(...)` directly, preventing race conditions and
//! stuck search inputs after pasting or closing overlays.

use cbx_shell_fsm::FocusLayer;
use gpui_kit::{App, FocusHandle, Window};

/// Holds the GPUI focus handles corresponding to every logical [`FocusLayer`].
pub struct FocusDriver {
    pub panel_host: FocusHandle,
    pub search_input: FocusHandle,
    pub overlay: FocusHandle,
    pub vault_input: FocusHandle,
    pub settings: FocusHandle,
    last_applied: Option<FocusLayer>,
}

impl FocusDriver {
    pub fn new(cx: &mut App) -> Self {
        Self {
            panel_host: cx.focus_handle(),
            search_input: cx.focus_handle(),
            overlay: cx.focus_handle(),
            vault_input: cx.focus_handle(),
            settings: cx.focus_handle(),
            last_applied: None,
        }
    }

    /// Synchronizes GPUI keyboard focus with `layer` whenever the target changed.
    pub fn sync_layer(&mut self, layer: FocusLayer, window: &mut Window, cx: &mut App) {
        if self.last_applied == Some(layer) {
            return;
        }
        self.apply_layer(layer, window, cx);
    }

    /// Forces GPUI keyboard focus onto `layer` immediately.
    pub fn apply_layer(&mut self, layer: FocusLayer, window: &mut Window, cx: &mut App) {
        let handle = match layer {
            FocusLayer::PanelHost => &self.panel_host,
            FocusLayer::SearchInput => &self.search_input,
            FocusLayer::OverlayMenu | FocusLayer::InlineEditor => &self.overlay,
            FocusLayer::VaultUnlock => &self.vault_input,
            FocusLayer::SettingsHotkeyCapture => &self.settings,
        };
        window.focus(handle, cx);
        self.last_applied = Some(layer);
    }

    /// Clears the cached applied layer so the next sync re-asserts focus after window show.
    pub fn invalidate(&mut self) {
        self.last_applied = None;
    }
}
