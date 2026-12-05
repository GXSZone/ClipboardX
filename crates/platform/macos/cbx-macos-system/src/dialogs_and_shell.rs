//! macOS native `CFUserNotificationDisplayAlert` dialogs, Finder/browser `open` helpers,
//! and cached local UTC offset lookup.

/// Parses a Unix `date +%z` offset string (e.g. `"+0800"`, `"-0530"`) into signed seconds.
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

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CString, c_char, c_void};
    use std::io;
    use std::path::Path;
    use std::process::Command;
    use std::ptr::null;
    use std::sync::OnceLock;

    use cbx_model::PlatformError;

    use super::parse_utc_offset_z;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[cfg_attr(
        target_vendor = "apple",
        link(name = "CoreFoundation", kind = "framework")
    )]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFUserNotificationDisplayAlert(
            timeout: f64,
            flags: usize,
            icon_url: *const c_void,
            sound_url: *const c_void,
            localization_url: *const c_void,
            title: *const c_void,
            message: *const c_void,
            default_button: *const c_void,
            alternate_button: *const c_void,
            other_button: *const c_void,
            response: *mut usize,
        ) -> i32;
    }

    struct CfGuard(*const c_void);

    impl CfGuard {
        unsafe fn from_owned(ptr: *const c_void) -> Option<Self> {
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }

        fn as_ptr(&self) -> *const c_void {
            self.0
        }
    }

    impl Drop for CfGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Releases the uniquely owned CoreFoundation string.
                unsafe {
                    CFRelease(self.0);
                }
                self.0 = null();
            }
        }
    }

    fn cf_str(text: &str) -> Option<CfGuard> {
        let cstr = CString::new(text.replace('\0', "")).ok()?;
        // SAFETY: Creates an owned `CFStringRef` released automatically by `CfGuard`.
        unsafe {
            CfGuard::from_owned(CFStringCreateWithCString(
                null(),
                cstr.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ))
        }
    }

    fn open_directory_in_finder(dir: &Path) -> Result<(), PlatformError> {
        Command::new("/usr/bin/open")
            .arg(dir)
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
        Ok(())
    }

    pub fn show_native_confirm_dialog(
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        const CAUTION_ALERT_LEVEL: usize = 2;
        const RESPONSE_MASK: usize = 3;
        const ALTERNATE_RESPONSE: usize = 1;

        let (Some(title), Some(message), Some(confirm)) =
            (cf_str(title), cf_str(message), cf_str(confirm_label))
        else {
            return Err(io::Error::other("could not create native macOS alert text"));
        };

        let mut response: usize = 0;
        // SAFETY: All three `CFStringRef`s and `response` stay valid across the synchronous alert.
        let status = unsafe {
            CFUserNotificationDisplayAlert(
                0.0,
                CAUTION_ALERT_LEVEL,
                null(),
                null(),
                null(),
                title.as_ptr(),
                message.as_ptr(),
                null(),
                confirm.as_ptr(),
                null(),
                &mut response,
            )
        };
        if status == 0 {
            Ok((response & RESPONSE_MASK) == ALTERNATE_RESPONSE)
        } else {
            Err(io::Error::other(format!(
                "native macOS confirm dialog failed (OSStatus {status})"
            )))
        }
    }

    pub fn show_fatal_startup_dialog(title: &str, body: &str, log_dir: &Path) {
        const STOP_ALERT_LEVEL: usize = 0;
        let full = format!("{body}\n\nLogs: {}", log_dir.display());
        let (Some(title), Some(message)) = (cf_str(title), cf_str(&full)) else {
            return;
        };
        let mut response: usize = 0;
        // SAFETY: Both `CFStringRef`s and `response` stay valid across the synchronous alert.
        let _ = unsafe {
            CFUserNotificationDisplayAlert(
                0.0,
                STOP_ALERT_LEVEL,
                null(),
                null(),
                null(),
                title.as_ptr(),
                message.as_ptr(),
                null(),
                null(),
                null(),
                &mut response,
            )
        };
    }

    pub fn open_external_url(url: &str) -> Result<(), PlatformError> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return Err(PlatformError::Unsupported(
                "only http and https URLs can be opened externally".to_owned(),
            ));
        }
        Command::new("/usr/bin/open")
            .arg(trimmed)
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open browser failed: {err}")))?;
        Ok(())
    }

    pub fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::Unsupported("empty file path".to_owned()));
        }
        let target = Path::new(trimmed);
        if !target.exists() {
            if let Some(parent) = target.parent().filter(|p| p.exists()) {
                return open_directory_in_finder(parent);
            }
            return Err(PlatformError::Unsupported(
                "target file or directory does not exist".to_owned(),
            ));
        }
        if target.is_dir() {
            return open_directory_in_finder(target);
        }
        Command::new("/usr/bin/open")
            .args(["-R", trimmed])
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("reveal file failed: {err}")))?;
        Ok(())
    }

    pub fn local_utc_offset_seconds() -> i32 {
        static OFFSET_SECS: OnceLock<i32> = OnceLock::new();
        *OFFSET_SECS.get_or_init(|| {
            let Ok(out) = Command::new("/bin/date").arg("+%z").output() else {
                return 0;
            };
            let raw = String::from_utf8_lossy(&out.stdout);
            parse_utc_offset_z(&raw)
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::io;
    use std::path::Path;

    use cbx_model::PlatformError;

    pub fn show_native_confirm_dialog(
        _title: &str,
        _message: &str,
        _confirm_label: &str,
    ) -> io::Result<bool> {
        Ok(false)
    }

    pub fn show_fatal_startup_dialog(_title: &str, _body: &str, _log_dir: &Path) {}

    pub fn open_external_url(_url: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not macOS".to_owned()))
    }

    pub fn reveal_file_in_os(_raw_path: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not macOS".to_owned()))
    }

    pub fn local_utc_offset_seconds() -> i32 {
        0
    }
}

pub(crate) use imp::{
    local_utc_offset_seconds, open_external_url, reveal_file_in_os, show_fatal_startup_dialog,
    show_native_confirm_dialog,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unix_timezone_offset_strings() {
        assert_eq!(parse_utc_offset_z("+0800\n"), 8 * 3600);
        assert_eq!(parse_utc_offset_z("-0530"), -(5 * 3600 + 30 * 60));
        assert_eq!(parse_utc_offset_z("+0000"), 0);
        assert_eq!(parse_utc_offset_z("invalid"), 0);
    }
}
