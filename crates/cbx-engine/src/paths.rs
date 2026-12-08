//! Runtime filesystem directory resolution across Windows, macOS, and Linux
//! driven by [`OsKind`] without compile-time OS conditionals.

use std::env;
use std::ffi::OsString;
use std::path::PathBuf;

use cbx_model::{ClipboardXError, OsKind};

/// Canonical filesystem layout for ClipboardX runtime data and configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub data_dir: PathBuf,
    pub config_path: PathBuf,
    pub history_db_path: PathBuf,
    pub vault_db_path: PathBuf,
    pub blobs_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub updates_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub paste_staging_dir: PathBuf,
    pub editor_scratch_dir: PathBuf,
}

impl AppPaths {
    /// Resolves OS-standard user directories for the active runtime environment.
    pub fn resolve_default() -> Result<Self, ClipboardXError> {
        Self::resolve_for_os(OsKind::from_std_env(), |key| env::var_os(key))
    }

    /// Resolves OS-standard user directories for a specified [`OsKind`] using an injected
    /// environment variable lookup function.
    pub fn resolve_for_os(
        os: OsKind,
        get_env: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, ClipboardXError> {
        let base = resolve_os_data_root(os, get_env)?;
        Ok(Self::from_root(base))
    }

    /// Derives all canonical file and directory paths underneath `root`.
    pub fn from_root(root: PathBuf) -> Self {
        Self {
            config_path: root.join("config.toml"),
            history_db_path: root.join("history.db"),
            vault_db_path: root.join("vault.db"),
            blobs_dir: root.join("blobs"),
            plugins_dir: root.join("plugins"),
            updates_dir: root.join("updates"),
            logs_dir: root.join("logs"),
            paste_staging_dir: root.join("paste_staging"),
            editor_scratch_dir: root.join("editor_scratch"),
            data_dir: root,
        }
    }
}

fn non_empty_env(get_env: &impl Fn(&str) -> Option<OsString>, key: &str) -> Option<OsString> {
    get_env(key).filter(|val| !val.is_empty())
}

fn resolve_os_data_root(
    os: OsKind,
    get_env: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, ClipboardXError> {
    match os {
        OsKind::Windows => {
            if let Some(local) = non_empty_env(&get_env, "LOCALAPPDATA") {
                return Ok(PathBuf::from(local).join("ClipboardX"));
            }
            if let Some(profile) = non_empty_env(&get_env, "USERPROFILE") {
                return Ok(PathBuf::from(profile)
                    .join("AppData")
                    .join("Local")
                    .join("ClipboardX"));
            }
            Err(ClipboardXError::Config(
                "neither LOCALAPPDATA nor USERPROFILE is set".to_owned(),
            ))
        }
        OsKind::MacOs => {
            if let Some(home) = non_empty_env(&get_env, "HOME") {
                return Ok(PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("ClipboardX"));
            }
            Err(ClipboardXError::Config("HOME is not set".to_owned()))
        }
        OsKind::Linux => {
            if let Some(xdg) = non_empty_env(&get_env, "XDG_DATA_HOME") {
                return Ok(PathBuf::from(xdg).join("clipboardx"));
            }
            if let Some(home) = non_empty_env(&get_env, "HOME") {
                return Ok(PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("clipboardx"));
            }
            Err(ClipboardXError::Config("HOME is not set".to_owned()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn resolves_subpaths_under_root() {
        let root = PathBuf::from("test_root");
        let paths = AppPaths::from_root(root.clone());
        assert_eq!(paths.data_dir, root);
        assert_eq!(paths.config_path, root.join("config.toml"));
        assert_eq!(paths.history_db_path, root.join("history.db"));
        assert_eq!(paths.vault_db_path, root.join("vault.db"));
        assert_eq!(paths.blobs_dir, root.join("blobs"));
        assert_eq!(paths.plugins_dir, root.join("plugins"));
        assert_eq!(paths.updates_dir, root.join("updates"));
        assert_eq!(paths.logs_dir, root.join("logs"));
        assert_eq!(paths.paste_staging_dir, root.join("paste_staging"));
        assert_eq!(paths.editor_scratch_dir, root.join("editor_scratch"));
    }

    #[test]
    fn resolves_windows_localappdata_and_userprofile_fallback() -> TestResult {
        let primary = AppPaths::resolve_for_os(OsKind::Windows, |key| match key {
            "LOCALAPPDATA" => Some(OsString::from(r"C:\Users\Alice\AppData\Local")),
            "USERPROFILE" => Some(OsString::from(r"C:\Users\Alice")),
            _ => None,
        })?;
        assert_eq!(
            primary.data_dir,
            PathBuf::from(r"C:\Users\Alice\AppData\Local").join("ClipboardX")
        );

        let fallback = AppPaths::resolve_for_os(OsKind::Windows, |key| match key {
            "LOCALAPPDATA" => Some(OsString::new()),
            "USERPROFILE" => Some(OsString::from(r"C:\Users\Bob")),
            _ => None,
        })?;
        assert_eq!(
            fallback.data_dir,
            PathBuf::from(r"C:\Users\Bob")
                .join("AppData")
                .join("Local")
                .join("ClipboardX")
        );

        let missing = AppPaths::resolve_for_os(OsKind::Windows, |_| None);
        assert!(matches!(missing, Err(ClipboardXError::Config(_))));
        Ok(())
    }

    #[test]
    fn resolves_macos_application_support_directory() -> TestResult {
        let mac = AppPaths::resolve_for_os(OsKind::MacOs, |key| match key {
            "HOME" => Some(OsString::from("/Users/alice")),
            _ => None,
        })?;
        assert_eq!(
            mac.data_dir,
            PathBuf::from("/Users/alice")
                .join("Library")
                .join("Application Support")
                .join("ClipboardX")
        );

        let missing = AppPaths::resolve_for_os(OsKind::MacOs, |_| None);
        assert!(matches!(missing, Err(ClipboardXError::Config(_))));
        Ok(())
    }

    #[test]
    fn resolves_linux_xdg_data_home_and_home_fallback() -> TestResult {
        let xdg = AppPaths::resolve_for_os(OsKind::Linux, |key| match key {
            "XDG_DATA_HOME" => Some(OsString::from("/home/alice/.xdg-data")),
            "HOME" => Some(OsString::from("/home/alice")),
            _ => None,
        })?;
        assert_eq!(
            xdg.data_dir,
            PathBuf::from("/home/alice/.xdg-data").join("clipboardx")
        );

        let fallback = AppPaths::resolve_for_os(OsKind::Linux, |key| match key {
            "XDG_DATA_HOME" => Some(OsString::new()),
            "HOME" => Some(OsString::from("/home/alice")),
            _ => None,
        })?;
        assert_eq!(
            fallback.data_dir,
            PathBuf::from("/home/alice")
                .join(".local")
                .join("share")
                .join("clipboardx")
        );

        let missing = AppPaths::resolve_for_os(OsKind::Linux, |_| None);
        assert!(matches!(missing, Err(ClipboardXError::Config(_))));
        Ok(())
    }
}
