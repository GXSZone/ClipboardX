//! Pure-safe platform contract for borderless window framing, rounded corners, custom drop shadows,
//! screen-capture exclusion, native move/resize, and zero-tear atomic window transitions.

use std::sync::Arc;

use cbx_model::{ScreenPoint, ScreenRect, WindowResizeEdge};

/// Platform backend contract for main floating panel and pin-sticker native window chrome.
pub trait WindowFrameBackend: Send + Sync {
    /// Captures and registers the active native window handle under `WindowRole::Main`.
    fn remember_main_window(&self);

    /// Unregisters the cached `WindowRole::Main` handle without prematurely dropping active
    /// asynchronous teardown forwarding entries.
    fn reset_main_window(&self);

    /// Updates the always-on-top z-order of the main floating window without stealing focus.
    fn set_main_window_topmost(&self, topmost: bool);

    /// Shows or hides the resident main window without destroying its backing surface when supported.
    fn set_main_window_visible(&self, _visible: bool) -> bool {
        false
    }

    /// Enables or disables OS-level screen-capture / screen-sharing exclusion on the main window.
    fn set_main_window_capture_protection(&self, enabled: bool) -> bool;

    /// Raises the main floating window to the visual front and requests foreground activation.
    fn bring_main_window_to_front(&self, keep_topmost: bool);

    /// Shows and raises the main floating window at the visual front without stealing OS
    /// foreground activation (`SW_SHOWNOACTIVATE` + `SWP_NOACTIVATE`).
    fn show_main_window_no_activate(&self, keep_topmost: bool) {
        let _ = self.set_main_window_visible(true);
        self.set_main_window_topmost(keep_topmost);
    }

    /// Shows the main floating panel ready for passive keyboard navigation without activating
    /// the ClipboardX application process (`NonactivatingPanel` key window on macOS; non-activating
    /// `SW_SHOWNOACTIVATE` paired with low-level key routing on Windows).
    fn show_main_window_passive_key(&self, keep_topmost: bool) {
        self.show_main_window_no_activate(keep_topmost);
    }

    /// Controls whether mouse clicks on the main floating window suppress automatic OS foreground
    /// activation (`WM_MOUSEACTIVATE -> MA_NOACTIVATE`) so transient external popups stay open.
    fn set_main_window_no_activate_click(&self, _enabled: bool) {}

    /// Configures custom transparent shadow margins and rounded-corner hit-test pass-through.
    fn configure_custom_shadow_window(&self, phys_shadow_margin: i32, phys_corner_radius: i32);

    /// Updates the stage-aware minimum logical visual dimensions `(min_logical_w, min_logical_h)`
    /// enforced by the OS native resize loop (`WM_GETMINMAXINFO` / `NSWindow.contentMinSize`).
    fn set_main_window_min_visual_size(&self, min_logical_w: f32, min_logical_h: f32) {
        cbx_model::global_window_chrome()
            .set_main_min_visual_size_logical(min_logical_w, min_logical_h);
    }

    /// Updates the stage-aware maximum logical visual dimensions `(max_logical_w, max_logical_h)`
    /// enforced during interactive borderless resizing.
    fn set_main_window_max_visual_size(&self, max_logical_w: f32, max_logical_h: f32) {
        cbx_model::global_window_chrome()
            .set_main_max_visual_size_logical(max_logical_w, max_logical_h);
    }

    /// Configures an active desktop pin-sticker window without touching other window roles.
    fn configure_pin_sticker_window(&self);

    /// Initiates an OS-native borderless window drag on the currently active window.
    fn begin_native_window_drag(&self);

    /// Initiates an OS-native borderless window resize from the specified edge or corner.
    fn begin_native_window_resize(&self, edge: WindowResizeEdge);

    /// Returns the physical screen visual rect `(l, t, r, b)` of the main floating window.
    fn main_window_visual_rect(&self) -> Option<ScreenRect>;

    /// Returns the physical screen visual top-left origin `(x, y)` of the main floating window.
    fn main_window_visual_origin(&self) -> Option<ScreenPoint> {
        self.main_window_visual_rect().map(|(l, t, _, _)| (l, t))
    }

    /// Moves the main floating window's visual top-left corner directly to `(phys_visual_x, phys_visual_y)`.
    fn move_main_window_visual_to(&self, phys_visual_x: i32, phys_visual_y: i32) -> bool;

    /// Atomically applies exact physical visual bounds and optional topmost state without stealing focus.
    fn apply_main_window_visual_bounds(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        topmost: Option<bool>,
    ) -> bool;

    /// Predicts the settled clamped visual origin for a resize without mutating the native window.
    fn predict_clamped_visual_origin(
        &self,
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint>;

    /// Atomically resizes the main floating window while clamping its visual box inside the monitor work area.
    fn resize_main_window_clamped(
        &self,
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint>;

    /// Forces an immediate synchronous paint of the main window when supported by the OS.
    fn flush_main_window_paint(&self);

    /// Begins a zero-tear atomic window reposition/resize transition (e.g. DWM cloak + freeze curtain).
    fn begin_atomic_window_transition(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> bool;

    /// Finishes an active atomic window transition, optionally waiting for compositor vsync latch.
    fn finish_atomic_window_transition(&self, wait_vsync: bool);
}

/// RAII guard guaranteeing that an active atomic window transition always uncloaks on drop.
pub struct AtomicWindowTransitionGuard {
    backend: Arc<dyn WindowFrameBackend>,
    active: bool,
}

impl AtomicWindowTransitionGuard {
    pub fn enter(
        backend: Arc<dyn WindowFrameBackend>,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> Self {
        let active = backend.begin_atomic_window_transition(
            phys_vis_x,
            phys_vis_y,
            phys_vis_w,
            phys_vis_h,
            flush_before_capture,
        );
        Self { backend, active }
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }

    pub fn finish_after_paint(mut self) {
        if self.active {
            self.active = false;
            self.backend.finish_atomic_window_transition(true);
        }
    }
}

impl Drop for AtomicWindowTransitionGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            self.backend.finish_atomic_window_transition(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct MockFrame {
        finish_vsync: AtomicUsize,
        finish_drop: AtomicUsize,
    }

    impl WindowFrameBackend for MockFrame {
        fn remember_main_window(&self) {}
        fn reset_main_window(&self) {}
        fn set_main_window_topmost(&self, _: bool) {}
        fn set_main_window_capture_protection(&self, _: bool) -> bool {
            false
        }
        fn bring_main_window_to_front(&self, _: bool) {}
        fn configure_custom_shadow_window(&self, _: i32, _: i32) {}
        fn configure_pin_sticker_window(&self) {}
        fn begin_native_window_drag(&self) {}
        fn begin_native_window_resize(&self, _: WindowResizeEdge) {}
        fn main_window_visual_rect(&self) -> Option<ScreenRect> {
            Some((10, 20, 310, 420))
        }
        fn move_main_window_visual_to(&self, _: i32, _: i32) -> bool {
            true
        }
        fn apply_main_window_visual_bounds(
            &self,
            _: i32,
            _: i32,
            _: i32,
            _: i32,
            _: Option<bool>,
        ) -> bool {
            true
        }
        fn predict_clamped_visual_origin(
            &self,
            _: i32,
            _: i32,
            pref: Option<ScreenPoint>,
            _: i32,
        ) -> Option<ScreenPoint> {
            pref
        }
        fn resize_main_window_clamped(
            &self,
            _: i32,
            _: i32,
            pref: Option<ScreenPoint>,
            _: i32,
        ) -> Option<ScreenPoint> {
            pref
        }
        fn flush_main_window_paint(&self) {}
        fn begin_atomic_window_transition(&self, _: i32, _: i32, _: i32, _: i32, _: bool) -> bool {
            true
        }
        fn finish_atomic_window_transition(&self, wait_vsync: bool) {
            if wait_vsync {
                self.finish_vsync.fetch_add(1, Ordering::AcqRel);
            } else {
                self.finish_drop.fetch_add(1, Ordering::AcqRel);
            }
        }
    }

    #[test]
    fn atomic_transition_guard_uncloaks_once_on_finish_or_drop() {
        let mock = Arc::new(MockFrame {
            finish_vsync: AtomicUsize::new(0),
            finish_drop: AtomicUsize::new(0),
        });
        let dyn_frame: Arc<dyn WindowFrameBackend> = mock.clone();
        assert_eq!(dyn_frame.main_window_visual_origin(), Some((10, 20)));

        let g1 = AtomicWindowTransitionGuard::enter(dyn_frame.clone(), 0, 0, 100, 100, true);
        assert!(g1.is_active());
        g1.finish_after_paint();
        assert_eq!(mock.finish_vsync.load(Ordering::Acquire), 1);
        assert_eq!(mock.finish_drop.load(Ordering::Acquire), 0);

        let g2 = AtomicWindowTransitionGuard::enter(dyn_frame, 0, 0, 100, 100, false);
        drop(g2);
        assert_eq!(mock.finish_drop.load(Ordering::Acquire), 1);
    }
}
