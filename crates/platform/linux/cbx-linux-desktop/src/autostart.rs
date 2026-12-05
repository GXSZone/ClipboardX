//! Linux XDG `.config/autostart/clipboardx.desktop` autostart management with `$APPIMAGE` support.

use std::fs;
use std::path::{Path, PathBuf};

use cbx_model::PlatformError;

const DESKTOP_FILE_NAME: &str = "clipboardx.desktop";
const LEGACY_DESKTOP_FILE_NAME: &str = "ClipboardX.desktop";

/// Resolves the persistent executable path for Linux autostart, preferring `$APPIMAGE` when
/// running inside an AppImage so ephemeral `/tmp/.mount_*` paths are never persisted.
pub fn resolve_autostart_executable_with(
    fallback: &Path,
    appimage_env: Option<&str>,
    path_is_file: impl Fn(&Path) -> bool,
) -> PathBuf {
    if let Some(raw) = appimage_env.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = PathBuf::from(raw);
        if path_is_file(&candidate) {
            return candidate;
        }
    }
    fallback.to_path_buf()
}

/// Resolves `$APPIMAGE` from the current process environment when present on disk.
pub fn resolve_autostart_executable(fallback: &Path) -> PathBuf {
    let env_val = std::env::var("APPIMAGE").ok();
    resolve_autostart_executable_with(fallback, env_val.as_deref(), |p| p.exists())
}

/// Formats an executable path for a freedesktop `.desktop` `Exec=` field, escaping reserved
/// characters and quoting paths that contain spaces.
pub fn format_desktop_exec_path(resolved_path: &Path) -> String {
    let raw = resolved_path.to_string_lossy();
    let needs_quoting = raw
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\\' | '$' | '`' | '%'));
    if !needs_quoting {
        return raw.into_owned();
    }
    let mut escaped = String::with_capacity(raw.len() + 6);
    escaped.push('"');
    for ch in raw.chars() {
        if matches!(ch, '"' | '\\' | '$' | '`') {
            escaped.push('\\');
        } else if ch == '%' {
            escaped.push('%');
        }
        escaped.push(ch);
    }
    escaped.push('"');
    escaped
}

/// Renders a standard XDG autostart `.desktop` entry launching ClipboardX minimized.
pub fn render_autostart_desktop_entry(executable_path: &Path) -> String {
    let exec_cmd = format_desktop_exec_path(executable_path);
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name=ClipboardX\n\
         Comment=Offline encrypted clipboard manager\n\
         Exec={exec_cmd} --minimized\n\
         Terminal=false\n\
         Categories=Utility;\n\
         X-GNOME-Autostart-enabled=true\n"
    )
}

/// Computes the autostart directory (`$XDG_CONFIG_HOME/autostart` or `$HOME/.config/autostart`).
pub fn resolve_autostart_dir(
    xdg_config_home: Option<&str>,
    home_dir: Option<&str>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_config_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("autostart"));
    }
    let home = home_dir.map(str::trim).filter(|s| !s.is_empty())?;
    Some(PathBuf::from(home).join(".config").join("autostart"))
}

fn current_autostart_dir() -> Result<PathBuf, PlatformError> {
    let xdg = std::env::var("XDG_CONFIG_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_autostart_dir(xdg.as_deref(), home.as_deref()).ok_or_else(|| {
        PlatformError::Unsupported(
            "cannot resolve XDG autostart directory: HOME and XDG_CONFIG_HOME are unset".to_owned(),
        )
    })
}

/// Enables or disables launch-at-startup inside `autostart_dir`.
pub fn set_autostart_in_dir(
    autostart_dir: &Path,
    enabled: bool,
    executable_path: &Path,
) -> Result<(), PlatformError> {
    let primary = autostart_dir.join(DESKTOP_FILE_NAME);
    let legacy = autostart_dir.join(LEGACY_DESKTOP_FILE_NAME);
    if enabled {
        fs::create_dir_all(autostart_dir).map_err(|err| {
            PlatformError::Unsupported(format!("create autostart directory failed: {err}"))
        })?;
        // Remove any legacy mixed-case entry before writing the canonical lowercase file.
        if legacy.exists() {
            let _ = fs::remove_file(&legacy);
        }
        let resolved = resolve_autostart_executable(executable_path);
        let content = render_autostart_desktop_entry(&resolved);
        fs::write(&primary, content).map_err(|err| {
            PlatformError::Unsupported(format!("write autostart desktop entry failed: {err}"))
        })?;
    } else {
        for candidate in [&primary, &legacy] {
            if candidate.exists() {
                fs::remove_file(candidate).map_err(|err| {
                    PlatformError::Unsupported(format!(
                        "remove autostart desktop entry failed: {err}"
                    ))
                })?;
            }
        }
    }
    Ok(())
}

/// Checks whether an active autostart `.desktop` entry exists inside `autostart_dir`.
pub fn is_autostart_enabled_in_dir(autostart_dir: &Path) -> bool {
    for name in [DESKTOP_FILE_NAME, LEGACY_DESKTOP_FILE_NAME] {
        let path = autostart_dir.join(name);
        if let Ok(content) = fs::read_to_string(&path) {
            let disabled = content.lines().any(|line| {
                let trimmed = line.trim();
                trimmed.eq_ignore_ascii_case("Hidden=true")
                    || trimmed.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
            });
            if !disabled {
                return true;
            }
        }
    }
    false
}

#[cfg(target_os = "linux")]
pub fn set_launch_at_startup(enabled: bool, executable_path: &Path) -> Result<(), PlatformError> {
    let dir = current_autostart_dir()?;
    set_autostart_in_dir(&dir, enabled, executable_path)
}

#[cfg(not(target_os = "linux"))]
pub fn set_launch_at_startup(enabled: bool, executable_path: &Path) -> Result<(), PlatformError> {
    let _ = (enabled, resolve_autostart_executable(executable_path));
    let _ = current_autostart_dir;
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn is_launch_at_startup_enabled() -> Result<bool, PlatformError> {
    let dir = current_autostart_dir()?;
    Ok(is_autostart_enabled_in_dir(&dir))
}

#[cfg(not(target_os = "linux"))]
pub fn is_launch_at_startup_enabled() -> Result<bool, PlatformError> {
    Ok(false)
}
