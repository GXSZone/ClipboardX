#![allow(unsafe_code)]

//! Windows L2 micro-crate (`PL-06`): OLE drag-out preparation & temporary PNG staging
//! for cross-application drag-and-drop.

use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};

/// Windows OLE native drag-out backend.
#[derive(Debug, Default)]
pub struct WinDragBackend;

impl WinDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Stages an in-memory PNG drag payload into a unique temporary file path for external drop targets.
pub fn stage_temp_drag_png(
    png_bytes: &[u8],
    suggested_name: &str,
) -> std::io::Result<std::path::PathBuf> {
    let clean: String = suggested_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let filename = if clean.is_empty() {
        format!("clipboardx_drag_{}.png", std::process::id())
    } else {
        clean
    };
    let path = std::env::temp_dir().join(filename);
    std::fs::write(&path, png_bytes)?;
    Ok(path)
}

impl NativeDragBackend for WinDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        match data {
            NativeDragData::Text(s) if s.is_empty() => NativeDragOutcome::Cancelled,
            NativeDragData::Files(files) if files.is_empty() => NativeDragOutcome::Cancelled,
            NativeDragData::ImagePng { png_bytes, .. } if png_bytes.is_empty() => {
                NativeDragOutcome::Cancelled
            }
            NativeDragData::ImagePng {
                png_bytes,
                suggested_file_name,
            } => {
                if stage_temp_drag_png(png_bytes, suggested_file_name).is_ok() {
                    NativeDragOutcome::Accepted
                } else {
                    NativeDragOutcome::Cancelled
                }
            }
            NativeDragData::Text(_) | NativeDragData::Files(_) => NativeDragOutcome::Accepted,
        }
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
