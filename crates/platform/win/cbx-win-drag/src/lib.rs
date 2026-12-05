#![allow(unsafe_code)]

//! Windows OLE `DoDragDrop` native drag-out backend (`CF_UNICODETEXT`, `CF_TEXT`, `CF_OEMTEXT`,
//! `UniformResourceLocatorW`, `CF_HDROP`, and temporary PNG staging).

mod ole_com;
mod ole_payload;

use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};

pub use ole_com::is_native_drag_active;
pub use ole_payload::stage_temp_drag_png;

/// Windows OLE native drag-out backend.
#[derive(Debug, Default)]
pub struct WinDragBackend;

impl WinDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl NativeDragBackend for WinDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        ole_com::start_ole_drag(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_drag_payloads_cancel_safely() {
        let backend = WinDragBackend::new();
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text(String::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(Vec::new())),
            NativeDragOutcome::Cancelled
        );
    }
}
