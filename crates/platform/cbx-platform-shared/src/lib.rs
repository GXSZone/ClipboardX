#![forbid(unsafe_code)]

//! Unified pure-safe OS platform contracts, clipboard codecs, privacy markers, drag-out encoders,
//! keycode tables, hotkey slot planning, single-instance locks, and desktop capability traits.

pub mod audio_cue;
pub mod clipboard;
pub mod desktop;
pub mod display;
pub mod drag;
pub mod input;
pub mod system;
pub mod unc_path;
pub mod window_focus;
pub mod window_frame;
pub mod window_state;

pub use audio_cue::*;
pub use clipboard::*;
pub use desktop::*;
pub use display::*;
pub use drag::*;
pub use input::*;
pub use system::*;
pub use unc_path::*;
pub use window_focus::*;
pub use window_frame::*;
pub use window_state::*;
