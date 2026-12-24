//! LAN quick-drop session settings and the clip offered to the paired phone.
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Default pairing session Time-To-Live (`300 seconds`) before automatic socket shutdown.
pub const DEFAULT_LAN_DROP_TTL_SECS: u64 = 300;
/// Configuration parameters for starting an on-demand LAN drop server session.
#[derive(Debug, Clone)]
pub struct LanDropConfig {
    /// Interface IP address to bind (`"0.0.0.0"` in production; `"127.0.0.1"` in loopback tests).
    pub bind_ip: String,
    /// Optional explicit TCP port (`0` requests an OS-assigned ephemeral port).
    pub port: u16,
    /// Optional host override advertised inside the QR pairing URL.
    pub advertise_host: Option<String>,
    /// Session lifetime after which the server automatically closes its listening port.
    pub ttl: Duration,
    /// Pixel scale per QR module when rasterizing the pairing QR code.
    pub qr_module_px: u32,
}
impl Default for LanDropConfig {
    fn default() -> Self {
        Self {
            bind_ip: "0.0.0.0".to_owned(),
            port: 0,
            advertise_host: None,
            ttl: Duration::from_secs(DEFAULT_LAN_DROP_TTL_SECS),
            qr_module_px: 8,
        }
    }
}
/// Optional desktop clipboard item snapshot shared for one-tap viewing/copying on the paired phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LanSharedClip {
    Text {
        plain: String,
    },
    Image {
        png_bytes: Vec<u8>,
        width: u32,
        height: u32,
    },
}
