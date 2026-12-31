//! Atomic TOML configuration persistence splitting static preferences/machine-local settings
//! (`config.toml`) from high-frequency transient window geometry (`window-state.toml`), with
//! transient permission-conflict retries and automatic corrupt-file backup before recovery.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::fs_atomic::write_bytes_atomic;
use cbx_domain::{AppConfig, ClipboardXError, OsKind, WindowGeometryState};

/// Filename storing transient per-machine window coordinates, sizes, and compact-mode state.
pub const WINDOW_STATE_FILE_NAME: &str = "window-state.toml";

/// Fills omitted top-level hotkey fields in a partial `config.toml` using `os`-native defaults
/// rather than serde's platform-agnostic struct default so partial macOS configs keep `Cmd+...`.
pub fn apply_os_hotkey_defaults_for_missing_keys(cfg: &mut AppConfig, raw_toml: &str, os: OsKind) {
    let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(raw_toml) else {
        return;
    };
    let os_defaults = AppConfig::default_for_os(os);
    if !table.contains_key("toggle_hotkey") {
        cfg.portable.toggle_hotkey = os_defaults.portable.toggle_hotkey;
    }
    if !table.contains_key("compact_hotkey") {
        cfg.portable.compact_hotkey = os_defaults.portable.compact_hotkey;
    }
    if !table.contains_key("pause_hotkey") {
        cfg.portable.pause_hotkey = os_defaults.portable.pause_hotkey;
    }
    if !table.contains_key("favorites_hotkey") {
        cfg.portable.favorites_hotkey = os_defaults.portable.favorites_hotkey;
    }
    if !table.contains_key("queue_paste_hotkey") {
        cfg.portable.queue_paste_hotkey = os_defaults.portable.queue_paste_hotkey;
    }
}

/// Migrates retired `ui_font_scale` presets from legacy `config.toml` files into
/// `portable.ui_scale_percent` when the user has not explicitly customized `ui_scale_percent`.
pub fn migrate_legacy_ui_font_scale(cfg: &mut AppConfig, raw_toml: &str) {
    let Ok(toml::Value::Table(table)) = toml::from_str::<toml::Value>(raw_toml) else {
        return;
    };
    let Some(legacy_font) = table.get("ui_font_scale").and_then(toml::Value::as_str) else {
        return;
    };
    let explicit_custom_scale = table
        .get("ui_scale_percent")
        .and_then(toml::Value::as_integer)
        .is_some_and(|v| v != i64::from(AppConfig::UI_SCALE_DEFAULT));
    if explicit_custom_scale || cfg.portable.ui_scale_percent != AppConfig::UI_SCALE_DEFAULT {
        return;
    }
    match legacy_font {
        "standard" => cfg.portable.ui_scale_percent = 110,
        "comfortable" => cfg.portable.ui_scale_percent = 125,
        _ => {}
    }
}

/// Loads and persists [`AppConfig`] atomically as TOML (`config.toml` + `window-state.toml`).
#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
    window_state_path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        let window_state_path = path.with_file_name(WINDOW_STATE_FILE_NAME);
        Self {
            path,
            window_state_path,
        }
    }

    pub fn with_window_state_path(path: PathBuf, window_state_path: PathBuf) -> Self {
        Self {
            path,
            window_state_path,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn window_state_path(&self) -> &Path {
        &self.window_state_path
    }

    /// Loads an existing `config.toml` in strict read-only fail-closed mode without writing
    /// defaults or mutating corrupt files on disk. Returns `Ok(None)` when `config.toml` does not
    /// exist yet, and `Err(ClipboardXError::Config)` on any I/O or TOML parse error.
    pub fn load_existing_readonly(&self) -> Result<Option<AppConfig>, ClipboardXError> {
        self.load_existing_readonly_for_os(OsKind::from_std_env())
    }

    /// OS-parameterized variant of [`Self::load_existing_readonly`].
    pub fn load_existing_readonly_for_os(
        &self,
        os: OsKind,
    ) -> Result<Option<AppConfig>, ClipboardXError> {
        if !self.path.exists() {
            return Ok(None);
        }
        let raw = fs::read_to_string(&self.path)
            .map_err(|err| ClipboardXError::config(format!("read config failed: {err}")))?;
        let mut parsed = toml::from_str::<AppConfig>(&raw)
            .map_err(|err| ClipboardXError::config(format!("parse config failed: {err}")))?;
        apply_os_hotkey_defaults_for_missing_keys(&mut parsed, &raw, os);
        migrate_legacy_ui_font_scale(&mut parsed, &raw);
        Ok(Some(parsed))
    }

    pub fn load_or_default(&self) -> Result<AppConfig, ClipboardXError> {
        self.load_or_default_for_os(OsKind::from_std_env())
    }

    pub fn load_or_default_for_os(&self, os: OsKind) -> Result<AppConfig, ClipboardXError> {
        let mut cfg = if !self.path.exists() {
            let defaults = AppConfig::default_for_os(os);
            self.save_config_file(&defaults)?;
            defaults
        } else {
            let raw = fs::read_to_string(&self.path)
                .map_err(|err| ClipboardXError::config(format!("read config failed: {err}")))?;
            match toml::from_str::<AppConfig>(&raw) {
                Ok(mut parsed) => {
                    apply_os_hotkey_defaults_for_missing_keys(&mut parsed, &raw, os);
                    migrate_legacy_ui_font_scale(&mut parsed, &raw);
                    parsed
                }
                Err(err) => {
                    let backup_path = corrupt_backup_path(&self.path);
                    fs::rename(&self.path, &backup_path).map_err(|backup_err| {
                        ClipboardXError::config(format!(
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
                    self.save_config_file(&defaults)?;
                    defaults
                }
            }
        };

        if self.window_state_path.exists() {
            cfg.window = self.load_window_state()?;
        } else if !cfg.window.is_default() {
            // Migrate legacy window geometry out of `config.toml` into `window-state.toml`.
            let _ = self.save_window_state(&cfg.window);
        }

        Ok(cfg)
    }

    /// Loads transient window geometry state from `window-state.toml`, backing up and resetting
    /// corrupt files independently without touching `config.toml`.
    pub fn load_window_state(&self) -> Result<WindowGeometryState, ClipboardXError> {
        if !self.window_state_path.exists() {
            return Ok(WindowGeometryState::default());
        }
        let raw = fs::read_to_string(&self.window_state_path)
            .map_err(|err| ClipboardXError::config(format!("read window-state failed: {err}")))?;
        match toml::from_str::<WindowGeometryState>(&raw) {
            Ok(mut state) => {
                state.normalize_legacy_fields();
                Ok(state)
            }
            Err(err) => {
                let backup_path = corrupt_backup_path(&self.window_state_path);
                fs::rename(&self.window_state_path, &backup_path).map_err(|backup_err| {
                    ClipboardXError::config(format!(
                        "window-state.toml parse failed ({err}); failed to back up corrupt file to {}: {backup_err}",
                        backup_path.display()
                    ))
                })?;
                tracing::warn!(
                    error = %err,
                    backup_path = %backup_path.display(),
                    "window-state.toml parse failed; backed up corrupt state and resetting window geometry"
                );
                let defaults = WindowGeometryState::default();
                self.save_window_state(&defaults)?;
                Ok(defaults)
            }
        }
    }

    /// Atomically persists `config.toml` (static preferences and machine-local settings) and
    /// synchronizes `window-state.toml` when non-default window geometry exists.
    pub fn save(&self, config: &AppConfig) -> Result<(), ClipboardXError> {
        self.save_config_file(config)?;
        if !config.window.is_default() || self.window_state_path.exists() {
            self.save_window_state(&config.window)?;
        }
        Ok(())
    }

    /// Atomically persists only `window-state.toml`, never rewriting `config.toml`.
    pub fn save_window_state(&self, state: &WindowGeometryState) -> Result<(), ClipboardXError> {
        let encoded = toml::to_string_pretty(state).map_err(|err| {
            ClipboardXError::config(format!("serialize window-state failed: {err}"))
        })?;
        write_bytes_atomic(&self.window_state_path, encoded.as_bytes()).map_err(|err| {
            ClipboardXError::config(format!("persist window-state.toml failed: {err}"))
        })
    }

    /// Atomically saves static preferences and machine-local settings without saving window geometry.
    pub fn save_config_file(&self, config: &AppConfig) -> Result<(), ClipboardXError> {
        let encoded = toml::to_string_pretty(config)
            .map_err(|err| ClipboardXError::config(format!("serialize config failed: {err}")))?;
        write_bytes_atomic(&self.path, encoded.as_bytes())
            .map_err(|err| ClipboardXError::config(format!("persist config.toml failed: {err}")))
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn config_roundtrip() -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_roundtrip_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let store = ConfigStore::new(dir.join("config.toml"));
        let mut cfg = store.load_or_default()?;
        cfg.portable.retention.max_items = 5000;
        cfg.window.remembered_window_origin = Some((120, 340));
        store.save(&cfg)?;

        let reloaded = store.load_or_default()?;
        assert_eq!(reloaded.portable.retention.max_items, 5000);
        assert_eq!(reloaded.window.remembered_window_origin, Some((120, 340)));
        assert!(store.window_state_path().exists());

        let config_raw = fs::read_to_string(store.path())?;
        assert!(!config_raw.contains("remembered_window_origin"));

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
        assert_eq!(partial.portable.locale, cbx_domain::Locale::EnUs);
        assert_eq!(partial.portable.retention.max_days, 90);
        assert_eq!(partial.portable.retention.max_items, 2000);
        assert_eq!(partial.local.vault_timeout_minutes, 10);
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
            loaded.portable.retention.max_items,
            AppConfig::default().portable.retention.max_items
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

        let reloaded = store.load_or_default()?;
        assert_eq!(
            reloaded.portable.retention.max_items,
            AppConfig::default().portable.retention.max_items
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
                        cfg.portable.retention.max_items = 1000 + (tid * 100 + iter) as u32;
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
        assert!(reloaded.portable.retention.max_items >= 1000);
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
        assert_eq!(loaded.portable.toggle_hotkey, "Cmd+Shift+V");
        assert_eq!(loaded.portable.queue_paste_hotkey, "Cmd+Shift+G");
        assert_eq!(loaded.portable.favorites_hotkey, "Alt+`");
        assert_eq!(
            loaded.portable.compact_hotkey,
            macos_defaults.portable.compact_hotkey
        );
        assert_eq!(
            loaded.portable.pause_hotkey,
            macos_defaults.portable.pause_hotkey
        );

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn counterexample_legacy_ui_font_scale_migrates_once_without_overriding_custom_ui_scale()
    -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_font_migrate_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let config_path = dir.join("config.toml");
        let store = ConfigStore::new(config_path.clone());

        fs::write(&config_path, "ui_font_scale = \"standard\"\n")?;
        let std_loaded = store.load_or_default()?;
        assert_eq!(std_loaded.portable.ui_scale_percent, 110);

        fs::write(&config_path, "ui_font_scale = \"comfortable\"\n")?;
        let comfort_loaded = store.load_or_default()?;
        assert_eq!(comfort_loaded.portable.ui_scale_percent, 125);

        // Explicit non-default ui_scale_percent must never be overwritten or double-scaled.
        fs::write(
            &config_path,
            "ui_font_scale = \"comfortable\"\nui_scale_percent = 140\n",
        )?;
        let custom_loaded = store.load_or_default()?;
        assert_eq!(custom_loaded.portable.ui_scale_percent, 140);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn counterexample_save_window_state_never_clobbers_concurrent_config_toml_edits() -> TestResult
    {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_win_isolation_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let store = ConfigStore::new(dir.join("config.toml"));

        let mut cfg = store.load_or_default()?;
        cfg.portable.locale = cbx_domain::Locale::EnUs;
        cfg.local.external_editor_command = "nvim --remote".to_owned();
        store.save(&cfg)?;

        // Simulate daemon persisting a dragged capsule origin without touching config.toml.
        let mut window_state = store.load_window_state()?;
        window_state.remembered_capsule_origin = Some((1900, 320));
        window_state.is_compact_mode = true;
        store.save_window_state(&window_state)?;

        let reloaded = store.load_or_default()?;
        assert_eq!(reloaded.portable.locale, cbx_domain::Locale::EnUs);
        assert_eq!(reloaded.local.external_editor_command, "nvim --remote");
        assert_eq!(reloaded.window.remembered_capsule_origin, Some((1900, 320)));
        assert!(reloaded.window.is_compact_mode);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    #[test]
    fn property_legacy_config_window_geometry_migrates_to_separate_window_state_file() -> TestResult
    {
        for (origin, compact) in [((10, 20), false), ((1280, 640), true), ((-400, 150), false)] {
            let dir = std::env::temp_dir().join(format!(
                "cbx_cfg_win_mig_{}_{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            fs::create_dir_all(&dir)?;
            let config_path = dir.join("config.toml");
            fs::write(
                &config_path,
                format!(
                    "locale = \"zh-CN\"\nremembered_window_origin = [{}, {}]\nis_compact_mode = {compact}\n",
                    origin.0, origin.1
                ),
            )?;
            let store = ConfigStore::new(config_path);
            let loaded = store.load_or_default()?;
            assert_eq!(loaded.window.remembered_window_origin, Some(origin));
            assert_eq!(loaded.window.is_compact_mode, compact);
            assert!(
                store.window_state_path().exists(),
                "legacy embedded window geometry should migrate to window-state.toml"
            );

            // Saving config.toml subsequently must strip window geometry from config.toml while
            // keeping it intact inside window-state.toml.
            store.save(&loaded)?;
            let cfg_raw = fs::read_to_string(store.path())?;
            assert!(!cfg_raw.contains("remembered_window_origin"));
            assert!(!cfg_raw.contains("is_compact_mode"));

            let reloaded = store.load_or_default()?;
            assert_eq!(reloaded.window.remembered_window_origin, Some(origin));
            assert_eq!(reloaded.window.is_compact_mode, compact);

            let _ = fs::remove_dir_all(dir);
        }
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
                apply_os_hotkey_defaults_for_missing_keys(&mut parsed, &raw, os);

                assert_eq!(
                    parsed.portable.toggle_hotkey,
                    if (mask & 1) != 0 {
                        "Ctrl+Alt+1"
                    } else {
                        os_defaults.portable.toggle_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.portable.compact_hotkey,
                    if (mask & 2) != 0 {
                        "Ctrl+Alt+2"
                    } else {
                        os_defaults.portable.compact_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.portable.pause_hotkey,
                    if (mask & 4) != 0 {
                        "Ctrl+Alt+3"
                    } else {
                        os_defaults.portable.pause_hotkey.as_str()
                    }
                );
                assert_eq!(
                    parsed.portable.queue_paste_hotkey,
                    if (mask & 8) != 0 {
                        "Ctrl+Alt+4"
                    } else {
                        os_defaults.portable.queue_paste_hotkey.as_str()
                    }
                );
            }
        }
        Ok(())
    }

    #[test]
    fn counterexample_readonly_config_load_is_fail_closed_and_never_creates_files() -> TestResult {
        let dir = std::env::temp_dir().join(format!(
            "cbx_cfg_readonly_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let cfg_path = dir.join("config.toml");
        let store = ConfigStore::new(cfg_path.clone());

        // Missing config.toml returns Ok(None) without creating any file on disk.
        assert_eq!(store.load_existing_readonly_for_os(OsKind::Linux)?, None);
        assert!(!cfg_path.exists());

        // Corrupt config.toml returns Err (fail-closed) without renaming or resetting to defaults!
        fs::write(&cfg_path, "background_auto_update = [invalid toml")?;
        assert!(store.load_existing_readonly_for_os(OsKind::Linux).is_err());
        assert_eq!(
            fs::read_to_string(&cfg_path)?,
            "background_auto_update = [invalid toml"
        );

        // Explicit opt-out is preserved without creating window-state.toml.
        fs::write(&cfg_path, "background_auto_update = false\n")?;
        let loaded = store
            .load_existing_readonly_for_os(OsKind::Linux)?
            .ok_or("expected Some(AppConfig)")?;
        assert!(!loaded.local.background_auto_update);
        assert!(!store.window_state_path().exists());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
