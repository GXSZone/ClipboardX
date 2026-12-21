//! Shared clipboard sequence, privacy-marker, and RTF parsing regressions.

use cbx_platform_shared::{
    ClipboardCaptureOutcome, ClipboardSequenceTracker, WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
    has_substantive_rtf, is_windows_confidential_format_value,
};

#[test]
fn counterexample_has_substantive_rtf_non_ascii_after_backslash_does_not_panic() {
    let result = std::panic::catch_unwind(|| has_substantive_rtf(r"{\é}"));
    assert!(
        result.is_ok(),
        "has_substantive_rtf must not panic on non-ASCII after backslash"
    );
}

#[test]
fn counterexample_captured_with_later_sequence_does_not_settle_later() {
    let mut tracker = ClipboardSequenceTracker::new(Some(10), 3);
    tracker.record_outcome(Some(11), Some(12), ClipboardCaptureOutcome::Captured);
    assert_eq!(tracker.settled_seq(), Some(11));
    assert!(
        tracker.should_process(Some(12)),
        "newer sequence observed during capture must remain unprocessed"
    );

    let mut skipped = ClipboardSequenceTracker::new(Some(20), 3);
    skipped.record_outcome(Some(21), Some(22), ClipboardCaptureOutcome::SkippedByPolicy);
    assert_eq!(skipped.settled_seq(), Some(21));
    assert!(skipped.should_process(Some(22)));
}

#[test]
fn counterexample_missing_history_flag_dword_fails_closed() {
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        None
    ));
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        Some(0)
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        Some(1)
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        Some(2)
    ));
}
