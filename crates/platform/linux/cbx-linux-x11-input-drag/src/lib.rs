#![allow(unsafe_code)]

//! Isolated Linux X11 [`cbx_plat_input::InputBackend`] and [`cbx_plat_drag::DragBackend`] micro-crate.
//!
//! Combines zero-`enigo` `libXtst.so.6` synthetic paste and control-key injection, `XQueryKeymap`
//! physical modifier/key polling, `global-hotkey` three-slot shortcut registration, and the native
//! X11 XDND v5 drag-and-drop source state machine.

mod drag_xdnd;
mod input;
#[cfg(target_os = "linux")]
mod x11_ffi;

pub use drag_xdnd::{
    LinuxX11DragBackend, XDND_DROP_FINISH_TIMEOUT, encode_xdnd_enter_flags, pack_xdnd_position_xy,
    parse_xdnd_status_accepts, resolve_xdnd_finished_dropped,
};
pub use input::{
    EVDEV_FALLBACK_V_KEYCODE, HotkeyDispatchGenerationGuard, LinuxX11InputBackend,
    execute_x11_paste_sequence_with, plan_x11_paste_sequence, resolve_v_keycode,
};
