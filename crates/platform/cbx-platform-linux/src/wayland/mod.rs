//! Linux native Wayland windowing, data-control clipboard, and XDG Portal hotkey backends.

pub mod clipboard;
pub mod input_drag;
#[cfg(any(target_os = "linux", test))]
mod watch_supervisor;
pub mod window;
