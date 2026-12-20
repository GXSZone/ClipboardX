//! Sliding-window duplicate-hash suppressor and same-application burst coalescer.

use std::collections::VecDeque;

const DEFAULT_DUPLICATE_WINDOW_MS: i64 = 350;
const DEFAULT_BURST_WINDOW_MS: i64 = 180;
const MAX_WINDOW_ENTRIES: usize = 64;

/// Decision produced by [`ClipboardCoalescer`] for an incoming clipboard event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoalesceDecision {
    /// Persist as a fresh history event.
    Accept,
    /// Identical content hash already observed within the sliding deduplication window.
    DropDuplicate,
    /// Rapid successive update from the same source application inside the burst window;
    /// callers may coalesce or debounce into the latest snapshot instead of writing every intermediate state.
    MergeBurst { previous_hash: String },
}

#[derive(Debug, Clone)]
struct ObservedEvent {
    content_hash: String,
    source_app: Option<String>,
    timestamp_ms: i64,
}

/// Pure-Rust sliding-window and content-hash coalescer that suppresses duplicate multi-format
/// OS clipboard bursts and rapid transient writes from the same application.
#[derive(Debug, Clone)]
pub struct ClipboardCoalescer {
    duplicate_window_ms: i64,
    burst_window_ms: i64,
    recent: VecDeque<ObservedEvent>,
}

impl Default for ClipboardCoalescer {
    fn default() -> Self {
        Self::with_windows(DEFAULT_DUPLICATE_WINDOW_MS, DEFAULT_BURST_WINDOW_MS)
    }
}

impl ClipboardCoalescer {
    /// Creates a coalescer with the given sliding duplicate window (`burst_window_ms = 0`, disabled).
    pub fn new(duplicate_window_ms: i64) -> Self {
        Self::with_windows(duplicate_window_ms, 0)
    }

    /// Creates a coalescer with both duplicate-hash suppression and same-app burst coalescing windows.
    pub fn with_windows(duplicate_window_ms: i64, burst_window_ms: i64) -> Self {
        Self {
            duplicate_window_ms: duplicate_window_ms.max(0),
            burst_window_ms: burst_window_ms.max(0),
            recent: VecDeque::with_capacity(16),
        }
    }

    /// Side-effect-free duplicate check within `duplicate_window_ms`.
    ///
    /// Callers that persist clipboard events fallibly should check `is_duplicate` before writing
    /// and invoke [`Self::record_observed`] only after persistence succeeds so a failed write never
    /// suppresses an immediate healthy retry of the same payload.
    pub fn is_duplicate(&mut self, content_hash: &str, now_ms: i64) -> bool {
        let retain_horizon = self.duplicate_window_ms.max(self.burst_window_ms);
        self.evict_expired(now_ms, retain_horizon);
        self.duplicate_window_ms > 0
            && self.recent.back().is_some_and(|last| {
                last.content_hash == content_hash
                    && now_ms >= last.timestamp_ms
                    && now_ms.saturating_sub(last.timestamp_ms) <= self.duplicate_window_ms
            })
    }

    /// Commits an accepted/persisted event into the sliding deduplication window.
    pub fn record_observed(&mut self, content_hash: &str, source_app: Option<&str>, now_ms: i64) {
        let retain_horizon = self.duplicate_window_ms.max(self.burst_window_ms);
        self.evict_expired(now_ms, retain_horizon);
        let normalized_app = source_app
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        if self.recent.len() >= MAX_WINDOW_ENTRIES {
            let _ = self.recent.pop_front();
        }
        self.recent.push_back(ObservedEvent {
            content_hash: content_hash.to_owned(),
            source_app: normalized_app,
            timestamp_ms: now_ms,
        });
    }

    /// Evaluates an incoming clipboard hash at `now_ms`, updating internal sliding-window state.
    pub fn evaluate(
        &mut self,
        content_hash: &str,
        source_app: Option<&str>,
        now_ms: i64,
    ) -> CoalesceDecision {
        if self.is_duplicate(content_hash, now_ms) {
            return CoalesceDecision::DropDuplicate;
        }

        // Detect same-app rapid burst mutation (for example progressive copy or streaming write).
        let normalized_app = source_app
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let decision = if self.burst_window_ms > 0
            && let Some(app_key) = normalized_app.as_deref()
            && let Some(last) = self.recent.back()
            && last.source_app.as_deref() == Some(app_key)
            && last.content_hash != content_hash
            && now_ms.saturating_sub(last.timestamp_ms) <= self.burst_window_ms
        {
            CoalesceDecision::MergeBurst {
                previous_hash: last.content_hash.clone(),
            }
        } else {
            CoalesceDecision::Accept
        };

        self.record_observed(content_hash, source_app, now_ms);
        decision
    }

    /// Clears all remembered window entries.
    pub fn reset(&mut self) {
        self.recent.clear();
    }

    /// Number of active entries currently inside the sliding window.
    pub fn tracked_len(&self) -> usize {
        self.recent.len()
    }

    fn evict_expired(&mut self, now_ms: i64, horizon_ms: i64) {
        while let Some(front) = self.recent.front() {
            let age = now_ms.saturating_sub(front.timestamp_ms);
            if age > horizon_ms || now_ms < front.timestamp_ms {
                let _ = self.recent.pop_front();
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec as prop_vec;
    use proptest::test_runner::{Config, TestCaseError, TestRunner};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn suppresses_duplicate_hashes_within_window_and_accepts_after_expiry() {
        let mut coalescer = ClipboardCoalescer::new(300);
        assert_eq!(
            coalescer.evaluate("hash-a", Some("VSCode"), 1_000),
            CoalesceDecision::Accept
        );
        assert_eq!(
            coalescer.evaluate("hash-a", Some("VSCode"), 1_120),
            CoalesceDecision::DropDuplicate
        );
        assert_eq!(
            coalescer.evaluate("hash-a", Some("VSCode"), 1_300),
            CoalesceDecision::DropDuplicate
        );
        // Past the 300ms sliding window, identical copy is accepted again.
        assert_eq!(
            coalescer.evaluate("hash-a", Some("VSCode"), 1_301),
            CoalesceDecision::Accept
        );
    }

    #[test]
    fn flags_same_app_rapid_burst_while_accepting_distinct_apps() {
        let mut coalescer = ClipboardCoalescer::with_windows(350, 150);
        assert_eq!(
            coalescer.evaluate("h1", Some("Terminal"), 5_000),
            CoalesceDecision::Accept
        );
        assert_eq!(
            coalescer.evaluate("h2", Some("terminal"), 5_080),
            CoalesceDecision::MergeBurst {
                previous_hash: "h1".to_owned(),
            }
        );
        // Different app inside burst window is accepted directly.
        assert_eq!(
            coalescer.evaluate("h3", Some("Browser"), 5_100),
            CoalesceDecision::Accept
        );
        // Same app after burst window expires is accepted normally.
        assert_eq!(
            coalescer.evaluate("h4", Some("Browser"), 5_300),
            CoalesceDecision::Accept
        );
    }

    #[test]
    fn counterexample_interleaved_a_b_a_flash_borrow_is_never_swallowed_by_duplicate_window() {
        let mut coalescer = ClipboardCoalescer::default(); // duplicate_window_ms = 350, burst = 180
        assert_eq!(
            coalescer.evaluate("hash-a", Some("Editor"), 1_000),
            CoalesceDecision::Accept
        );
        assert_eq!(
            coalescer.evaluate("hash-b", Some("Translator"), 1_050),
            CoalesceDecision::Accept
        );
        // Second `hash-a` arrives only 180ms after the first `hash-a` (< 350ms duplicate window),
        // but after an intervening `hash-b`: it MUST NOT be dropped as `DropDuplicate`!
        let revert_decision = coalescer.evaluate("hash-a", Some("Translator"), 1_180);
        assert_ne!(revert_decision, CoalesceDecision::DropDuplicate);

        // An immediate duplicate OS notification for the restored `hash-a` is still suppressed.
        assert_eq!(
            coalescer.evaluate("hash-a", Some("Translator"), 1_210),
            CoalesceDecision::DropDuplicate
        );
    }

    #[test]
    fn proptest_drop_duplicate_triggers_iff_identical_to_immediately_preceding_accepted_event()
    -> TestResult {
        let mut cfg = Config::with_cases(64);
        cfg.failure_persistence = None;
        let mut runner = TestRunner::new(cfg);

        let strategy = prop_vec((0u8..5, 0u8..3, 0u16..500), 20..80);
        runner
            .run(&strategy, |events| {
                let dup_win = 350i64;
                let mut coalescer = ClipboardCoalescer::with_windows(dup_win, 180);
                let mut now_ms = 10_000i64;
                let mut last_accepted: Option<(String, i64)> = None;

                for (hash_slot, app_slot, delta) in events {
                    now_ms += i64::from(delta);
                    let hash = format!("h_{hash_slot}");
                    let app = match app_slot {
                        0 => Some("AppOne"),
                        1 => Some("AppTwo"),
                        _ => None,
                    };

                    let expected_drop = last_accepted
                        .as_ref()
                        .is_some_and(|(prev_h, prev_ts)| {
                            *prev_h == hash && now_ms - *prev_ts <= dup_win
                        });

                    let decision = coalescer.evaluate(&hash, app, now_ms);
                    let actual_drop = decision == CoalesceDecision::DropDuplicate;
                    if actual_drop != expected_drop {
                        return Err(TestCaseError::fail(format!(
                            "mismatch for hash={hash} at now={now_ms} (last_accepted={last_accepted:?}): expected_drop={expected_drop}, got {decision:?}"
                        )));
                    }
                    if !actual_drop {
                        last_accepted = Some((hash, now_ms));
                    }
                }
                Ok(())
            })
            .map_err(|e| std::io::Error::other(e.to_string()))?;

        Ok(())
    }
}
