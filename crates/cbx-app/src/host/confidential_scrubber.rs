//! Delayed auto-clear scrubber for confidential vault secrets copied to the OS clipboard.
//!
//! Stores only the cryptographic SHA-256 digest and optional OS clipboard sequence number of the
//! last confidential clipboard write (never the plaintext secret), clearing the clipboard when the
//! TTL elapses only if the user has not overwritten the clipboard with new content.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cbx_model::ClipboardPayload;
use cbx_platform::{PlatformBundle, payload_hash};

/// Default lifetime before an unchanged vault secret copied to the OS clipboard is cleared.
pub(crate) const CONFIDENTIAL_CLIPBOARD_TTL: Duration = Duration::from_secs(30);
/// Backoff applied before retrying a transient clipboard read/clear failure.
pub(crate) const CONFIDENTIAL_SCRUB_RETRY_BACKOFF: Duration = Duration::from_secs(2);
/// Maximum bounded retry attempts after transient OS clipboard read/clear failures.
pub(crate) const CONFIDENTIAL_SCRUB_MAX_RETRIES: u8 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingConfidentialScrub {
    pub(crate) expected_hash: String,
    pub(crate) expected_sequence: Option<u64>,
    pub(crate) deadline: Instant,
    pub(crate) retry_count: u8,
}

#[derive(Default)]
struct ScrubberState {
    pending: Option<PendingConfidentialScrub>,
}

/// Thread-safe tracker scheduling one pending confidential clipboard auto-clear without retaining
/// plaintext credentials in memory.
#[derive(Clone, Default)]
pub(crate) struct ConfidentialClipboardScrubber {
    state: Arc<Mutex<ScrubberState>>,
}

impl ConfidentialClipboardScrubber {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Arms a 30-second auto-clear timer for `secret` tagged with the OS sequence number observed
    /// immediately after the write. Any previously armed scrub is replaced.
    pub(crate) fn arm(&self, secret: &str, sequence_number: Option<u64>) {
        self.arm_with_ttl(
            secret,
            sequence_number,
            Instant::now(),
            CONFIDENTIAL_CLIPBOARD_TTL,
        );
    }

    pub(crate) fn arm_with_ttl(
        &self,
        secret: &str,
        sequence_number: Option<u64>,
        now: Instant,
        ttl: Duration,
    ) {
        let digest = text_payload_digest(secret);
        if let Ok(mut guard) = self.state.lock() {
            guard.pending = Some(PendingConfidentialScrub {
                expected_hash: digest,
                expected_sequence: sequence_number,
                deadline: now + ttl,
                retry_count: 0,
            });
        }
    }

    /// Cancels any currently armed confidential clipboard scrub timer.
    pub(crate) fn disarm(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.pending = None;
        }
    }

    /// Returns the remaining duration until the armed confidential clipboard secret should be
    /// scrubbed, or `None` when no scrub is currently armed.
    pub(crate) fn time_until_due(&self, now: Instant) -> Option<Duration> {
        let guard = self.state.lock().ok()?;
        let pending = guard.pending.as_ref()?;
        Some(pending.deadline.saturating_duration_since(now))
    }

    /// Pops the pending scrub descriptor once `now >= deadline`, leaving future deadlines intact.
    pub(crate) fn take_due(&self, now: Instant) -> Option<PendingConfidentialScrub> {
        let mut guard = self.state.lock().ok()?;
        let is_due = guard.pending.as_ref().is_some_and(|p| now >= p.deadline);
        if is_due { guard.pending.take() } else { None }
    }

    /// Re-queues `pending` with bounded retry backoff unless a newer secret has already been armed
    /// or the retry budget has been exhausted.
    fn requeue_for_retry(&self, mut pending: PendingConfidentialScrub, now: Instant) -> bool {
        if pending.retry_count >= CONFIDENTIAL_SCRUB_MAX_RETRIES {
            return false;
        }
        pending.retry_count = pending.retry_count.saturating_add(1);
        pending.deadline = now + CONFIDENTIAL_SCRUB_RETRY_BACKOFF;
        if let Ok(mut guard) = self.state.lock()
            && guard.pending.is_none()
        {
            guard.pending = Some(pending);
            return true;
        }
        false
    }

    /// Checks whether a previously armed confidential clipboard entry has expired and clears the
    /// OS clipboard if and only if its sequence number and SHA-256 digest still match, retrying on
    /// transient clipboard read or clear errors instead of dropping the pending scrub.
    pub(crate) fn poll_and_scrub_due(&self, platform: &PlatformBundle) -> bool {
        self.poll_and_scrub_due_with(
            Instant::now(),
            || platform.clipboard.sequence_number(),
            || platform.read_clipboard_snapshot(),
            || platform.clear_clipboard(),
        )
    }

    pub(crate) fn poll_and_scrub_due_with<E1, E2>(
        &self,
        now: Instant,
        mut sequence_number: impl FnMut() -> Option<u64>,
        mut read_snapshot: impl FnMut() -> Result<Option<ClipboardPayload>, E1>,
        mut clear_clipboard: impl FnMut() -> Result<(), E2>,
    ) -> bool
    where
        E1: std::fmt::Display,
        E2: std::fmt::Display,
    {
        let Some(pending) = self.take_due(now) else {
            return false;
        };

        let current_seq = sequence_number();
        if sequence_diverged(pending.expected_sequence, current_seq) {
            return false;
        }

        let current_payload = match read_snapshot() {
            Ok(payload) => payload,
            Err(err) => {
                let requeued = self.requeue_for_retry(pending, now);
                tracing::warn!(
                    error = %err,
                    requeued,
                    "transient clipboard read failure while scrubbing confidential secret"
                );
                return false;
            }
        };
        if !should_scrub_snapshot(&pending, current_seq, current_payload.as_ref()) {
            return false;
        }

        if let Err(err) = clear_clipboard() {
            let requeued = self.requeue_for_retry(pending, now);
            tracing::warn!(
                error = %err,
                requeued,
                "failed to auto-clear expired confidential clipboard secret"
            );
            return false;
        }
        tracing::debug!("auto-cleared expired confidential clipboard secret");
        true
    }
}

pub(crate) fn text_payload_digest(text: &str) -> String {
    payload_hash(&ClipboardPayload::Text {
        plain: text.to_owned(),
    })
}

pub(crate) const fn sequence_diverged(expected: Option<u64>, current: Option<u64>) -> bool {
    match (expected, current) {
        (Some(exp), Some(cur)) => exp != cur,
        _ => false,
    }
}

/// Pure decision predicate returning `true` only when the OS clipboard still holds the exact
/// confidential secret that was armed for scrubbing.
pub(crate) fn should_scrub_snapshot(
    pending: &PendingConfidentialScrub,
    current_sequence: Option<u64>,
    current_payload: Option<&ClipboardPayload>,
) -> bool {
    if sequence_diverged(pending.expected_sequence, current_sequence) {
        return false;
    }
    let Some(payload) = current_payload else {
        return false;
    };
    payload_hash(payload) == pending.expected_hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubber_waits_for_ttl_and_clears_only_matching_unchanged_secret() {
        let scrubber = ConfidentialClipboardScrubber::new();
        let t0 = Instant::now();
        scrubber.arm_with_ttl("SuperSecret!42", Some(100), t0, Duration::from_secs(30));

        assert!(scrubber.take_due(t0 + Duration::from_secs(29)).is_none());
        let due = scrubber.take_due(t0 + Duration::from_secs(30));
        assert!(due.is_some());
        assert!(scrubber.take_due(t0 + Duration::from_secs(31)).is_none());

        if let Some(pending) = due {
            let same_payload = ClipboardPayload::Text {
                plain: "SuperSecret!42".to_owned(),
            };
            let other_payload = ClipboardPayload::Text {
                plain: "ordinary user copy".to_owned(),
            };

            assert!(should_scrub_snapshot(
                &pending,
                Some(100),
                Some(&same_payload)
            ));
            assert!(should_scrub_snapshot(&pending, None, Some(&same_payload)));
            assert!(!should_scrub_snapshot(
                &pending,
                Some(101),
                Some(&same_payload)
            ));
            assert!(!should_scrub_snapshot(
                &pending,
                Some(100),
                Some(&other_payload)
            ));
            assert!(!should_scrub_snapshot(&pending, Some(100), None));
        }
    }

    #[test]
    fn arming_second_secret_replaces_earlier_deadline_and_digest() {
        let scrubber = ConfidentialClipboardScrubber::new();
        let t0 = Instant::now();
        scrubber.arm_with_ttl("first-secret", Some(10), t0, Duration::from_secs(30));
        scrubber.arm_with_ttl(
            "second-secret",
            Some(11),
            t0 + Duration::from_secs(20),
            Duration::from_secs(30),
        );

        // First secret's original deadline (t0 + 30s) must not prematurely scrub the second secret.
        assert!(scrubber.take_due(t0 + Duration::from_secs(30)).is_none());
        let due = scrubber.take_due(t0 + Duration::from_secs(50));
        assert!(due.is_some());
        if let Some(pending) = due {
            let first = ClipboardPayload::Text {
                plain: "first-secret".to_owned(),
            };
            let second = ClipboardPayload::Text {
                plain: "second-secret".to_owned(),
            };
            assert!(!should_scrub_snapshot(&pending, Some(11), Some(&first)));
            assert!(should_scrub_snapshot(&pending, Some(11), Some(&second)));
        }
    }

    #[test]
    fn property_scrubber_never_clears_divergent_sequence_or_different_text() {
        let t0 = Instant::now();
        for (idx, (secret, other)) in [
            ("p@ss1", "p@ss2"),
            ("123456", "123457"),
            ("中文密码", "中文密码 "),
            ("a", ""),
        ]
        .into_iter()
        .enumerate()
        {
            let scrubber = ConfidentialClipboardScrubber::new();
            let seq = 500 + idx as u64;
            scrubber.arm_with_ttl(secret, Some(seq), t0, Duration::from_secs(30));
            let due = scrubber.take_due(t0 + Duration::from_secs(30));
            assert!(due.is_some());
            if let Some(pending) = due {
                assert!(should_scrub_snapshot(
                    &pending,
                    Some(seq),
                    Some(&ClipboardPayload::Text {
                        plain: secret.to_owned(),
                    }),
                ));
                assert!(!should_scrub_snapshot(
                    &pending,
                    Some(seq + 1),
                    Some(&ClipboardPayload::Text {
                        plain: secret.to_owned(),
                    }),
                ));
                assert!(!should_scrub_snapshot(
                    &pending,
                    Some(seq),
                    Some(&ClipboardPayload::Text {
                        plain: other.to_owned(),
                    }),
                ));
            }
        }
    }

    #[test]
    fn counterexample_transient_read_and_clear_errors_requeue_and_clear_after_recovery() {
        let secret = "vault-transient-secret";
        let secret_payload = ClipboardPayload::Text {
            plain: secret.to_owned(),
        };

        // 1. Transient read failure must requeue and succeed once backend recovers.
        let scrubber_read = ConfidentialClipboardScrubber::new();
        let t0 = Instant::now();
        scrubber_read.arm_with_ttl(secret, Some(42), t0, Duration::from_secs(30));

        let t_due = t0 + Duration::from_secs(30);
        let cleared_first = scrubber_read.poll_and_scrub_due_with(
            t_due,
            || Some(42),
            || Err::<Option<ClipboardPayload>, _>("clipboard busy"),
            || Ok::<(), &str>(()),
        );
        assert!(!cleared_first);
        assert!(scrubber_read.time_until_due(t_due).is_some());

        let t_retry = t_due + CONFIDENTIAL_SCRUB_RETRY_BACKOFF;
        let cleared_retry = scrubber_read.poll_and_scrub_due_with(
            t_retry,
            || Some(42),
            || Ok::<_, &str>(Some(secret_payload.clone())),
            || Ok::<(), &str>(()),
        );
        assert!(cleared_retry);
        assert!(scrubber_read.time_until_due(t_retry).is_none());

        // 2. Transient clear failure must also requeue and clear once backend recovers.
        let scrubber_clear = ConfidentialClipboardScrubber::new();
        scrubber_clear.arm_with_ttl(secret, Some(43), t0, Duration::from_secs(30));

        let failed_clear = scrubber_clear.poll_and_scrub_due_with(
            t_due,
            || Some(43),
            || Ok::<_, &str>(Some(secret_payload.clone())),
            || Err::<(), _>("clear denied temporarily"),
        );
        assert!(!failed_clear);
        assert!(scrubber_clear.time_until_due(t_due).is_some());

        let recovered_clear = scrubber_clear.poll_and_scrub_due_with(
            t_retry,
            || Some(43),
            || Ok::<_, &str>(Some(secret_payload.clone())),
            || Ok::<(), &str>(()),
        );
        assert!(recovered_clear);
        assert!(scrubber_clear.time_until_due(t_retry).is_none());
    }
}
