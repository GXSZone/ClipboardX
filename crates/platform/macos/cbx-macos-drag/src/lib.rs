#![allow(unsafe_code)]

//! macOS Cocoa `NSDraggingSession` cross-application drag-out export for text, URLs, files,
//! and PNG images.

mod staging;

#[cfg(target_os = "macos")]
mod cocoa_drag;

use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};

pub use staging::{
    ActiveNativeDragGuard, is_http_url, is_native_drag_active, mark_native_drag_finished,
    sanitize_drag_png_name, stage_image_png_for_drag,
};

/// macOS Cocoa native drag-out backend.
#[derive(Debug, Default)]
pub struct MacosDragBackend;

impl MacosDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl NativeDragBackend for MacosDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        #[cfg(target_os = "macos")]
        {
            cocoa_drag::start_native_drag(data)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = data;
            NativeDragOutcome::Unsupported
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_backend_handles_non_macos_fallback_cleanly() {
        let backend = MacosDragBackend::new();
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text("hello".to_owned())),
            NativeDragOutcome::Unsupported
        );
        let _ = backend;
    }
}
