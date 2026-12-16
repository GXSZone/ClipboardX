//! Atomic TOML configuration persistence with transient permission-conflict retries
//! and automatic corrupt-file backup before default recovery.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_model::{AppConfig, ClipboardXError, OsKind};

static CONFIG_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Fills omitted top-level hotkey fields in a partial `config.toml` using `os`-native defaults
/// rather than serde's platform-agnostic struct default so partial macOS configs keep `Cmd+...`.
pub fn apply_file_defaults(cfg: &mut AppConfig, raw_toml: &str, os: OsKind) {
    let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(raw_toml) else {
        return;
    };
    if table
        .get("mask_sensitive_preview")
        .and_then(toml::Value::as_bool)
        == Some(false)
    {
        cfg.astrlink_enabled = false;
    }
    let os_defaults = AppConfig::default_for_os(os);
    if !table.contains_key("toggle_hotkey") {
        cfg.toggle_hotkey = os_defaults.toggle_hotkey;
    }
    if !table.contains_key("compact_hotkey") {
        cfg.compact_hotkey = os_defaults.compact_hotkey;
    }
    if !table.contains_key("pause_hotkey") {
        cfg.pause_hotkey = os_defaults.pause_hotkey;
    }
    if !table.contains_key("queue_paste_hotkey") {
        cfg.queue_paste_hotkey = os_defaults.queue_paste_hotkey;
    }
}

/// Loads and persists [`AppConfig`] atomically as TOML.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load_or_default(&self) -> Result<AppConfig, ClipboardXError> {
        self.load_or_default_for_os(OsKind::from_std_env())
    }

    pub fn load_or_default_for_os(&self, os: OsKind) -> Result<AppConfig, ClipboardXError> {
        if !self.path.exists() {
            let defaults = AppConfig::default_for_os(os);
            self.save(&defaults)?;
            return Ok(defaults);
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|err| ClipboardXError::Config(format!("read config failed: {err}")))?;
        match toml::from_str::<AppConfig>(&raw) {
            Ok(mut cfg) => {
                apply_file_defaults(&mut cfg, &raw, os);
                Ok(cfg)
            }
            Err(err) => {
                let backup_path = corrupt_backup_path(&self.path);
                fs::rename(&self.path, &backup_path).map_err(|backup_err| {
                    ClipboardXError::Config(format!(
                        "config.toml parse failed ({err}); failed to back up corrupt file to {}: {backup_err}",
                        backup_path.display()
                    ))
                })?;
                tracing::warn!(
                    error = %err,
                    backup_path = %backup_path.display(),
                    "config.toml parse failed; backed up corrupt config and resetting to defaults"
                );
                let defaults = AppConfig::default_for_os(os);
                self.save(&defaults)?;
                Ok(defaults)
            }
        }
    }

    pub fn save(&self, config: &AppConfig) -> Result<(), ClipboardXError> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                ClipboardXError::Config(format!("create config dir failed: {err}"))
            })?;
        }
        let encoded = toml::to_string_pretty(config)
            .map_err(|err| ClipboardXError::Config(format!("serialize config failed: {err}")))?;
        let tmp = unique_temp_path(&self.path);
        let write_res = (|| -> std::io::Result<()> {
            let mut file = File::create(&tmp)?;
            file.write_all(encoded.as_bytes())?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(ClipboardXError::Config(format!(
                "write temp config failed: {err}"
            )));
        }

        if let Err(err) = rename_replacing_with_retry(&tmp, &self.path) {
            let _ = fs::remove_file(&tmp);
            return Err(ClipboardXError::Config(format!(
                "replace config.toml failed: {err}"
            )));
        }
        Ok(())
    }
}

fn unique_temp_path(target: &Path) -> PathBuf {
    let seq = CONFIG_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let base = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    target.with_file_name(format!(".{base}.{}.{seq}.tmp", std::process::id()))
}

fn corrupt_backup_path(target: &Path) -> PathBuf {
    let unix_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let base = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.toml");
    let primary = target.with_file_name(format!("{base}.corrupt.{unix_ts}.bak"));
    if !primary.exists() {
        return primary;
    }
    for suffix in 1u64.. {
        let candidate = target.with_file_name(format!("{base}.corrupt.{unix_ts}.{suffix}.bak"));
        if !candidate.exists() {
            return candidate;
        }
    }
    primary
}

fn rename_replacing_with_retry(src: &Path, dst: &Path) -> std::io::Result<()> {
    const RETRY_DELAYS_MS: &[u64] = &[5, 15, 30, 50];
    let mut attempt = 0usize;
    loop {
        match fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt < RETRY_DELAYS_MS.len() =>
            {
                std::thread::sleep(Duration::from_millis(RETRY_DELAYS_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn legacy_preview_opt_out_is_respected_without_reviving_two_switches() -> TestResult {
        for (raw, expected) in [
            ("mask_sensitive_preview = true", false),
            (
                "astrlink_enabled = true\nmask_sensitive_preview = false",
                false,
            ),
            (
                "astrlink_enabled = true\nmask_sensitive_preview = true",
                true,
            ),
            ("astrlink_enabled = true", true),
        ] {
            let mut cfg: AppConfig = toml::from_str(raw)?;
            apply_file_defaults(&mut cfg, raw, OsKind::MacOs);
            assert_eq!(cfg.astrlink_enabled, expected);
            assert!(!toml::to_string(&cfg)?.contains("mask_sensitive_preview"));
        }
        Ok(())
    }

    #[test]
    fn config_roundtrip() -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_roundtrip_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ConfigStore::new(dir.join("config.toml"));
        let mut cfg = store.load_or_default()?;
        cfg.retention.max_items = 5000;
        store.save(&cfg)?;

        let reloaded = store.load_or_default()?;
        assert_eq!(reloaded.retention.max_items, 5000);
        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn partial_toml_config_fills_missing_fields_from_defaults() -> TestResult {
        let partial: AppConfig = toml::from_str(
            r#"
            locale = "en-US"
            [retention]
            max_days = 90
            "#,
        )?;
        assert_eq!(partial.locale, cbx_model::Locale::EnUs);
        assert_eq!(partial.retention.max_days, 90);
        assert_eq!(partial.retention.max_items, 2000);
        assert_eq!(partial.vault_timeout_minutes, 10);
        Ok(())
    }

    #[test]
    fn corrupt_config_is_backed_up_before_resetting_to_defaults() -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_corrupt_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let config_path = dir.join("config.toml");
        let original_corrupt =
            "# user custom comments\nlocale = [unclosed_array\nmax_items = 9999\n";
        fs::write(&config_path, original_corrupt)?;

        let store = ConfigStore::new(config_path);
        let loaded = store.load_or_default()?;
        assert_eq!(
            loaded.retention.max_items,
            AppConfig::default().retention.max_items
        );

        let mut backups = Vec::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("config.toml.corrupt.") && name.ends_with(".bak") {
                backups.push(entry.path());
            }
            assert!(
                !name.ends_with(".tmp"),
                "unexpected leftover temp config file: {name}"
            );
        }
        assert_eq!(backups.len(), 1, "expected exactly one corrupt backup file");
        let backed_up_content = fs::read_to_string(&backups[0])?;
        assert_eq!(backed_up_content, original_corrupt);

        // Newly written default config.toml must be valid TOML.
        let reloaded = store.load_or_default()?;
        assert_eq!(
            reloaded.retention.max_items,
            AppConfig::default().retention.max_items
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn concurrent_config_save_uses_unique_temp_files_without_conflict() -> TestResult {
        use std::sync::{Arc, Barrier};

        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_concurrent_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let store = Arc::new(ConfigStore::new(dir.join("config.toml")));
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();

        for tid in 0..8usize {
            let s = Arc::clone(&store);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(
                move || -> Result<(), ClipboardXError> {
                    b.wait();
                    for iter in 0..10usize {
                        let mut cfg = AppConfig::default();
                        cfg.retention.max_items = 1000 + (tid * 100 + iter) as u32;
                        s.save(&cfg)?;
                    }
                    Ok(())
                },
            ));
        }

        for h in handles {
            h.join()
                .map_err(|_| std::io::Error::other("config save thread panicked"))??;
        }

        let reloaded = store.load_or_default()?;
        assert!(reloaded.retention.max_items >= 1000);
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(
                !name.ends_with(".tmp"),
                "unexpected leftover temp config file: {name}"
            );
        }

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn counterexample_partial_macos_config_without_toggle_hotkey_preserves_cmd_shift_v()
    -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_macos_partial_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let config_path = dir.join("config.toml");
        fs::write(
            &config_path,
            "locale = \"zh-CN\"\n[retention]\nmax_days = 60\n",
        )?;

        let macos_defaults = AppConfig::default_for_os(OsKind::MacOs);
        let store = ConfigStore::new(config_path);
        let loaded = store.load_or_default_for_os(OsKind::MacOs)?;
        assert_eq!(loaded.toggle_hotkey, "Cmd+Shift+V");
        assert_eq!(loaded.queue_paste_hotkey, "Cmd+Shift+G");
        assert_eq!(loaded.compact_hotkey, macos_defaults.compact_hotkey);
        assert_eq!(loaded.pause_hotkey, macos_defaults.pause_hotkey);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn property_os_hotkey_defaults_apply_iff_keys_absent_across_os_matrix() -> TestResult {
        for os in [OsKind::Windows, OsKind::MacOs, OsKind::Linux] {
            let os_defaults = AppConfig::default_for_os(os);
            for mask in 0_u8..16 {
                let mut lines = vec!["locale = \"en-US\"".to_owned()];
                if (mask & 1) != 0 {
                    lines.push("toggle_hotkey = \"Ctrl+Alt+1\"".to_owned());
                }
                if (mask & 2) != 0 {
                    lines.push("compact_hotkey = \"Ctrl+Alt+2\"".to_owned());
                }
                if (mask & 4) != 0 {
                    lines.push("pause_hotkey = \"Ctrl+Alt+3\"".to_owned());
                }
                if (mask & 8) != 0 {
                    lines.push("queue_paste_hotkey = \"Ctrl+Alt+4\"".to_owned());
                }
                let raw = lines.join("\n");
                let mut parsed: AppConfig = toml::from_str(&raw)?;
                apply_file_defaults(&mut parsed, &raw, os);

                assert_eq!(
                    parsed.toggle_hotkey,
                    if (mask & 1) != 0 {
                        "Ctrl+Alt+1"
                    } else {
                        os_defaults.toggle_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.compact_hotkey,
                    if (mask & 2) != 0 {
                        "Ctrl+Alt+2"
                    } else {
                        os_defaults.compact_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.pause_hotkey,
                    if (mask & 4) != 0 {
                        "Ctrl+Alt+3"
                    } else {
                        os_defaults.pause_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.queue_paste_hotkey,
                    if (mask & 8) != 0 {
                        "Ctrl+Alt+4"
                    } else {
                        os_defaults.queue_paste_hotkey.as_str()
                    }
                );
            }
        }
        Ok(())
    }
}
