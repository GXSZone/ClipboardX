#![forbid(unsafe_code)]

//! Shared pure-safe UI contracts for ClipboardX: cross-view request types, narrow runtime
//! capability ports, the single-source-of-truth focus driver, the GPUI platform bridge,
//! cross-feature formatting helpers, and headless GPUI test support.

pub mod focus_driver;
pub mod formatting;
pub mod image_decode;
pub mod image_registry;
pub mod platform_bridge;
#[cfg(feature = "test-support")]
pub mod test_support;
pub mod view_ports;
pub mod view_types;
