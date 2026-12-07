//! Unified mutually exclusive native window role registry and Wayland `app_id` identity policy.
//!
//! Stores opaque non-zero native window handles (`usize`, lossless for Win32 `HWND`, macOS
//! `NSWindow*`, and X11 `Window`) in a single process-wide [`WindowRoleRegistry`] shared across
//! isolated `window-frame` and `window-focus` micro-crates so window identity never splits across
//! separate static instances.

use std::sync::Mutex;

/// Desktop-entry identity emitted on native Wayland so compositors match `clipboardx.desktop`
/// (`StartupWMClass=clipboardx`) and user window rules before windows map.
pub const WAYLAND_DESKTOP_APP_ID: &str = "clipboardx";

/// Application-level GPUI window roles used when constructing `WindowOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppWindowRole {
    MainPanel,
    HoverPreview,
    TrayMenu,
    PinSticker,
}

/// Resolves `WindowOptions::app_id` for any ClipboardX GPUI window under the active compositor,
/// emitting [`WAYLAND_DESKTOP_APP_ID`] exclusively on native Wayland while leaving X11, Windows,
/// and macOS untouched.
pub fn wayland_window_app_id(compositor_name: &str, _role: AppWindowRole) -> Option<String> {
    (compositor_name == "Wayland").then(|| WAYLAND_DESKTOP_APP_ID.to_owned())
}

/// Explicit native window identity roles owned by ClipboardX across all platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowRole {
    /// Main floating clipboard / vault / settings window.
    Main,
    /// Non-activating external hover preview popup window.
    HoverPreview,
    /// Transient custom-rendered system tray context menu popup.
    TrayMenu,
    /// Desktop pinned sticker popup window (supports multiple simultaneous instances).
    PinSticker,
    /// Layered freeze-frame curtain window used during atomic window transitions.
    FreezeCurtain,
}

struct RoleState {
    main: usize,
    hover_preview: usize,
    tray_menu: usize,
    freeze_curtain: usize,
    pin_stickers: Vec<usize>,
}

impl RoleState {
    const fn new() -> Self {
        Self {
            main: 0,
            hover_preview: 0,
            tray_menu: 0,
            freeze_curtain: 0,
            pin_stickers: Vec::new(),
        }
    }

    fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        if self.main == raw {
            Some(WindowRole::Main)
        } else if self.hover_preview == raw {
            Some(WindowRole::HoverPreview)
        } else if self.tray_menu == raw {
            Some(WindowRole::TrayMenu)
        } else if self.freeze_curtain == raw {
            Some(WindowRole::FreezeCurtain)
        } else if self.pin_stickers.contains(&raw) {
            Some(WindowRole::PinSticker)
        } else {
            None
        }
    }

    fn clear_from_all_roles(&mut self, raw: usize) {
        if self.main == raw {
            self.main = 0;
        }
        if self.hover_preview == raw {
            self.hover_preview = 0;
        }
        if self.tray_menu == raw {
            self.tray_menu = 0;
        }
        if self.freeze_curtain == raw {
            self.freeze_curtain = 0;
        }
        self.pin_stickers.retain(|&h| h != raw);
    }
}

/// Inserts a pin-sticker handle into `list` after pruning dead handles according to `is_live`
/// and deduplicating existing entries.
pub fn register_pin_sticker_in<F>(list: &mut Vec<usize>, raw: usize, mut is_live: F)
where
    F: FnMut(usize) -> bool,
{
    list.retain(|&h| h != 0 && is_live(h));
    if raw != 0 && !list.contains(&raw) {
        list.push(raw);
    }
}

/// Thread-safe mutually exclusive window handle registry shared across Windows, macOS, and Linux.
pub struct WindowRoleRegistry {
    state: Mutex<RoleState>,
}

impl Default for WindowRoleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowRoleRegistry {
    /// Creates an empty registry usable in `static` items.
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RoleState::new()),
        }
    }

    /// Registers `raw` under `role`, automatically removing it from any other role first so
    /// two roles can never cross-match the same native window handle.
    pub fn register(&self, role: WindowRole, raw: usize) {
        self.register_with_liveness(role, raw, |_| true);
    }

    /// Registers `raw` under `role`, pruning dead pin-sticker handles via `is_live` when
    /// `role == WindowRole::PinSticker`.
    pub fn register_with_liveness<F>(&self, role: WindowRole, raw: usize, is_live: F)
    where
        F: FnMut(usize) -> bool,
    {
        if raw == 0 {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.clear_from_all_roles(raw);
            match role {
                WindowRole::Main => state.main = raw,
                WindowRole::HoverPreview => state.hover_preview = raw,
                WindowRole::TrayMenu => state.tray_menu = raw,
                WindowRole::FreezeCurtain => state.freeze_curtain = raw,
                WindowRole::PinSticker => {
                    register_pin_sticker_in(&mut state.pin_stickers, raw, is_live);
                }
            }
        }
    }

    /// Clears the registered handle(s) for `role`.
    pub fn unregister(&self, role: WindowRole) {
        if let Ok(mut state) = self.state.lock() {
            match role {
                WindowRole::Main => state.main = 0,
                WindowRole::HoverPreview => state.hover_preview = 0,
                WindowRole::TrayMenu => state.tray_menu = 0,
                WindowRole::FreezeCurtain => state.freeze_curtain = 0,
                WindowRole::PinSticker => state.pin_stickers.clear(),
            }
        }
    }

    /// Removes a specific window handle `raw` from whichever role currently owns it.
    pub fn unregister_handle(&self, raw: usize) {
        if raw == 0 {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.clear_from_all_roles(raw);
        }
    }

    /// Returns the registered handle for `role` (`0` if none; for `PinSticker`, returns the
    /// most recently registered live sticker handle).
    pub fn get(&self, role: WindowRole) -> usize {
        self.state
            .lock()
            .map(|state| match role {
                WindowRole::Main => state.main,
                WindowRole::HoverPreview => state.hover_preview,
                WindowRole::TrayMenu => state.tray_menu,
                WindowRole::FreezeCurtain => state.freeze_curtain,
                WindowRole::PinSticker => state.pin_stickers.last().copied().unwrap_or(0),
            })
            .unwrap_or(0)
    }

    /// Returns a snapshot of all currently registered pin-sticker handles.
    pub fn pin_stickers(&self) -> Vec<usize> {
        self.state
            .lock()
            .map(|state| state.pin_stickers.clone())
            .unwrap_or_default()
    }

    /// Prunes pin-sticker handles for which `is_live` returns `false`.
    pub fn prune_pin_stickers<F>(&self, mut is_live: F)
    where
        F: FnMut(usize) -> bool,
    {
        if let Ok(mut state) = self.state.lock() {
            state.pin_stickers.retain(|&h| h != 0 && is_live(h));
        }
    }

    /// Returns the current role assigned to `raw`, or `None` if unregistered or `0`.
    pub fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        self.state.lock().ok().and_then(|state| state.role_of(raw))
    }

    /// Returns `true` if `raw` is already registered under a role other than `target_role`.
    pub fn is_reserved_for_other_role(&self, raw: usize, target_role: WindowRole) -> bool {
        raw != 0
            && self
                .role_of(raw)
                .is_some_and(|existing| existing != target_role)
    }
}

/// Process-wide singleton [`WindowRoleRegistry`] shared across isolated `window-frame`,
/// `window-focus`, and `display` micro-crates without lateral dependencies.
pub fn global_window_roles() -> &'static WindowRoleRegistry {
    static GLOBAL_ROLES: WindowRoleRegistry = WindowRoleRegistry::new();
    &GLOBAL_ROLES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_app_id_matches_only_native_wayland_across_all_roles() {
        for role in [
            AppWindowRole::MainPanel,
            AppWindowRole::HoverPreview,
            AppWindowRole::TrayMenu,
            AppWindowRole::PinSticker,
        ] {
            assert_eq!(
                wayland_window_app_id("Wayland", role),
                Some("clipboardx".to_owned())
            );
            assert_eq!(wayland_window_app_id("X11", role), None);
            assert_eq!(wayland_window_app_id("headless", role), None);
            assert_eq!(wayland_window_app_id("", role), None);
        }
    }

    #[test]
    fn five_role_registry_enforces_strict_mutual_exclusion() {
        let reg = WindowRoleRegistry::new();
        reg.register(WindowRole::Main, 100);
        reg.register(WindowRole::HoverPreview, 200);
        reg.register(WindowRole::TrayMenu, 300);
        reg.register(WindowRole::PinSticker, 400);
        reg.register(WindowRole::FreezeCurtain, 500);

        assert_eq!(reg.get(WindowRole::Main), 100);
        assert_eq!(reg.get(WindowRole::HoverPreview), 200);
        assert_eq!(reg.get(WindowRole::TrayMenu), 300);
        assert_eq!(reg.get(WindowRole::PinSticker), 400);
        assert_eq!(reg.get(WindowRole::FreezeCurtain), 500);

        assert_eq!(reg.role_of(0), None);
        assert_eq!(reg.role_of(500), Some(WindowRole::FreezeCurtain));
        assert!(reg.is_reserved_for_other_role(500, WindowRole::Main));
        assert!(!reg.is_reserved_for_other_role(500, WindowRole::FreezeCurtain));
        assert!(!reg.is_reserved_for_other_role(0, WindowRole::Main));

        reg.register(WindowRole::Main, 200);
        assert_eq!(reg.get(WindowRole::Main), 200);
        assert_eq!(reg.get(WindowRole::HoverPreview), 0);
        assert_eq!(reg.role_of(100), None);

        reg.register(WindowRole::Main, 0);
        assert_eq!(reg.get(WindowRole::Main), 200);

        reg.unregister_handle(500);
        assert_eq!(reg.get(WindowRole::FreezeCurtain), 0);
        assert_eq!(reg.get(WindowRole::TrayMenu), 300);
    }

    #[test]
    fn pin_sticker_registry_supports_multiple_stickers_dedup_and_liveness_pruning() {
        let reg = WindowRoleRegistry::new();
        reg.register_with_liveness(WindowRole::PinSticker, 101, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 202, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 303, |h| h != 101);
        assert_eq!(reg.pin_stickers(), vec![202, 303]);
        assert_eq!(reg.get(WindowRole::PinSticker), 303);

        reg.register_with_liveness(WindowRole::PinSticker, 202, |_| true);
        assert_eq!(reg.pin_stickers(), vec![303, 202]);

        reg.register(WindowRole::HoverPreview, 202);
        assert_eq!(reg.pin_stickers(), vec![303]);
        assert_eq!(reg.get(WindowRole::HoverPreview), 202);

        reg.prune_pin_stickers(|_| false);
        assert!(reg.pin_stickers().is_empty());
        assert_eq!(reg.get(WindowRole::PinSticker), 0);
    }

    #[test]
    fn register_pin_sticker_in_prunes_dead_and_zero_handles() {
        let mut list = vec![0, 10, 20];
        register_pin_sticker_in(&mut list, 30, |h| h != 10);
        assert_eq!(list, vec![20, 30]);
        register_pin_sticker_in(&mut list, 20, |_| true);
        assert_eq!(list, vec![20, 30]);
        register_pin_sticker_in(&mut list, 0, |_| true);
        assert_eq!(list, vec![20, 30]);
    }
}
