//! Deterministic contract, boundary, counterexample, and property tests for the shared
//! formatting helpers extracted into `cbx_ui_core::formatting`.

use cbx_domain::SelfUpdateStrategy;
use cbx_domain::{WebDavSyncStatusRecord, WebDavSyncTrigger};
use cbx_ui_core::formatting::{
    format_last_sync_summary, format_last_sync_summary_at, format_relative_sync_age,
    format_relative_time, format_relative_time_at, update_banner_cta_label,
};
use proptest::prelude::*;

const NOW: i64 = 1_800_000_000_000;

fn just_now() -> String {
    cbx_config::t!("preview.just_now").to_string()
}

fn rank_relative_time(label: &str) -> u64 {
    if let Some(raw) = label.strip_suffix('m') {
        raw.parse::<u64>().map(|n| n * 60).unwrap_or(0)
    } else if let Some(raw) = label.strip_suffix('h') {
        raw.parse::<u64>().map(|n| n * 3_600).unwrap_or(0)
    } else if let Some(raw) = label.strip_suffix('d') {
        raw.parse::<u64>().map(|n| n * 86_400).unwrap_or(0)
    } else {
        0
    }
}

fn relative_at_diff(diff_ms: i64) -> String {
    format_relative_time_at(NOW - diff_ms, NOW)
}

#[test]
fn relative_time_equivalence_classes_and_unit_boundaries() {
    let just_now = just_now();

    for diff_ms in [0, 999, 1_000, 44_999] {
        assert_eq!(relative_at_diff(diff_ms), just_now, "diff_ms={diff_ms}");
    }

    for (diff_ms, expected) in [
        (45_000, "1m"),
        (45_999, "1m"),
        (59_000, "1m"),
        (59_999, "1m"),
        (60_000, "1m"),
        (60_999, "1m"),
        (61_000, "1m"),
        (119_999, "1m"),
        (120_000, "2m"),
        (3_599_999, "59m"),
        (3_600_000, "1h"),
        (3_600_999, "1h"),
        (7_199_999, "1h"),
        (7_200_000, "2h"),
        (86_399_999, "23h"),
        (86_400_000, "1d"),
        (172_800_000, "2d"),
    ] {
        assert_eq!(
            relative_at_diff(diff_ms),
            expected,
            "diff_ms={diff_ms} must map to {expected}"
        );
    }
}

#[test]
fn relative_time_counterexamples_future_negative_and_oversized_values() {
    let just_now = just_now();

    // Future timestamps clamp to "just now" instead of producing negative units.
    assert_eq!(
        format_relative_time_at(NOW + 10_000, NOW),
        just_now,
        "future timestamp"
    );
    assert_eq!(
        format_relative_time_at(i64::MAX, NOW),
        just_now,
        "i64::MAX future timestamp must not overflow"
    );
    assert_eq!(
        format_relative_time(i64::MAX),
        just_now,
        "wall-clock wrapper must handle i64::MAX"
    );

    // Negative epoch timestamps are older than now.
    assert_eq!(format_relative_time_at(0, 0), just_now);
    assert_eq!(format_relative_time_at(-1, 0), just_now);
    assert_eq!(format_relative_time_at(-45_000, 0), "1m");
    assert_eq!(format_relative_time_at(-3_600_000, 0), "1h");
    assert_eq!(format_relative_time_at(-86_400_000, 0), "1d");

    // Extreme past timestamps saturate without panicking and still format in days.
    let huge_past = format_relative_time_at(i64::MIN, NOW);
    assert_eq!(huge_past, "106751991167d");
    let wall_past = format_relative_time(i64::MIN);
    assert!(wall_past.ends_with('d'), "wall_past={wall_past}");
    assert!(
        wall_past[..wall_past.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit()),
        "wall_past={wall_past}"
    );
}

#[test]
fn relative_time_output_is_bounded_and_unicode_safe() {
    let just_now = just_now();
    for diff_ms in [
        0, 44_999, 45_000, 3_599_999, 3_600_000, 86_399_999, 86_400_000,
    ] {
        let out = relative_at_diff(diff_ms);
        assert!(!out.is_empty());
        assert!(out.chars().count() <= 24, "out={out}");
        if out != just_now {
            assert!(
                out.ends_with('m') || out.ends_with('h') || out.ends_with('d'),
                "out={out}"
            );
        }
    }
    assert!(just_now.chars().count() <= 24 && !just_now.is_empty());
}

#[test]
fn update_banner_cta_label_equivalence_and_unicode_arrow() {
    let manual = update_banner_cta_label(SelfUpdateStrategy::ExternalManual, false);
    assert_eq!(
        manual,
        update_banner_cta_label(SelfUpdateStrategy::ExternalManual, true),
        "manual strategy ignores readiness"
    );
    assert!(manual.ends_with(" →"), "manual={manual}");
    assert!(manual.contains('\u{2192}'), "arrow must stay valid Unicode");

    let view = update_banner_cta_label(SelfUpdateStrategy::AtomicBinarySwap, false);
    let restart = update_banner_cta_label(SelfUpdateStrategy::AtomicBinarySwap, true);
    assert!(view.ends_with(" →") && restart.ends_with(" →"));
    assert_ne!(view, restart, "non-manual CTA changes when update is ready");

    for strategy in [
        SelfUpdateStrategy::MacOsAppBundleTransaction,
        SelfUpdateStrategy::LinuxAppImageSwap,
        SelfUpdateStrategy::LinuxTarballSwap,
    ] {
        assert_eq!(
            update_banner_cta_label(strategy, false),
            update_banner_cta_label(SelfUpdateStrategy::AtomicBinarySwap, false)
        );
        assert_eq!(
            update_banner_cta_label(strategy, true),
            update_banner_cta_label(SelfUpdateStrategy::AtomicBinarySwap, true)
        );
    }
}

#[test]
fn relative_sync_age_equivalence_classes_and_boundaries() {
    assert_eq!(format_relative_sync_age(NOW, NOW), "刚刚");
    assert_eq!(format_relative_sync_age(NOW - 9_999, NOW), "刚刚");
    assert_eq!(format_relative_sync_age(NOW - 10_000, NOW), "10 秒前");
    assert_eq!(format_relative_sync_age(NOW - 59_999, NOW), "59 秒前");
    assert_eq!(format_relative_sync_age(NOW - 60_000, NOW), "1 分钟前");
    assert_eq!(format_relative_sync_age(NOW - 3_599_999, NOW), "59 分钟前");
    assert_eq!(format_relative_sync_age(NOW - 3_600_000, NOW), "1 小时前");
    assert_eq!(format_relative_sync_age(NOW - 86_399_999, NOW), "23 小时前");
    assert_eq!(format_relative_sync_age(NOW - 86_400_000, NOW), "1 天前");
    assert_eq!(format_relative_sync_age(NOW - 172_800_000, NOW), "2 天前");
}

#[test]
fn relative_sync_age_counterexamples_future_negative_and_oversized_values() {
    assert_eq!(
        format_relative_sync_age(NOW + 10_000, NOW),
        "刚刚",
        "future timestamp clamps to just now"
    );
    assert_eq!(format_relative_sync_age(i64::MAX, NOW), "刚刚");
    assert_eq!(format_relative_sync_age(0, 0), "刚刚");
    assert_eq!(format_relative_sync_age(-60_000, 0), "1 分钟前");

    let huge_past = format_relative_sync_age(i64::MIN, 0);
    assert_eq!(huge_past, "106751991167 天前");
}

fn sample_record(
    last_attempt_at_ms: i64,
    trigger: WebDavSyncTrigger,
    last_error: Option<&str>,
) -> WebDavSyncStatusRecord {
    WebDavSyncStatusRecord {
        last_attempt_at_ms,
        last_success_at_ms: None,
        pushed_events: 3,
        pulled_events: 7,
        pushed_blobs: 0,
        pulled_blobs: 0,
        last_error: last_error.map(str::to_owned),
        rate_limited_until_ms: None,
        trigger,
        completion_status: cbx_domain::SyncCompletionStatus::Complete,
        has_more_pending: false,
    }
}

#[test]
fn last_sync_summary_formats_success_failure_and_triggers() {
    let err = sample_record(NOW - 30_000, WebDavSyncTrigger::Manual, Some("timeout"));
    let (summary, is_err) = format_last_sync_summary_at(&err, NOW);
    assert!(is_err);
    assert_eq!(summary, "上次同步失败（手动 · 30 秒前）：timeout");

    let ok = sample_record(NOW - 7_200_000, WebDavSyncTrigger::AutoPeriodic, None);
    let (summary, is_err) = format_last_sync_summary_at(&ok, NOW);
    assert!(!is_err);
    assert!(summary.contains("定期"));
    assert!(summary.contains("2 小时前"));
    assert!(summary.contains("推送 3 条"));
    assert!(summary.contains("拉取 7 条"));

    for (trigger, label) in [
        (WebDavSyncTrigger::AutoMutation, "变更"),
        (WebDavSyncTrigger::PanelSummon, "唤窗"),
    ] {
        let record = sample_record(NOW, trigger, Some("disk full"));
        let (summary, is_err) = format_last_sync_summary_at(&record, NOW);
        assert!(is_err);
        assert!(summary.contains(label), "summary={summary}");
        assert!(summary.contains("disk full"), "summary={summary}");
    }

    // Wall-clock wrapper must stay deterministic for a future timestamp and report errors.
    let future = sample_record(i64::MAX, WebDavSyncTrigger::Manual, Some("future"));
    let (summary, is_err) = format_last_sync_summary(&future);
    assert!(is_err);
    assert!(summary.contains("future"), "summary={summary}");
    assert!(summary.contains("刚刚"), "summary={summary}");
}

#[test]
fn last_sync_summary_counterexample_future_and_extreme_timestamps() {
    let future = sample_record(NOW + 60_000, WebDavSyncTrigger::Manual, None);
    let (summary, is_err) = format_last_sync_summary_at(&future, NOW);
    assert!(!is_err);
    assert!(summary.contains("刚刚"), "summary={summary}");

    let extreme = sample_record(i64::MIN, WebDavSyncTrigger::Manual, None);
    let (summary, is_err) = format_last_sync_summary_at(&extreme, 0);
    assert!(!is_err);
    assert!(summary.contains("106751991167 天前"), "summary={summary}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Relative-time labels are non-empty, bounded, well-shaped, and monotonic under
    /// timestamp ordering: an older timestamp never maps to a smaller unit rank.
    #[test]
    fn property_relative_time_is_bounded_and_monotonic(
        now_ms in any::<i64>(),
        older_ts in any::<i64>(),
        delta in 0_i64..=10_000_000_000_i64,
    ) {
        let older_label = format_relative_time_at(older_ts, now_ms);
        prop_assert!(!older_label.is_empty());
        prop_assert!(older_label.chars().count() <= 32);
        if older_label != just_now() {
            prop_assert!(
                older_label.ends_with('m') || older_label.ends_with('h') || older_label.ends_with('d')
            );
            prop_assert!(
                older_label[..older_label.len() - 1]
                    .chars()
                    .all(|c| c.is_ascii_digit())
            );
        }

        let newer_ts = older_ts.saturating_add(delta);
        let newer_label = format_relative_time_at(newer_ts, now_ms);
        prop_assert!(rank_relative_time(&newer_label) <= rank_relative_time(&older_label));
    }

    /// Sync-age labels are non-empty and bounded for arbitrary clock and timestamp pairs,
    /// including future timestamps and saturation extremes.
    #[test]
    fn property_relative_sync_age_is_bounded(
        now_ms in any::<i64>(),
        timestamp_ms in any::<i64>(),
    ) {
        let label = format_relative_sync_age(timestamp_ms, now_ms);
        prop_assert!(!label.is_empty());
        prop_assert!(label.chars().count() <= 32);
        if timestamp_ms >= now_ms {
            prop_assert_eq!(label, "刚刚");
        }
    }

    /// Update-banner CTA labels always end with the Unicode arrow and never leak raw
    /// localization placeholders.
    #[test]
    fn property_update_banner_cta_is_localized_and_arrow_suffixed(
        strategy_idx in 0_usize..5,
        is_ready in any::<bool>(),
    ) {
        let strategies = [
            SelfUpdateStrategy::AtomicBinarySwap,
            SelfUpdateStrategy::MacOsAppBundleTransaction,
            SelfUpdateStrategy::LinuxAppImageSwap,
            SelfUpdateStrategy::LinuxTarballSwap,
            SelfUpdateStrategy::ExternalManual,
        ];
        let label = update_banner_cta_label(strategies[strategy_idx], is_ready);
        prop_assert!(label.ends_with(" →"));
        prop_assert!(!label.contains("%{{"));
        prop_assert!(label.chars().count() <= 32);
    }

    /// Last-sync summaries always report the precise error flag derived from `last_error`.
    #[test]
    fn property_last_sync_summary_error_flag_matches_record(
        trigger_idx in 0_usize..4,
        has_error in any::<bool>(),
        pushed in 0_usize..1000,
        pulled in 0_usize..1000,
        age_ms in 0_i64..=500_000_000_i64,
    ) {
        let triggers = [
            WebDavSyncTrigger::Manual,
            WebDavSyncTrigger::AutoPeriodic,
            WebDavSyncTrigger::AutoMutation,
            WebDavSyncTrigger::PanelSummon,
        ];
        let mut record = sample_record(NOW - age_ms, triggers[trigger_idx], None);
        record.pushed_events = pushed;
        record.pulled_events = pulled;
        if has_error {
            record.last_error = Some("boom".to_owned());
        }
        let (summary, is_err) = format_last_sync_summary_at(&record, NOW);
        prop_assert_eq!(is_err, has_error);
        prop_assert!(!summary.is_empty());
        prop_assert!(!summary.contains("%{{"));
        if has_error {
            prop_assert!(summary.contains("boom"));
        } else {
            prop_assert!(summary.contains(&pushed.to_string()));
            prop_assert!(summary.contains(&pulled.to_string()));
        }
    }
}
