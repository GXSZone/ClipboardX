//! Activity guard that keeps the panel open while a modal dialog or long operation runs.
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// RAII scope guard incremented while an OS native modal file dialog is open so focus-blur
/// auto-hide or capsule collapse never dismisses the floating panel mid-dialog.
pub struct ModalDialogGuard {
    depth: Arc<AtomicUsize>,
    on_change: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ModalDialogGuard {
    /// Increments `depth` for the lifetime of the guard.
    pub fn acquire(depth: Arc<AtomicUsize>) -> Self {
        Self::acquire_with_notifier(depth, None)
    }

    /// Increments `depth` and invokes `on_change` on both acquisition and drop so focus policies
    /// and window topmost layers update immediately when a native dialog opens or closes.
    pub fn acquire_with_notifier(
        depth: Arc<AtomicUsize>,
        on_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Self {
        depth.fetch_add(1, Ordering::AcqRel);
        if let Some(cb) = &on_change {
            cb();
        }
        Self { depth, on_change }
    }
}

impl Drop for ModalDialogGuard {
    fn drop(&mut self) {
        let mut cur = self.depth.load(Ordering::Acquire);
        while let Err(next) = self.depth.compare_exchange_weak(
            cur,
            cur.saturating_sub(1),
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            cur = next;
        }
        if let Some(cb) = &self.on_change {
            cb();
        }
    }
}
