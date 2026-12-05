//! macOS LaunchAgent autostart registration with Gatekeeper App Translocation protection.

use std::path::{Path, PathBuf};

use cbx_model::PlatformError;

/// Returns `true` when `path` resides inside a randomized macOS Gatekeeper App Translocation
/// mount (`/AppTranslocation/`).
pub fn is_app_translocated_path(path: &Path) -> bool {
    path.components().any(|comp| {
        comp.as_os_str()
            .to_str()
            .is_some_and(|seg| seg.eq_ignore_ascii_case("AppTranslocation"))
    }) || path.to_string_lossy().contains("/AppTranslocation/")
}

/// Validates that `executable_path` is a persistent installation path suitable for a macOS
/// LaunchAgent plist entry.
pub fn validate_macos_autostart_path(executable_path: &Path) -> Result<PathBuf, PlatformError> {
    if is_app_translocated_path(executable_path) {
        return Err(PlatformError::Unsupported(
            "ClipboardX is running under macOS App Translocation; move ClipboardX.app into /Applications before enabling launch at startup".to_owned(),
        ));
    }
    Ok(executable_path.to_path_buf())
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::Path;

    use auto_launch::AutoLaunchBuilder;
    use cbx_model::PlatformError;

    use super::validate_macos_autostart_path;

    pub fn set_launch_at_startup(
        enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError> {
        let resolved = match validate_macos_autostart_path(executable_path) {
            Ok(path) => path,
            // Never block disabling LaunchAgent when launched from a translocated bundle.
            Err(_) if !enabled => executable_path.to_path_buf(),
            Err(err) => return Err(err),
        };
        let raw_path = resolved.to_string_lossy();
        let launcher = AutoLaunchBuilder::new()
            .set_app_name("ClipboardX")
            .set_app_path(&raw_path)
            .set_args(&["--minimized"])
            .build()
            .map_err(|err| {
                PlatformError::Unsupported(format!("build LaunchAgent failed: {err}"))
            })?;

        if enabled {
            launcher.enable().map_err(|err| {
                PlatformError::Unsupported(format!("enable LaunchAgent failed: {err}"))
            })?;
        } else if launcher.is_enabled().unwrap_or(false) {
            launcher.disable().map_err(|err| {
                PlatformError::Unsupported(format!("disable LaunchAgent failed: {err}"))
            })?;
        }
        Ok(())
    }

    pub fn is_launch_at_startup_enabled() -> Result<bool, PlatformError> {
        let exe = std::env::current_exe().map_err(|err| {
            PlatformError::Unsupported(format!("resolve executable path failed: {err}"))
        })?;
        let raw_path = exe.to_string_lossy();
        let launcher = AutoLaunchBuilder::new()
            .set_app_name("ClipboardX")
            .set_app_path(&raw_path)
            .set_args(&["--minimized"])
            .build()
            .map_err(|err| {
                PlatformError::Unsupported(format!("build LaunchAgent failed: {err}"))
            })?;
        launcher
            .is_enabled()
            .map_err(|err| PlatformError::Unsupported(format!("query LaunchAgent failed: {err}")))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::path::Path;

    use cbx_model::PlatformError;

    use super::validate_macos_autostart_path;

    pub fn set_launch_at_startup(
        enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError> {
        if enabled {
            let _ = validate_macos_autostart_path(executable_path)?;
        }
        Ok(())
    }

    pub fn is_launch_at_startup_enabled() -> Result<bool, PlatformError> {
        Ok(false)
    }
}

pub(crate) use imp::{is_launch_at_startup_enabled, set_launch_at_startup};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_app_translocation_and_accepts_applications_bundle() {
        let translocated = Path::new(
            "/private/var/folders/aa/bb/T/AppTranslocation/1111/d/ClipboardX.app/Contents/MacOS/ClipboardX",
        );
        assert!(is_app_translocated_path(translocated));
        assert!(matches!(
            validate_macos_autostart_path(translocated),
            Err(PlatformError::Unsupported(_))
        ));

        let installed = Path::new("/Applications/ClipboardX.app/Contents/MacOS/ClipboardX");
        assert!(!is_app_translocated_path(installed));
        assert_eq!(
            validate_macos_autostart_path(installed).ok(),
            Some(installed.to_path_buf())
        );
    }
}
