//! Narrow capability ports that UI views depend on instead of the concrete [`AppRuntime`].
//!
//! Each port exposes only the capabilities one view needs; [`AppRuntime`] implements every port
//! so composition stays in the runtime while views stay testable with lightweight fakes.

use std::sync::Arc;

use cbx_model::{AppConfig, ScreenPixelGrid, ScreenRect};

use cbx_runtime::runtime::AppRuntime;

/// Capabilities required by the screen color loupe popup: configuration theme, pointer button
/// edges, cursor/monitor geometry and physical pixel sampling.
pub(crate) trait ColorLoupePort: 'static {
    /// Returns the latest immutable configuration snapshot for theme resolution.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Whether the primary mouse button is currently held down.
    fn is_left_mouse_button_down(&self) -> bool;
    /// Whether any mouse button is currently held down.
    fn is_any_mouse_button_down(&self) -> bool;
    /// Samples a pixel grid centered at the current OS cursor.
    fn sample_cursor_pixel_grid(&self, radius: u32) -> Option<ScreenPixelGrid>;
    /// Samples a pixel grid at an explicit physical screen position.
    fn sample_screen_pixel_grid(&self, x: i32, y: i32, radius: u32) -> Option<ScreenPixelGrid>;
    /// Returns the monitor work area containing the physical point, if any.
    fn monitor_work_area_at(&self, x: i32, y: i32) -> Option<ScreenRect>;
    /// Returns the scale factor of the monitor containing the physical point, if any.
    fn monitor_scale_factor_at(&self, x: i32, y: i32) -> Option<f32>;
}

impl ColorLoupePort for AppRuntime {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        AppRuntime::snapshot_config(self)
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

/// Capabilities required by the tray context menu: theme configuration and pause/ignore state.
pub trait TrayMenuPort: 'static {
    /// Returns the latest immutable configuration snapshot for theme resolution.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Whether clipboard capture is currently paused.
    fn is_paused(&self) -> bool;
    /// Whether the next clipboard copy is armed to be ignored.
    fn is_ignore_next_copy_armed(&self) -> bool;
}

impl TrayMenuPort for AppRuntime {
    fn snapshot_config(&self) -> Arc<AppConfig> {
        AppRuntime::snapshot_config(self)
    }
    fn is_paused(&self) -> bool {
        AppRuntime::is_paused(self)
    }
    fn is_ignore_next_copy_armed(&self) -> bool {
        AppRuntime::is_ignore_next_copy_armed(self)
    }
}
