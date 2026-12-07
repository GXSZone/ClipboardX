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

    /// Evaluates an incoming clipboard hash at `now_ms`, updating internal sliding-window state.
    pub fn evaluate(
        &mut self,
        content_hash: &str,
        source_app: Option<&str>,
        now_ms: i64,
    ) -> CoalesceDecision {
        let retain_horizon = self.duplicate_window_ms.max(self.burst_window_ms);
        self.evict_expired(now_ms, retain_horizon);

        // 1. Suppress identical content hashes arriving inside the duplicate sliding window.
        if self.duplicate_window_ms > 0
            && self.recent.iter().rev().any(|ev| {
                ev.content_hash == content_hash
                    && now_ms.saturating_sub(ev.timestamp_ms) <= self.duplicate_window_ms
            })
        {
            return CoalesceDecision::DropDuplicate;
        }

        // 2. Detect same-app rapid burst mutation (for example progressive copy or streaming write).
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

        if self.recent.len() >= MAX_WINDOW_ENTRIES {
            let _ = self.recent.pop_front();
        }
        self.recent.push_back(ObservedEvent {
            content_hash: content_hash.to_owned(),
            source_app: normalized_app,
            timestamp_ms: now_ms,
        });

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
    use super::*;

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
}
