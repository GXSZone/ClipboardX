//! Pure-safe platform contract for capability detection, fail-closed credential policy probes,
//! timezone offsets, working-set trimming, atomic directory swaps, native dialogs, external URLs,
//! file reveals, and OS built-in native OCR providers.

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{OcrError, OcrOutput, OcrProvider, PlatformCapabilities, PlatformError, SoundCue};

/// Fallback no-op native OCR provider on platforms without built-in OS OCR APIs (e.g. Linux).
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableNativeOcrProvider;

impl OcrProvider for UnavailableNativeOcrProvider {
    fn id(&self) -> &str {
        "native.unavailable"
    }

    fn display_name(&self) -> &str {
        "Native OS OCR Unavailable (Install Plugin)"
    }

    fn is_available(&self) -> bool {
        false
    }

    fn recognize_png(&self, _: &[u8], _: Option<&str>) -> Result<OcrOutput, OcrError> {
        Err(OcrError::Unavailable(
            "no built-in OS OCR on this platform; install an OCR plugin in Settings".to_owned(),
        ))
    }
}

/// System-level capability detection, OS dialogs, shell actions, native OCR, and atomic swaps.
pub trait SystemBackend: Send + Sync {
    /// Probes the live desktop capability matrix for the active OS session.
    fn detect_capabilities(&self) -> PlatformCapabilities;

    /// Returns `true` when OS-level Secure Event Input is currently enabled.
    fn is_secure_event_input_enabled(&self) -> bool {
        false
    }

    /// Returns the local timezone offset relative to UTC in seconds (e.g. `+28800` for `UTC+08:00`).
    fn local_utc_offset_seconds(&self) -> i32;

    /// Hints the OS to trim idle working-set memory pages while ClipboardX is hidden or in standby.
    fn trim_process_working_set(&self);

    /// Releases unused allocator arenas during active background work (e.g. image capture, OCR, or
    /// maintenance) without forcing aggressive standby working-set page-out while a UI window may
    /// still be interactive.
    fn trim_allocator_caches(&self) {
        self.trim_process_working_set();
    }

    /// Atomically exchanges two directories on the same filesystem/volume.
    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        swap_directories_with_rollback(a, b)
    }

    /// Displays a blocking OS-native confirmation alert and returns `true` if confirmed.
    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool>;

    /// Opens an `http://` or `https://` URL in the user's default system browser.
    fn open_external_url(&self, url: &str) -> Result<(), PlatformError>;

    /// Reveals or selects a local file/directory in the OS native file manager.
    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError>;

    /// Returns the platform's built-in native OCR provider (WinRT / macOS Vision / unavailable).
    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(UnavailableNativeOcrProvider)
    }

    /// Applies OS-specific flags to a short-lived background helper child command (e.g. suppressing
    /// transient console windows on Windows).
    fn configure_background_child_command(&self, _cmd: &mut Command) {}

    /// Plays a non-blocking, short feedback sound cue when enabled by user preferences.
    fn play_sound_cue(&self, _cue: SoundCue) {}

    /// Returns optional platform-specific environment overrides applied strictly to ephemeral UI
    /// worker subprocesses (for example, Linux hybrid-GPU Vulkan ICD/device affinity shielding so
    /// suspended discrete GPUs are not woken by Vulkan loader enumeration).
    fn ui_worker_launch_env_overrides(&self) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Validates that `url` is a safe `http://` or `https://` URL without control characters.
pub fn validate_external_http_url(url: &str) -> Result<&str, PlatformError> {
    let trimmed = url.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
        || !(trimmed
            .get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
            || trimmed
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("http://")))
    {
        return Err(PlatformError::Unsupported(format!(
            "refusing to open non-HTTP(S) URL: {trimmed}"
        )));
    }
    Ok(trimmed)
}

/// Validates that `raw_path` is a non-empty local path string without control characters.
pub fn validate_reveal_path(raw_path: &str) -> Result<&str, PlatformError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(PlatformError::Unsupported(
            "cannot reveal empty or control-character path".to_owned(),
        ));
    }
    Ok(trimmed)
}

/// Parses a Unix `date +%z` timezone offset string (e.g. `"+0800"`, `"-0530"`) into seconds.
pub fn parse_utc_offset_z(raw: &str) -> i32 {
    let trimmed = raw.trim();
    if trimmed.len() < 5 {
        return 0;
    }
    let sign = match trimmed.as_bytes()[0] {
        b'-' => -1,
        b'+' => 1,
        _ => return 0,
    };
    let hours = trimmed[1..3].parse::<i32>().unwrap_or(0);
    let mins = trimmed[3..5].parse::<i32>().unwrap_or(0);
    sign * (hours * 3600 + mins * 60)
}

/// Queries and caches the local UTC offset in seconds via Unix `date +%z`.
pub fn query_unix_utc_offset_seconds() -> i32 {
    static OFFSET_SECS: OnceLock<i32> = OnceLock::new();
    *OFFSET_SECS.get_or_init(|| {
        let Ok(out) = Command::new("date").arg("+%z").output() else {
            return 0;
        };
        let raw = String::from_utf8_lossy(&out.stdout);
        parse_utc_offset_z(&raw)
    })
}

/// Rollback-guarded three-way directory exchange on the same filesystem volume.
pub fn swap_directories_with_rollback(a: &Path, b: &Path) -> io::Result<()> {
    if a == b {
        return Ok(());
    }
    if !a.exists() || !b.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "both directories must exist before atomic swap",
        ));
    }
    let parent = a.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot swap root directory without parent",
        )
    })?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pivot = parent.join(format!(
        ".clipboardx-swap-pivot-{}-{nanos}",
        std::process::id()
    ));

    std::fs::rename(a, &pivot)?;
    if let Err(err) = std::fs::rename(b, a) {
        let _ = std::fs::rename(&pivot, a);
        return Err(err);
    }
    if let Err(err) = std::fs::rename(&pivot, b) {
        let _ = std::fs::rename(a, b);
        let _ = std::fs::rename(&pivot, a);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_utc_parsing_and_directory_swap_work_cleanly() {
        assert!(validate_external_http_url("https://github.com/GXSZone/ClipboardX").is_ok());
        assert!(validate_external_http_url("javascript:alert(1)").is_err());
        assert!(validate_external_http_url("file:///etc/passwd").is_err());
        assert!(validate_reveal_path("   ").is_err());
        assert_eq!(parse_utc_offset_z("+0800\n"), 28_800);
        assert_eq!(parse_utc_offset_z("-0530"), -19_800);

        let unavailable = UnavailableNativeOcrProvider;
        assert!(!unavailable.is_available());
        assert!(unavailable.recognize_png(b"png", None).is_err());

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "cbx-plat-system-swap-{}-{nanos}",
            std::process::id()
        ));
        let a = root.join("a");
        let b = root.join("b");
        assert!(std::fs::create_dir_all(&a).is_ok());
        assert!(std::fs::create_dir_all(&b).is_ok());
        assert!(std::fs::write(a.join("f"), b"A").is_ok());
        assert!(std::fs::write(b.join("f"), b"B").is_ok());
        assert!(swap_directories_with_rollback(&a, &b).is_ok());
        assert_eq!(std::fs::read(a.join("f")).ok().as_deref(), Some(&b"B"[..]));
        assert_eq!(std::fs::read(b.join("f")).ok().as_deref(), Some(&b"A"[..]));
        let _ = std::fs::remove_dir_all(&root);
    }
}
