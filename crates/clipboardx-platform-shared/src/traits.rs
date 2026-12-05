//! Six orthogonal compile-time OS backend traits and their unified [`PlatformBackend`] supertrait.
//!
//! Every OS crate (`clipboardx-platform-windows`, `clipboardx-platform-macos`,
//! `clipboardx-platform-linux`) implements these six traits on its backend unit struct,
//! guaranteeing identical compile-time method signatures across all desktop platforms.

use std::io;
use std::path::Path;

use clipboardx_model::{ForegroundWindowToken, PlatformCapabilities, PlatformError, SimulatedKey};

use crate::keymap::PasteShortcut;
use crate::types::{
    ActiveWindowInfo, HoverPopupPlacement, NativeDragData, NativeDragOutcome, ScreenPoint,
    ScreenRect, WindowResizeEdge,
};

/// System-level capabilities, single-instance locking, clipboard privacy/sequence probes,
/// atomic directory swap, native confirm dialogs, and OS shell integration.
pub trait SystemBackend {
    /// OS-specific single-instance lock handle held for the process lifetime.
    type SingleInstanceHandle;

    /// Probes the live desktop capability matrix for the active OS session.
    fn detect_capabilities() -> PlatformCapabilities;

    /// Returns `true` when the OS clipboard currently contains a confidential/password-manager marker.
    fn has_confidential_clipboard_marker() -> bool;

    /// Returns `true` when the OS clipboard currently advertises Microsoft Word deferred link
    /// object markers whose eager image/PDF materialization can hang Word (macOS Maccy #613/#770).
    fn has_deferred_word_link_object() -> bool {
        false
    }

    /// Returns `true` when OS-level Secure Event Input is currently enabled
    /// (e.g. macOS password fields or terminal Secure Keyboard Entry blocking synthetic input).
    fn is_secure_event_input_enabled() -> bool {
        false
    }

    /// Returns the monotonic OS clipboard change sequence counter when supported
    /// (Win32 `GetClipboardSequenceNumber` / macOS `NSPasteboard.changeCount`).
    fn clipboard_sequence_number() -> Option<u64>;

    /// Returns the local timezone offset relative to UTC in seconds (e.g. `+28800` for `UTC+08:00`).
    fn local_utc_offset_seconds() -> i32;

    /// Hints the OS to trim idle working-set memory pages while ClipboardX is standby.
    fn trim_process_working_set();

    /// Claims the per-user ClipboardX single-instance lock, returning `None` if already held.
    fn try_acquire_single_instance() -> Option<Self::SingleInstanceHandle>;

    /// Explicitly releases a previously acquired single-instance lock handle.
    fn release_single_instance(handle: &mut Self::SingleInstanceHandle);

    /// Atomically exchanges two directories on the same filesystem/volume
    /// (e.g. macOS `renamex_np(RENAME_SWAP)` or safe rollback-guarded swap on Windows/Linux).
    fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()>;

    /// Displays a blocking OS-native confirmation alert and returns `true` if confirmed.
    fn show_native_confirm_dialog(
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool>;

    /// Opens an `http://` or `https://` URL in the user's default system browser.
    fn open_external_url(url: &str) -> Result<(), PlatformError>;

    /// Reveals or selects a local file/directory in the OS native file manager.
    fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError>;
}

/// External foreground window discovery, focus capture/restore/verification, and text caret probing.
pub trait FocusBackend {
    /// Queries metadata about the currently focused foreground desktop application.
    fn query_active_window_info() -> ActiveWindowInfo;

    /// Captures an opaque token representing the currently focused external OS window.
    fn capture_foreground_window() -> Option<ForegroundWindowToken>;

    /// Restores keyboard input focus back to a previously captured OS window token.
    fn restore_foreground_window(token: ForegroundWindowToken) -> Result<(), PlatformError>;

    /// Verifies whether `token` is genuinely the current OS foreground window prior to pasting.
    fn is_foreground_window(token: ForegroundWindowToken) -> bool;

    /// Returns `true` when `token` belongs to a higher-privilege (UAC-elevated) process
    /// than the current process, meaning OS UIPI will drop synthetic input injection.
    fn is_foreground_target_elevated(token: ForegroundWindowToken) -> bool;

    /// Returns `true` when the currently focused OS foreground window belongs to this process.
    fn is_own_process_foreground() -> bool;

    /// Lists deduplicated display/executable names of currently running desktop applications.
    fn list_running_desktop_apps() -> Vec<String>;

    /// Queries the foreground native text caret rectangle in physical screen pixels, if available.
    fn foreground_caret_screen_rect() -> Option<ScreenRect>;

    /// Returns `true` when another process currently owns a fullscreen window
    /// (game, video playback, or presentation mode) so floating overlays avoid interrupting it.
    fn is_fullscreen_app_active() -> bool {
        false
    }
}

/// Physical keyboard/mouse polling, accessibility trust checks, and native atomic key injection.
pub trait InputBackend {
    /// Polls whether the modifier keys specified in `hotkey_spec` are physically held down.
    fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool;

    /// Polls whether the non-modifier trigger key in `hotkey_spec` is physically held down.
    fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool;

    /// Returns `true` if any physical modifier key (`Ctrl`, `Alt`, `Shift`, `Win`/`Cmd`) is held.
    fn are_any_modifiers_held() -> bool;

    /// Returns whether the primary (left) physical mouse button is currently held down.
    fn is_left_mouse_button_down() -> bool;

    /// Returns whether any physical mouse button (left, right, or middle) is currently held down.
    fn is_any_mouse_button_down() -> bool;

    /// Checks whether OS Accessibility / synthetic input injection trust is granted.
    fn is_accessibility_trusted() -> bool;

    /// Sends an OS-native atomic paste chord (`Ctrl+V` / `Cmd+V`) when supported directly by the backend.
    fn send_native_paste() -> Option<Result<(), PlatformError>>;

    /// Sends an OS-native atomic paste chord for the requested [`PasteShortcut`].
    ///
    /// Defaults to forwarding to [`Self::send_native_paste`].
    fn send_native_paste_with_shortcut(
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        let _ = shortcut;
        Self::send_native_paste()
    }

    /// Sends an OS-native atomic single-key tap (`Tab` / `Enter`) when supported directly by the backend.
    fn send_native_key_tap(key: SimulatedKey) -> Option<Result<(), PlatformError>>;
}

/// Own-window role registration, shadow/hit-test styling, z-order, borderless move/resize,
/// freeze-curtain transitions, and hover-preview popup coordination.
pub trait WindowBackend {
    /// Records the active native window handle belonging to the main floating panel.
    fn remember_own_window_hwnd();

    /// Clears the cached main floating panel handle and any attached subclass/observer state.
    fn reset_own_window_hwnd();

    /// Registers the active native window handle under `WindowRole::HoverPreview`.
    fn register_hover_preview_hwnd();

    /// Clears the cached hover preview popup handle when the preview window is destroyed.
    fn reset_hover_preview_popup_hwnd();

    /// Registers the active native window handle under `WindowRole::TrayMenu`.
    fn register_tray_popup_hwnd();

    /// Clears the cached transient tray popup handle when the tray menu closes.
    fn reset_transient_popup_hwnd();

    /// Updates the always-on-top z-order of the main floating window without stealing focus.
    fn set_own_window_topmost(topmost: bool);

    /// Enables or disables OS-level screen-capture / screen-sharing exclusion on the main window
    /// (Windows `WDA_EXCLUDEFROMCAPTURE` / macOS `NSWindowSharingNone`).
    /// Returns `true` when applied to a live native window, or `false` when unsupported or unavailable.
    fn set_own_window_capture_protection(enabled: bool) -> bool;

    /// Raises the main floating window to the visual front and requests foreground activation.
    fn bring_own_window_to_front(keep_topmost: bool);

    /// Configures custom transparent shadow margins and rounded-corner hit-test pass-through.
    fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32);

    /// Configures and positions a transient popup window (e.g. tray menu) beside an anchor point.
    fn configure_transient_popup_window(
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    );

    /// Configures an active desktop pin-sticker window without touching other window roles.
    fn configure_pin_sticker_window();

    /// Initiates an OS-native borderless window drag on the currently active window.
    fn begin_native_window_drag();

    /// Sets interactive border-resize visual bounds `(min_w, min_h, max_w, max_h)` in physical
    /// pixels for the upcoming user drag-resize operation. Backends that enforce OS-level track
    /// bounds (e.g. Win32 `WM_GETMINMAXINFO`) reset automatically once the resize loop ends so
    /// programmatic capsule shrinks are never constrained.
    fn set_own_window_resize_bounds(
        _min_vis_w: i32,
        _min_vis_h: i32,
        _max_vis_w: i32,
        _max_vis_h: i32,
    ) {
    }

    /// Initiates an OS-native borderless window resize from the specified edge or corner.
    fn begin_native_window_resize(edge: WindowResizeEdge);

    /// Returns the physical screen visual rect `(l, t, r, b)` of the main floating window.
    fn own_window_visual_rect() -> Option<ScreenRect>;

    /// Returns the physical screen visual top-left origin `(x, y)` of the main floating window.
    fn own_window_visual_origin() -> Option<ScreenPoint>;

    /// Moves the main floating window's visual top-left corner directly to `(phys_visual_x, phys_visual_y)`.
    fn move_own_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool;

    /// Atomically applies exact physical visual bounds and optional topmost state without stealing focus.
    fn apply_own_window_visual_bounds(
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        topmost: Option<bool>,
    ) -> bool;

    /// Predicts the settled clamped visual origin for a resize without mutating the native window.
    fn predict_clamped_visual_origin(
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint>;

    /// Atomically resizes the main floating window while clamping its visual box inside the monitor work area.
    fn resize_own_window_clamped(
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint>;

    /// Forces an immediate synchronous paint of the main window when supported by the OS.
    fn flush_own_window_paint();

    /// Begins a zero-tear atomic window reposition/resize transition (e.g. DWM cloak + freeze curtain).
    fn begin_atomic_window_transition(
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> bool;

    /// Finishes an active atomic window transition, optionally waiting for compositor vsync latch.
    fn finish_atomic_window_transition(wait_vsync: bool);

    /// Configures and positions the non-activating hover preview popup beside the main panel.
    /// Returns `true` if placed on the left, `false` if placed on the right.
    fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool;

    /// Hides the cached hover preview popup immediately without destroying its OS window.
    fn hide_hover_preview_popup();

    /// Activates the visible hover preview popup in-place when this process is foreground.
    fn activate_hover_preview_popup();

    /// Smoothly restores OS foreground focus from the hover preview popup back to the main panel.
    fn restore_main_window_focus_from_hover_preview();

    /// Returns whether the OS cursor currently lies inside the main floating window bounds.
    fn is_cursor_over_own_window() -> Option<bool>;

    /// Returns whether the OS cursor currently lies inside the interactive hover preview card.
    fn is_cursor_over_hover_preview() -> Option<bool>;

    /// Returns whether the OS cursor currently lies inside the visible custom tray menu card
    /// (excluding any outer transparent shadow margin).
    fn is_cursor_over_tray_menu() -> Option<bool> {
        None
    }
}

/// Multi-monitor HiDPI display work areas and global pointer geometry queries.
pub trait DisplayBackend {
    /// Returns the current OS cursor `(x, y)` coordinates in physical screen pixels.
    fn cursor_screen_pos() -> Option<ScreenPoint>;

    /// Returns the current OS cursor vertical coordinate `y` in physical screen pixels.
    fn cursor_screen_y() -> Option<i32>;

    /// Returns the physical monitor work area hosting the main floating window.
    fn own_window_monitor_work_area() -> Option<ScreenRect>;

    /// Returns the physical monitor work area hosting the current OS mouse cursor.
    fn cursor_monitor_work_area() -> Option<ScreenRect>;

    /// Returns the physical monitor work area containing or nearest to `(phys_x, phys_y)`.
    fn monitor_work_area_at(phys_x: i32, phys_y: i32) -> Option<ScreenRect>;

    /// Returns the physical work areas of all active desktop monitors.
    fn all_monitor_work_areas() -> Vec<ScreenRect>;
}

/// Cross-application OS-native drag-out export.
pub trait DragBackend {
    /// Initiates an OS-native drag-and-drop operation carrying `data` to external applications.
    fn start_native_drag(data: &NativeDragData) -> NativeDragOutcome;
}

/// Aggregate compile-time contract implemented automatically by any OS backend
/// satisfying all six orthogonal backend traits.
pub trait PlatformBackend:
    SystemBackend + FocusBackend + InputBackend + WindowBackend + DisplayBackend + DragBackend
{
}

impl<T> PlatformBackend for T where
    T: SystemBackend + FocusBackend + InputBackend + WindowBackend + DisplayBackend + DragBackend
{
}

/// Compile-time contract verification helper ensuring `T` satisfies every method signature
/// across all six orthogonal backend traits.
pub fn assert_platform_backend_contract<T: PlatformBackend>() {
    // SystemBackend
    let _: fn() -> PlatformCapabilities = T::detect_capabilities;
    let _: fn() -> bool = T::has_confidential_clipboard_marker;
    let _: fn() -> bool = T::has_deferred_word_link_object;
    let _: fn() -> bool = T::is_secure_event_input_enabled;
    let _: fn() -> Option<u64> = T::clipboard_sequence_number;
    let _: fn() -> i32 = T::local_utc_offset_seconds;
    let _: fn() = T::trim_process_working_set;
    let _: fn() -> Option<T::SingleInstanceHandle> = T::try_acquire_single_instance;
    let _: fn(&mut T::SingleInstanceHandle) = T::release_single_instance;
    let _: fn(&Path, &Path) -> io::Result<()> = T::atomic_swap_directories;
    let _: fn(&str, &str, &str) -> io::Result<bool> = T::show_native_confirm_dialog;
    let _: fn(&str) -> Result<(), PlatformError> = T::open_external_url;
    let _: fn(&str) -> Result<(), PlatformError> = T::reveal_file_in_os;

    // FocusBackend
    let _: fn() -> ActiveWindowInfo = T::query_active_window_info;
    let _: fn() -> Option<ForegroundWindowToken> = T::capture_foreground_window;
    let _: fn(ForegroundWindowToken) -> Result<(), PlatformError> = T::restore_foreground_window;
    let _: fn(ForegroundWindowToken) -> bool = T::is_foreground_window;
    let _: fn(ForegroundWindowToken) -> bool = T::is_foreground_target_elevated;
    let _: fn() -> bool = T::is_own_process_foreground;
    let _: fn() -> Vec<String> = T::list_running_desktop_apps;
    let _: fn() -> Option<ScreenRect> = T::foreground_caret_screen_rect;
    let _: fn() -> bool = T::is_fullscreen_app_active;

    // InputBackend
    let _: fn(&str) -> bool = T::is_hotkey_modifier_held;
    let _: fn(&str) -> bool = T::is_hotkey_main_key_held;
    let _: fn() -> bool = T::are_any_modifiers_held;
    let _: fn() -> bool = T::is_left_mouse_button_down;
    let _: fn() -> bool = T::is_any_mouse_button_down;
    let _: fn() -> bool = T::is_accessibility_trusted;
    let _: fn() -> Option<Result<(), PlatformError>> = T::send_native_paste;
    let _: fn(PasteShortcut) -> Option<Result<(), PlatformError>> =
        T::send_native_paste_with_shortcut;
    let _: fn(SimulatedKey) -> Option<Result<(), PlatformError>> = T::send_native_key_tap;

    // WindowBackend
    let _: fn() = T::remember_own_window_hwnd;
    let _: fn() = T::reset_own_window_hwnd;
    let _: fn() = T::register_hover_preview_hwnd;
    let _: fn() = T::reset_hover_preview_popup_hwnd;
    let _: fn() = T::register_tray_popup_hwnd;
    let _: fn() = T::reset_transient_popup_hwnd;
    let _: fn(bool) = T::set_own_window_topmost;
    let _: fn(bool) -> bool = T::set_own_window_capture_protection;
    let _: fn(bool) = T::bring_own_window_to_front;
    let _: fn(i32, i32) = T::configure_custom_shadow_window;
    let _: fn(i32, i32, i32, i32, i32) = T::configure_transient_popup_window;
    let _: fn() = T::configure_pin_sticker_window;
    let _: fn() = T::begin_native_window_drag;
    let _: fn(WindowResizeEdge) = T::begin_native_window_resize;
    let _: fn() -> Option<ScreenRect> = T::own_window_visual_rect;
    let _: fn() -> Option<ScreenPoint> = T::own_window_visual_origin;
    let _: fn(i32, i32) -> bool = T::move_own_window_visual_to;
    let _: fn(i32, i32, i32, i32, Option<bool>) -> bool = T::apply_own_window_visual_bounds;
    let _: fn(i32, i32, Option<ScreenPoint>, i32) -> Option<ScreenPoint> =
        T::predict_clamped_visual_origin;
    let _: fn(i32, i32, Option<ScreenPoint>, i32) -> Option<ScreenPoint> =
        T::resize_own_window_clamped;
    let _: fn() = T::flush_own_window_paint;
    let _: fn(i32, i32, i32, i32, bool) -> bool = T::begin_atomic_window_transition;
    let _: fn(bool) = T::finish_atomic_window_transition;
    let _: fn(HoverPopupPlacement) -> bool = T::position_hover_preview_popup;
    let _: fn() = T::hide_hover_preview_popup;
    let _: fn() = T::activate_hover_preview_popup;
    let _: fn() = T::restore_main_window_focus_from_hover_preview;
    let _: fn() -> Option<bool> = T::is_cursor_over_own_window;
    let _: fn() -> Option<bool> = T::is_cursor_over_hover_preview;

    // DisplayBackend
    let _: fn() -> Option<ScreenPoint> = T::cursor_screen_pos;
    let _: fn() -> Option<i32> = T::cursor_screen_y;
    let _: fn() -> Option<ScreenRect> = T::own_window_monitor_work_area;
    let _: fn() -> Option<ScreenRect> = T::cursor_monitor_work_area;
    let _: fn(i32, i32) -> Option<ScreenRect> = T::monitor_work_area_at;
    let _: fn() -> Vec<ScreenRect> = T::all_monitor_work_areas;

    // DragBackend
    let _: fn(&NativeDragData) -> NativeDragOutcome = T::start_native_drag;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyBackend;

    impl SystemBackend for DummyBackend {
        type SingleInstanceHandle = ();

        fn detect_capabilities() -> PlatformCapabilities {
            PlatformCapabilities::windows_desktop()
        }
        fn has_confidential_clipboard_marker() -> bool {
            false
        }
        fn clipboard_sequence_number() -> Option<u64> {
            Some(1)
        }
        fn local_utc_offset_seconds() -> i32 {
            0
        }
        fn trim_process_working_set() {}
        fn try_acquire_single_instance() -> Option<Self::SingleInstanceHandle> {
            Some(())
        }
        fn release_single_instance(_handle: &mut Self::SingleInstanceHandle) {}
        fn atomic_swap_directories(_a: &Path, _b: &Path) -> io::Result<()> {
            Ok(())
        }
        fn show_native_confirm_dialog(
            _title: &str,
            _message: &str,
            _confirm_label: &str,
        ) -> io::Result<bool> {
            Ok(false)
        }
        fn open_external_url(_url: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn reveal_file_in_os(_raw_path: &str) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    impl FocusBackend for DummyBackend {
        fn query_active_window_info() -> ActiveWindowInfo {
            ActiveWindowInfo::default()
        }
        fn capture_foreground_window() -> Option<ForegroundWindowToken> {
            None
        }
        fn restore_foreground_window(_token: ForegroundWindowToken) -> Result<(), PlatformError> {
            Ok(())
        }
        fn is_foreground_window(_token: ForegroundWindowToken) -> bool {
            false
        }
        fn is_foreground_target_elevated(_token: ForegroundWindowToken) -> bool {
            false
        }
        fn is_own_process_foreground() -> bool {
            false
        }
        fn list_running_desktop_apps() -> Vec<String> {
            Vec::new()
        }
        fn foreground_caret_screen_rect() -> Option<ScreenRect> {
            None
        }
    }

    impl InputBackend for DummyBackend {
        fn is_hotkey_modifier_held(_hotkey_spec: &str) -> bool {
            false
        }
        fn is_hotkey_main_key_held(_hotkey_spec: &str) -> bool {
            false
        }
        fn are_any_modifiers_held() -> bool {
            false
        }
        fn is_left_mouse_button_down() -> bool {
            false
        }
        fn is_any_mouse_button_down() -> bool {
            false
        }
        fn is_accessibility_trusted() -> bool {
            true
        }
        fn send_native_paste() -> Option<Result<(), PlatformError>> {
            None
        }
        fn send_native_key_tap(_key: SimulatedKey) -> Option<Result<(), PlatformError>> {
            None
        }
    }

    impl WindowBackend for DummyBackend {
        fn remember_own_window_hwnd() {}
        fn reset_own_window_hwnd() {}
        fn register_hover_preview_hwnd() {}
        fn reset_hover_preview_popup_hwnd() {}
        fn register_tray_popup_hwnd() {}
        fn reset_transient_popup_hwnd() {}
        fn set_own_window_topmost(_topmost: bool) {}
        fn set_own_window_capture_protection(_enabled: bool) -> bool {
            false
        }
        fn bring_own_window_to_front(_keep_topmost: bool) {}
        fn configure_custom_shadow_window(_phys_shadow_margin: i32, _phys_corner_radius: i32) {}
        fn configure_transient_popup_window(
            _phys_anchor_x: i32,
            _phys_anchor_y: i32,
            _phys_visual_w: i32,
            _phys_visual_h: i32,
            _phys_shadow_margin: i32,
        ) {
        }
        fn configure_pin_sticker_window() {}
        fn begin_native_window_drag() {}
        fn begin_native_window_resize(_edge: WindowResizeEdge) {}
        fn own_window_visual_rect() -> Option<ScreenRect> {
            None
        }
        fn own_window_visual_origin() -> Option<ScreenPoint> {
            None
        }
        fn move_own_window_visual_to(_phys_visual_x: i32, _phys_visual_y: i32) -> bool {
            false
        }
        fn apply_own_window_visual_bounds(
            _phys_vis_x: i32,
            _phys_vis_y: i32,
            _phys_vis_w: i32,
            _phys_vis_h: i32,
            _topmost: Option<bool>,
        ) -> bool {
            false
        }
        fn predict_clamped_visual_origin(
            _phys_visual_width: i32,
            _phys_visual_height: i32,
            _preferred_visual_origin: Option<ScreenPoint>,
            _phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            None
        }
        fn resize_own_window_clamped(
            _phys_visual_width: i32,
            _phys_visual_height: i32,
            _preferred_visual_origin: Option<ScreenPoint>,
            _phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            None
        }
        fn flush_own_window_paint() {}
        fn begin_atomic_window_transition(
            _phys_vis_x: i32,
            _phys_vis_y: i32,
            _phys_vis_w: i32,
            _phys_vis_h: i32,
            _flush_before_capture: bool,
        ) -> bool {
            false
        }
        fn finish_atomic_window_transition(_wait_vsync: bool) {}
        fn position_hover_preview_popup(_placement: HoverPopupPlacement) -> bool {
            false
        }
        fn hide_hover_preview_popup() {}
        fn activate_hover_preview_popup() {}
        fn restore_main_window_focus_from_hover_preview() {}
        fn is_cursor_over_own_window() -> Option<bool> {
            None
        }
        fn is_cursor_over_hover_preview() -> Option<bool> {
            None
        }
    }

    impl DisplayBackend for DummyBackend {
        fn cursor_screen_pos() -> Option<ScreenPoint> {
            None
        }
        fn cursor_screen_y() -> Option<i32> {
            None
        }
        fn own_window_monitor_work_area() -> Option<ScreenRect> {
            None
        }
        fn cursor_monitor_work_area() -> Option<ScreenRect> {
            None
        }
        fn monitor_work_area_at(_phys_x: i32, _phys_y: i32) -> Option<ScreenRect> {
            None
        }
        fn all_monitor_work_areas() -> Vec<ScreenRect> {
            Vec::new()
        }
    }

    impl DragBackend for DummyBackend {
        fn start_native_drag(_data: &NativeDragData) -> NativeDragOutcome {
            NativeDragOutcome::Unsupported
        }
    }

    #[test]
    fn blanket_platform_backend_impl_satisfies_full_contract() {
        assert_platform_backend_contract::<DummyBackend>();
        assert_eq!(DummyBackend::clipboard_sequence_number(), Some(1));
        assert!(DummyBackend::detect_capabilities().auto_paste);
    }
}
