//! Zero-telemetry periodic and manual software update checks, staged release downloads,
//! and atomic `pending_update.json` cache persistence.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use cbx_model::{AppConfig, UpdateChannel, UpdateClient, UpdateReleaseInfo};
use cbx_platform::PlatformBundle;
use cbx_updater::{GitHubUpdateClient, current_platform_key, download_and_verify_release};
use serde::{Deserialize, Serialize};

use super::{UiEvent, UiWakeupSlot, UpdateStatus, trigger_ui_wakeup};

const PENDING_UPDATE_CACHE_FILE: &str = "pending_update.json";
const PENDING_UPDATE_MAX_AGE_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedPendingUpdate {
    checked_at_epoch_secs: u64,
    info: UpdateReleaseInfo,
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Persists or clears the one-shot headless update check cache under `data_dir`.
pub(crate) fn save_or_clear_pending_update(data_dir: &Path, info: Option<&UpdateReleaseInfo>) {
    let path = data_dir.join(PENDING_UPDATE_CACHE_FILE);
    let Some(release) = info else {
        let _ = std::fs::remove_file(&path);
        return;
    };
    let payload = CachedPendingUpdate {
        checked_at_epoch_secs: current_epoch_secs(),
        info: release.clone(),
    };
    if let Ok(raw) = serde_json::to_vec(&payload) {
        let _ = cbx_storage::write_bytes_atomic(&path, &raw);
    }
}

/// Loads a fresh (<24h) unignored update discovered by a headless background check, if any.
pub(crate) fn load_fresh_pending_update(
    data_dir: &Path,
    current_version: &str,
    ignored_version: Option<&str>,
) -> Option<UpdateReleaseInfo> {
    let path = data_dir.join(PENDING_UPDATE_CACHE_FILE);
    let bytes = std::fs::read(&path).ok()?;
    let cached: CachedPendingUpdate = serde_json::from_slice(&bytes).ok()?;
    let now = current_epoch_secs();
    if now.saturating_sub(cached.checked_at_epoch_secs) > PENDING_UPDATE_MAX_AGE_SECS {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let clean_found = cached.info.version.trim().trim_start_matches(['v', 'V']);
    let clean_current = current_version.trim().trim_start_matches(['v', 'V']);
    if clean_found.eq_ignore_ascii_case(clean_current) {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    if ignored_version.is_some_and(|ign| {
        ign.trim()
            .trim_start_matches(['v', 'V'])
            .eq_ignore_ascii_case(clean_found)
    }) {
        return None;
    }
    Some(cached.info)
}

use crate::host::{
    UPDATE_CHECK_PERIODIC_INTERVAL, UPDATE_CHECK_RETRY_DELAY, UPDATE_CHECK_STARTUP_DELAY,
};

fn next_periodic_update_delay(is_first_attempt: bool, failed: bool) -> Duration {
    if is_first_attempt && failed {
        UPDATE_CHECK_RETRY_DELAY
    } else {
        UPDATE_CHECK_PERIODIC_INTERVAL
    }
}

pub(super) fn spawn_periodic_update_check(
    platform: Arc<PlatformBundle>,
    config: Arc<ArcSwap<AppConfig>>,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-periodic-update".to_owned())
        .spawn(move || {
            let mut next_sleep = UPDATE_CHECK_STARTUP_DELAY;
            let mut is_first_attempt = true;

            loop {
                thread::sleep(next_sleep);

                let cfg = config.load();
                let (enabled, channel, ignored_version) = (
                    cfg.local.background_auto_update,
                    cfg.local.update_channel,
                    cfg.local.ignored_update_version.clone(),
                );

                let already_actionable = status_arc.lock().is_ok_and(|s| {
                    matches!(
                        *s,
                        UpdateStatus::Checking
                            | UpdateStatus::Available(_)
                            | UpdateStatus::Downloading(_)
                            | UpdateStatus::ReadyToRestart { .. }
                    )
                });

                if !enabled || already_actionable {
                    is_first_attempt = false;
                    next_sleep = UPDATE_CHECK_PERIODIC_INTERVAL;
                    continue;
                }

                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let failed = match client.check_latest(channel) {
                    Ok(Some(info)) => {
                        let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
                        let is_ignored = ignored_version.as_deref().is_some_and(|ign| {
                            ign.trim()
                                .trim_start_matches(['v', 'V'])
                                .eq_ignore_ascii_case(clean_found)
                        });
                        if !is_ignored {
                            if let Ok(mut s) = status_arc.lock() {
                                *s = UpdateStatus::Available(info);
                            }
                            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                            trigger_ui_wakeup(&ui_wakeup);
                        }
                        false
                    }
                    Ok(None) => false,
                    Err(err) => {
                        tracing::debug!(error = %err, "background update check skipped");
                        true
                    }
                };

                platform.system.trim_allocator_caches();
                next_sleep = next_periodic_update_delay(is_first_attempt, failed);
                is_first_attempt = false;
            }
        })
        .ok();
}

pub(super) fn spawn_manual_update_check(
    channel: UpdateChannel,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-check".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let next = match client.check_latest(channel) {
                Ok(Some(info)) => UpdateStatus::Available(info),
                Ok(None) => UpdateStatus::UpToDate,
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

pub(super) fn spawn_update_download(
    info: UpdateReleaseInfo,
    staging_dir: PathBuf,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-download".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let staged = std::env::current_exe()
                .map_err(|err| cbx_model::UpdaterError::Install(err.to_string()))
                .and_then(|current_exe| {
                    download_and_verify_release(
                        &info,
                        &staging_dir,
                        client.public_key_hex(),
                        current_platform_key(),
                        &current_exe,
                    )
                });
            let next = match staged {
                Ok(staged) => UpdateStatus::ReadyToRestart { info, staged },
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_update_check_delay_policy_retries_startup_failure_then_runs_every_six_hours() {
        assert_eq!(UPDATE_CHECK_STARTUP_DELAY, Duration::from_secs(15));
        assert_eq!(
            next_periodic_update_delay(true, true),
            Duration::from_secs(180)
        );
        assert_eq!(
            next_periodic_update_delay(true, false),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, true),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, false),
            Duration::from_secs(6 * 60 * 60)
        );
    }

    #[test]
    fn update_status_helpers_reflect_actionable_release_states() {
        assert_eq!(UpdateStatus::Idle.release_info(), None);
        assert!(!UpdateStatus::Idle.has_actionable_update());
        assert!(!UpdateStatus::Checking.has_actionable_update());
        assert!(!UpdateStatus::UpToDate.has_actionable_update());
        assert!(!UpdateStatus::Error("net".into()).has_actionable_update());

        let sample = UpdateReleaseInfo {
            version: "0.8.0".into(),
            published_at: "2026-12-08".into(),
            release_url: "https://example.com/releases/v0.8.0".into(),
            notes: "notes".into(),
            download_url: "https://example.com/a.zip".into(),
            sha256_hex: "00".repeat(32),
            signature_hex: "11".repeat(64),
        };
        let avail = UpdateStatus::Available(sample);
        assert!(avail.has_actionable_update());
        assert_eq!(
            avail.release_info().map(|i| i.version.as_str()),
            Some("0.8.0")
        );
    }
}
