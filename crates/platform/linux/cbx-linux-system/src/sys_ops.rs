//! Linux desktop dialogs (`zenity` / `kdialog`), `xdg-open` shell helpers,
//! Unix timezone offset queries, and glibc `malloc_trim` memory reclamation.

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::OnceLock;

use cbx_model::PlatformError;

/// Returns `true` when `text` (trimmed) is a single-line `http://` or `https://` URL.
pub fn is_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        !rest.is_empty() && !rest.starts_with('/')
    } else {
        false
    }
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

#[cfg(target_os = "linux")]
pub fn local_utc_offset_seconds() -> i32 {
    static OFFSET_SECS: OnceLock<i32> = OnceLock::new();
    *OFFSET_SECS.get_or_init(|| {
        let Ok(out) = Command::new("date").arg("+%z").output() else {
            return 0;
        };
        parse_utc_offset_z(&String::from_utf8_lossy(&out.stdout))
    })
}

#[cfg(not(target_os = "linux"))]
pub fn local_utc_offset_seconds() -> i32 {
    let _ = OnceLock::<i32>::new();
    0
}

#[cfg(target_os = "linux")]
pub fn trim_process_working_set() {
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr::null_mut;

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    static MALLOC_TRIM: OnceLock<Option<unsafe extern "C" fn(usize) -> c_int>> = OnceLock::new();
    let func = *MALLOC_TRIM.get_or_init(|| {
        // SAFETY: Looks up optional glibc `malloc_trim` from `RTLD_DEFAULT`.
        unsafe {
            let sym = dlsym(null_mut(), c"malloc_trim".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<
                    *mut c_void,
                    unsafe extern "C" fn(usize) -> c_int,
                >(sym))
            }
        }
    });
    if let Some(trim) = func {
        // SAFETY: `malloc_trim(0)` safely hints glibc to release idle top-of-heap pages.
        unsafe {
            let _ = trim(0);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn trim_process_working_set() {}

fn open_directory_with_xdg(dir: &Path) -> Result<(), PlatformError> {
    let target = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    Command::new("xdg-open")
        .arg(target)
        .spawn()
        .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
    Ok(())
}

/// Opens an `http://` or `https://` URL via `xdg-open`.
pub fn open_external_url(url: &str) -> Result<(), PlatformError> {
    let trimmed = url.trim();
    if !is_http_url(trimmed) {
        return Err(PlatformError::Unsupported(
            "only http and https URLs can be opened externally".to_owned(),
        ));
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open browser failed: {err}")))?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err(PlatformError::Unsupported("not Linux".to_owned()))
    }
}

/// Reveals a local file or directory via `xdg-open`.
pub fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Unsupported("empty file path".to_owned()));
    }
    #[cfg(target_os = "linux")]
    {
        let target = Path::new(trimmed);
        if !target.exists() {
            if let Some(parent) = target.parent().filter(|p| p.exists()) {
                return open_directory_with_xdg(parent);
            }
            return Err(PlatformError::Unsupported(
                "target file or directory does not exist".to_owned(),
            ));
        }
        if target.is_dir() {
            return open_directory_with_xdg(target);
        }
        open_directory_with_xdg(target.parent().unwrap_or(target))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = open_directory_with_xdg;
        Err(PlatformError::Unsupported("not Linux".to_owned()))
    }
}

#[cfg(target_os = "linux")]
pub fn show_native_confirm_dialog(
    title: &str,
    message: &str,
    confirm_label: &str,
) -> io::Result<bool> {
    let mut zenity = Command::new("zenity");
    zenity
        .arg("--question")
        .arg(format!("--title={title}"))
        .arg(format!("--text={message}"))
        .arg(format!("--ok-label={confirm_label}"));
    match zenity.status() {
        Ok(status) => return Ok(status.success()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::debug!(error = %err, "zenity confirm dialog failed; trying kdialog");
        }
    }

    let mut kdialog = Command::new("kdialog");
    kdialog
        .arg("--title")
        .arg(title)
        .arg("--yes-label")
        .arg(confirm_label)
        .arg("--yesno")
        .arg(message);
    match kdialog.status() {
        Ok(status) => return Ok(status.success()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => {
            tracing::debug!(error = %err, "kdialog confirm dialog failed; degrading gracefully");
        }
    }

    tracing::warn!(
        title,
        "neither zenity nor kdialog is available for native Linux confirmation dialog; degrading to false"
    );
    Ok(false)
}

#[cfg(not(target_os = "linux"))]
pub fn show_native_confirm_dialog(
    _title: &str,
    _message: &str,
    _confirm_label: &str,
) -> io::Result<bool> {
    Ok(false)
}

#[cfg(target_os = "linux")]
pub fn show_fatal_startup_dialog(title: &str, body: &str, log_dir: &Path) {
    let full = format!("{body}\n\nLogs: {}", log_dir.display());
    if let Ok(status) = Command::new("zenity")
        .arg("--error")
        .arg(format!("--title={title}"))
        .arg(format!("--text={full}"))
        .status()
        && status.success()
    {
        return;
    }
    if let Ok(status) = Command::new("kdialog")
        .arg("--title")
        .arg(title)
        .arg("--error")
        .arg(&full)
        .status()
        && status.success()
    {
        return;
    }
    tracing::error!(title, log_dir = %log_dir.display(), "fatal startup error (no zenity/kdialog)");
}

#[cfg(not(target_os = "linux"))]
pub fn show_fatal_startup_dialog(_title: &str, _body: &str, _log_dir: &Path) {}
