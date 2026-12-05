use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_model::{ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    ClipboardBackend, ClipboardEventCallback, ClipboardRestoreGuard, ClipboardWatchHandle,
    PrivacyProbeVerdict,
};
use proptest::prelude::*;

struct MockClipboard {
    current: Mutex<Option<ClipboardPayload>>,
    fail_writes: bool,
    clear_calls: AtomicUsize,
}

impl ClipboardBackend for MockClipboard {
    fn watch_mode(&self) -> ClipboardWatchMode {
        ClipboardWatchMode::EventDriven
    }
    fn sequence_number(&self) -> Option<u64> {
        Some(1)
    }
    fn probe_privacy(&self) -> PrivacyProbeVerdict {
        PrivacyProbeVerdict::AllowCapture
    }
    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        Ok(self.current.lock().ok().and_then(|g| g.clone()))
    }
    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        _mark_confidential: bool,
    ) -> Result<(), PlatformError> {
        if self.fail_writes {
            return Err(PlatformError::Clipboard(
                "simulated lock contention".to_owned(),
            ));
        }
        if let Ok(mut g) = self.current.lock() {
            *g = Some(payload.clone());
        }
        Ok(())
    }
    fn clear(&self) -> Result<(), PlatformError> {
        self.clear_calls.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut g) = self.current.lock() {
            *g = None;
        }
        Ok(())
    }
    fn start_watcher(
        &self,
        _: ClipboardEventCallback,
    ) -> Result<ClipboardWatchHandle, PlatformError> {
        Ok(ClipboardWatchHandle::noop())
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// P0-4 (6,035 Issues Domain 6): Whenever `ClipboardRestoreGuard` is armed and restoring
    /// the previous clipboard fails (e.g. OpenClipboard contention), Drop MUST call `clear()`
    /// so plaintext autofill secrets can never linger on the system clipboard.
    #[test]
    fn restore_guard_never_leaves_secret_on_clipboard_when_write_fails(
        prev_text in prop::option::of("[a-zA-Z0-9]{1,32}"),
        secret in "[A-Z0-9!@#]{8,32}",
        fail_writes in any::<bool>(),
        armed in any::<bool>(),
    ) {
        let initial = prev_text.map(|plain| ClipboardPayload::Text { plain });
        let mock = MockClipboard {
            current: Mutex::new(initial.clone()),
            fail_writes,
            clear_calls: AtomicUsize::new(0),
        };
        {
            let mut guard = ClipboardRestoreGuard::capture(&mock);
            if let Ok(mut g) = mock.current.lock() {
                *g = Some(ClipboardPayload::Text { plain: secret.clone() });
            }
            if !armed {
                guard.disarm();
            }
        }

        let final_state = mock.current.lock().ok().and_then(|g| g.clone());
        if armed {
            // Plaintext secret must NEVER linger after armed drop.
            prop_assert_ne!(
                final_state.clone(),
                Some(ClipboardPayload::Text { plain: secret })
            );
            if fail_writes || initial.is_none() {
                prop_assert!(mock.clear_calls.load(Ordering::Relaxed) >= 1);
                prop_assert_eq!(final_state, None);
            } else {
                prop_assert_eq!(final_state, initial);
            }
        } else {
            prop_assert_eq!(mock.clear_calls.load(Ordering::Relaxed), 0);
        }
    }
}
