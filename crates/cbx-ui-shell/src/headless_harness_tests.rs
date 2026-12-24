//! Shared constructors for headless GPUI tests that wire views to a runtime-backed host.
use std::rc::Rc;

use cbx_runtime::runtime::AppRuntime;

/// Builds a history panel wired to `rt` through the client host and a fresh image registry.
pub(crate) fn test_history_panel(
    rt: &Rc<AppRuntime>,
    on_request: Rc<dyn Fn(cbx_ui_history::PanelRequest)>,
    window: &mut gpui_kit::Window,
    cx: &mut gpui_kit::Context<'_, cbx_ui_history::HistoryPanel>,
) -> cbx_ui_history::HistoryPanel {
    let images = cbx_ui_core::image_registry::ImageRegistry::new(rt.history(), rt.desktop());
    cbx_ui_history::HistoryPanel::new(
        cbx_client::Host::new(rt.clone()),
        Rc::new(images),
        on_request,
        window,
        cx,
    )
}
