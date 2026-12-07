#![forbid(unsafe_code)]

//! Pure-safe platform contract for multi-monitor work-area discovery, pointer coordinates,
//! EWMH `_NET_WORKAREA` quad parsing, and Wayland display environment detection.

use cbx_model::{ScreenPoint, ScreenRect, WindowResizeEdge};

/// Multi-monitor HiDPI display work areas and global pointer geometry queries.
pub trait DisplayBackend: Send + Sync {
    /// Returns the current OS cursor `(x, y)` coordinates in physical screen pixels.
    fn cursor_screen_pos(&self) -> Option<ScreenPoint>;

    /// Returns the current OS cursor vertical coordinate `y` in physical screen pixels.
    fn cursor_screen_y(&self) -> Option<i32> {
        self.cursor_screen_pos().map(|(_, y)| y)
    }

    /// Returns the physical monitor work area hosting the main floating window.
    fn main_window_monitor_work_area(&self) -> Option<ScreenRect>;

    /// Returns the physical monitor work area hosting the current OS mouse cursor.
    fn cursor_monitor_work_area(&self) -> Option<ScreenRect> {
        let (cx, cy) = self.cursor_screen_pos()?;
        self.monitor_work_area_at(cx, cy)
    }

    /// Returns the physical monitor work area containing or nearest to `(phys_x, phys_y)`.
    fn monitor_work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<ScreenRect>;

    /// Returns the physical work areas of all active desktop monitors.
    fn all_monitor_work_areas(&self) -> Vec<ScreenRect>;
}

/// Parses X11 `WM_CLASS` property bytes (`instance\0class\0`) into `(instance, class)`.
pub fn parse_wm_class_bytes(bytes: &[u8]) -> (Option<String>, Option<String>) {
    let mut parts = bytes
        .split(|&b| b == 0)
        .filter(|seg| !seg.is_empty())
        .map(|seg| String::from_utf8_lossy(seg).trim().to_owned())
        .filter(|s| !s.is_empty());
    let instance = parts.next();
    let class_name = parts.next();
    (instance, class_name)
}

/// Parses EWMH `_NET_WORKAREA` 4-tuples `(x, y, width, height)` into `(left, top, right, bottom)` rects.
pub fn parse_net_workarea_quads(values: &[u64]) -> Vec<ScreenRect> {
    values
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|&[raw_x, raw_y, raw_w, raw_h]| {
            let x = i32::try_from(raw_x).ok()?;
            let y = i32::try_from(raw_y).ok()?;
            let w = i32::try_from(raw_w).ok()?;
            let h = i32::try_from(raw_h).ok()?;
            if w > 0 && h > 0 {
                Some((x, y, x.saturating_add(w), y.saturating_add(h)))
            } else {
                None
            }
        })
        .collect()
}

/// Maps [`WindowResizeEdge`] to EWMH `_NET_WM_MOVERESIZE_*` direction constants.
pub const fn x11_moveresize_direction(edge: WindowResizeEdge) -> i64 {
    match edge {
        WindowResizeEdge::TopLeft => 0,
        WindowResizeEdge::Top => 1,
        WindowResizeEdge::TopRight => 2,
        WindowResizeEdge::Right => 3,
        WindowResizeEdge::BottomRight => 4,
        WindowResizeEdge::Bottom => 5,
        WindowResizeEdge::BottomLeft => 6,
        WindowResizeEdge::Left => 7,
    }
}

/// Detects whether Wayland environment variables indicate a Wayland desktop session.
pub fn is_wayland_env(has_wayland_display: bool, xdg_session_type: Option<&str>) -> bool {
    has_wayland_display
        || xdg_session_type
            .map(|s| s.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Reads `WAYLAND_DISPLAY` and `XDG_SESSION_TYPE` from the current process environment.
pub fn is_wayland_env_from_process() -> bool {
    let has_wayland_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let xdg_session_type = std::env::var("XDG_SESSION_TYPE").ok();
    is_wayland_env(has_wayland_display, xdg_session_type.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_x11_wm_class_workarea_and_wayland_env() {
        assert_eq!(
            parse_wm_class_bytes(b"code\0Code\0"),
            (Some("code".to_owned()), Some("Code".to_owned()))
        );
        assert_eq!(parse_wm_class_bytes(b"\0\0"), (None, None));
        assert_eq!(
            parse_net_workarea_quads(&[0, 32, 1920, 1048, 0, 0, 0, 0]),
            vec![(0, 32, 1920, 1080)]
        );
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::BottomRight), 4);
        assert!(is_wayland_env(true, None));
        assert!(is_wayland_env(false, Some("Wayland")));
        assert!(!is_wayland_env(false, Some("x11")));
    }
}
