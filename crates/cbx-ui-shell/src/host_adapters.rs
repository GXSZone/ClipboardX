//! Shell-layer adapters bridging a scoped [`Host`] handle and [`PlatformBundle`] to the narrow
//! consumer view ports in [`cbx_ui_core::view_ports`].
//!
//! Keeping concrete adapters inside the shell composition layer prevents UI view crates from
//! depending on `AppRuntime` or escalating beyond their declared capability.

use std::rc::Rc;
use std::sync::Arc;

use cbx_client::Host;
use cbx_domain::{
    AppConfig, ClipItemId, ClipboardPayload, ClipboardXError, ScreenPixelGrid, ScreenRect,
};
use cbx_platform::PlatformBundle;
use cbx_ui_core::view_ports::{
    ColorLoupePort, ContextMenuPort, HoverPreviewPort, PinStickerPort, TrayMenuPort,
};

/// Narrow adapter wrapper exposing only the trait-scoped view ports without holding `AppRuntime`.
#[derive(Clone)]
pub(crate) struct ShellViewPorts {
    host: Host,
    platform: Arc<PlatformBundle>,
}

impl ShellViewPorts {
    pub(crate) fn new(host: Host, platform: Arc<PlatformBundle>) -> Rc<Self> {
        Rc::new(Self { host, platform })
    }
}

/// Adapts any [`cbx_ipc::host::HostPorts`] implementation and [`PlatformBundle`] into the
/// trait-backed view port wrapper without retaining any concrete runtime type.
pub(crate) fn adapt_view_ports(
    ports: Rc<dyn cbx_ipc::host::HostPorts>,
    platform: Arc<PlatformBundle>,
) -> Rc<ShellViewPorts> {
    ShellViewPorts::new(Host::new(ports), platform)
}

impl ColorLoupePort for ShellViewPorts {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        self.host.config().snapshot_config()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        self.platform.input.is_left_mouse_button_down()
    }

    fn is_any_mouse_button_down(&self) -> bool {
        self.platform.input.is_any_mouse_button_down()
    }

    fn sample_cursor_pixel_grid(&self, radius: u32) -> Option<ScreenPixelGrid> {
        self.platform.sample_cursor_pixel_grid(radius)
    }

    fn sample_screen_pixel_grid(&self, x: i32, y: i32, radius: u32) -> Option<ScreenPixelGrid> {
        self.platform.sample_screen_pixel_grid(x, y, radius)
    }

    fn monitor_work_area_at(&self, x: i32, y: i32) -> Option<ScreenRect> {
        self.platform.display.monitor_work_area_at(x, y)
    }

    fn monitor_scale_factor_at(&self, x: i32, y: i32) -> Option<f32> {
        self.platform.display.monitor_scale_factor_at(x, y)
    }
}

impl TrayMenuPort for ShellViewPorts {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        self.host.config().snapshot_config()
    }

    fn is_paused(&self) -> bool {
        self.host.capture().is_paused()
    }

    fn is_ignore_next_copy_armed(&self) -> bool {
        self.host.capture().is_ignore_next_copy_armed()
    }
}

impl ContextMenuPort for ShellViewPorts {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        self.host.config().snapshot_config()
    }
}

impl PinStickerPort for ShellViewPorts {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        self.host.config().snapshot_config()
    }

    fn execute_paste(
        &self,
        id: ClipItemId,
        plain_only: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError> {
        self.host.paste().execute_paste(id, plain_only, copy_only)
    }

    fn write_clipboard_with_copy_cue(
        &self,
        payload: &ClipboardPayload,
    ) -> Result<(), ClipboardXError> {
        self.host
            .paste()
            .write_clipboard_with_copy_cue(payload)
            .map_err(ClipboardXError::Platform)
    }

    fn trigger_ocr_now(&self, id: ClipItemId) {
        self.host.ocr().trigger_ocr_now(id);
    }
}

impl HoverPreviewPort for ShellViewPorts {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        self.host.config().snapshot_config()
    }

    fn persist_hover_zoom_steps(&self, is_image: bool, steps: i32) {
        self.host.config().persist_hover_zoom_steps(is_image, steps);
    }

    fn cursor_screen_pos(&self) -> Option<(i32, i32)> {
        self.platform.display.cursor_screen_pos()
    }

    fn is_own_process_foreground(&self) -> bool {
        self.platform.window_focus.is_own_process_foreground()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        self.platform.input.is_left_mouse_button_down()
    }

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        self.platform.window_focus.is_cursor_over_main_window()
    }

    fn write_clipboard_with_copy_cue(
        &self,
        payload: &ClipboardPayload,
    ) -> Result<(), ClipboardXError> {
        self.host
            .paste()
            .write_clipboard_with_copy_cue(payload)
            .map_err(ClipboardXError::Platform)
    }

    fn push_toast(&self, message: String) {
        self.host.shell().push_toast(message);
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        self.platform.system.local_utc_offset_seconds()
    }

    fn open_external_url(&self, url: &str) -> Result<(), ClipboardXError> {
        self.platform
            .system
            .open_external_url(url)
            .map_err(ClipboardXError::Platform)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), ClipboardXError> {
        self.platform
            .system
            .reveal_file_in_os(raw_path)
            .map_err(ClipboardXError::Platform)
    }
}
