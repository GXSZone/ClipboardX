#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-06`): Cocoa `NSDraggingSession` cross-app drag-out.

use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};

/// macOS Cocoa native drag-out backend.
#[derive(Debug, Default)]
pub struct MacosDragBackend;

impl MacosDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl NativeDragBackend for MacosDragBackend {
    fn start_native_drag(&self, _data: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}
