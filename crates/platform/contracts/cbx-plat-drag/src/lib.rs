#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-06`): cross-application OS-native drag-out export
//! (Windows OLE `DoDragDrop`, macOS `NSDraggingSession`, Linux X11 XDND / Wayland fallback).

use std::path::PathBuf;

/// Payload prepared for OS-native cross-application drag-out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDragData {
    Text(String),
    Files(Vec<PathBuf>),
    ImagePng {
        png_bytes: Vec<u8>,
        suggested_file_name: String,
    },
}

/// Result reported once the OS drag-and-drop session completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeDragOutcome {
    Accepted,
    Cancelled,
    Unsupported,
}

/// Encodes local filesystem paths as RFC 8089 `text/uri-list` (`file://...`) lines for X11/Wayland XDND.
pub fn encode_uri_list(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        let raw = path.to_string_lossy();
        out.push_str("file://");
        for byte in raw.as_bytes() {
            match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                    out.push(*byte as char);
                }
                other => {
                    const HEX: &[u8; 16] = b"0123456789ABCDEF";
                    out.push('%');
                    out.push(HEX[(other >> 4) as usize] as char);
                    out.push(HEX[(other & 0x0F) as usize] as char);
                }
            }
        }
        out.push_str("\r\n");
    }
    out
}

/// Single-responsibility OS backend contract for native drag-out to external applications.
pub trait NativeDragBackend: Send + Sync {
    /// Initiates a synchronous OS-native drag session carrying `data`.
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_paths_into_rfc8089_uri_list() {
        let paths = vec![PathBuf::from("/tmp/hello world.png")];
        assert_eq!(encode_uri_list(&paths), "file:///tmp/hello%20world.png\r\n");
    }
}
