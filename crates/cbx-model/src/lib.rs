#![forbid(unsafe_code)]

//! Single Source of Truth (SSOT) L0 domain contract layer for ClipboardX v2-next.
//!
//! Zero internal crate dependencies, zero OS/UI dependencies, and zero `cfg(target_os)` branches.
//! Centralizes strongly typed IDs, hot/cold clip and vault DTOs, immutable `Arc<AppConfig>`
//! snapshots, theme & layout tokens, platform capability presets, pure cross-layer events,
//! and standardized domain errors.

pub mod capabilities;
pub mod clip;
pub mod error;
pub mod events;
pub mod interaction;
pub mod settings;
pub mod shortcuts;
pub mod theme;

pub use capabilities::*;
pub use clip::*;
pub use error::*;
pub use events::*;
pub use interaction::*;
pub use settings::*;
pub use shortcuts::*;
pub use theme::*;
