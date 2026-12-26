//! Shared pure UI formatting helpers decoupled from feature crates.
//!
//! Keeping relative-time, update-banner, and sync-summary labels in `cbx-ui-core` lets
//! `cbx-ui-vault`, `cbx-ui-history`, and `cbx-ui-settings` share them without depending
//! on each other.

use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::SelfUpdateStrategy;
use cbx_domain::{WebDavSyncStatusRecord, WebDavSyncTrigger};

/// Formats relative elapsed timestamps concisely for list rows and metadata.
pub fn format_relative_time(timestamp_ms: i64) -> String {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(timestamp_ms);
    format_relative_time_at(timestamp_ms, now_ms)
}

/// Formats relative elapsed timestamps against an explicit current clock in milliseconds.
pub fn format_relative_time_at(timestamp_ms: i64, now_ms: i64) -> String {
    let diff_secs = (now_ms.saturating_sub(timestamp_ms) / 1000).max(0);
    if diff_secs < 45 {
        cbx_config::t!("preview.just_now").to_string()
    } else if diff_secs < 3600 {
        format!("{}m", (diff_secs / 60).max(1))
    } else if diff_secs < 86_400 {
        format!("{}h", diff_secs / 3600)
    } else {
        format!("{}d", diff_secs / 86_400)
    }
}

/// Shared localized CTA label for the main-panel top update banner.
pub fn update_banner_cta_label(strategy: SelfUpdateStrategy, is_ready: bool) -> String {
    if matches!(strategy, SelfUpdateStrategy::ExternalManual) {
        format!("{} →", cbx_config::t!("settings.about.banner_manual_btn"))
    } else if is_ready {
        format!("{} →", cbx_config::t!("settings.about.banner_restart_btn"))
    } else {
        format!("{} →", cbx_config::t!("settings.about.banner_view_btn"))
    }
}

/// Formats how long ago a WebDAV synchronization attempt ran.
pub fn format_relative_sync_age(timestamp_ms: i64, now_ms: i64) -> String {
    let diff_secs = now_ms.saturating_sub(timestamp_ms).max(0) / 1000;
    if diff_secs < 10 {
        cbx_config::t!("sync.time_just_now").into_owned()
    } else if diff_secs < 60 {
        cbx_config::t!("sync.time_secs_ago", n = diff_secs).into_owned()
    } else if diff_secs < 3600 {
        cbx_config::t!("sync.time_mins_ago", n = diff_secs / 60).into_owned()
    } else if diff_secs < 86_400 {
        cbx_config::t!("sync.time_hours_ago", n = diff_secs / 3600).into_owned()
    } else {
        cbx_config::t!("sync.time_days_ago", n = diff_secs / 86_400).into_owned()
    }
}

/// Formats the latest WebDAV synchronization record into a user-visible summary and error flag.
pub fn format_last_sync_summary(record: &WebDavSyncStatusRecord) -> (String, bool) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(record.last_attempt_at_ms);
    format_last_sync_summary_at(record, now_ms)
}

/// Formats the latest WebDAV synchronization record against an explicit current clock.
pub fn format_last_sync_summary_at(record: &WebDavSyncStatusRecord, now_ms: i64) -> (String, bool) {
    let age = format_relative_sync_age(record.last_attempt_at_ms, now_ms);
    let trigger_label = match record.trigger {
        WebDavSyncTrigger::Manual => cbx_config::t!("sync.trigger_manual"),
        WebDavSyncTrigger::AutoPeriodic => cbx_config::t!("sync.trigger_periodic"),
        WebDavSyncTrigger::AutoMutation => cbx_config::t!("sync.trigger_mutation"),
        WebDavSyncTrigger::PanelSummon => cbx_config::t!("sync.trigger_summon"),
    };
    if let Some(ref err) = record.last_error {
        (
            cbx_config::t!(
                "sync.last_run_err",
                time = age.as_str(),
                trigger = trigger_label.as_ref(),
                error = err.as_str()
            )
            .into_owned(),
            true,
        )
    } else if record.has_more_pending
        || record.completion_status != cbx_domain::SyncCompletionStatus::Complete
    {
        (
            cbx_config::t!(
                "sync.last_run_partial",
                time = age.as_str(),
                trigger = trigger_label.as_ref(),
                pushed = record.pushed_events,
                pulled = record.pulled_events
            )
            .into_owned(),
            false,
        )
    } else {
        (
            cbx_config::t!(
                "sync.last_run_ok",
                time = age.as_str(),
                trigger = trigger_label.as_ref(),
                pushed = record.pushed_events,
                pulled = record.pulled_events
            )
            .into_owned(),
            false,
        )
    }
}
