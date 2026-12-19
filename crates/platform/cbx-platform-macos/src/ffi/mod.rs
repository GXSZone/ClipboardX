//! Deduplicated macOS Objective-C runtime, AppKit, CoreFoundation, CoreGraphics,
//! ApplicationServices, Carbon, Security, and Darwin FFI bindings shared across the 8 orthogonal
//! capability modules without lateral cross-module dependencies.

#[cfg(target_os = "macos")]
pub(crate) mod appkit;
#[cfg(target_os = "macos")]
pub(crate) mod ax_cg;
#[cfg(target_os = "macos")]
pub(crate) mod capsule;
pub(crate) mod cocoa_display;
#[cfg(target_os = "macos")]
pub(crate) mod daemon_host;
#[cfg(target_os = "macos")]
pub(crate) mod memory;
#[cfg(target_os = "macos")]
pub(crate) mod objc;
pub(crate) mod objc_abi;
#[cfg(target_os = "macos")]
pub(crate) mod pasteboard;
#[cfg(target_os = "macos")]
pub(crate) mod vision_sec;
