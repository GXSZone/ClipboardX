//! Single-consumer serial task worker used by both the zero-GPU thin daemon and GUI host to
//! serialize focus-sensitive paste and credential autofill operations in strict FIFO order.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

type BoxedPasteTask = Box<dyn FnOnce() + Send + 'static>;

/// On-demand single-queue serial worker executing OS focus verification, synthetic paste
/// chords, and vault autofill sequences strictly one after another in FIFO order.
#[derive(Clone, Default)]
pub(crate) struct PasteExecutor {
    tx: Arc<Mutex<Option<Sender<BoxedPasteTask>>>>,
}

impl PasteExecutor {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Enqueues a focus-sensitive paste or autofill closure onto the single-consumer worker thread,
    /// lazily spawning the worker on first use and respawning if the channel ever disconnected.
    ///
    /// Returns `Err` when spawning the worker thread fails so callers can surface explicit user
    /// feedback instead of silently dropping the first task.
    #[must_use = "handle paste worker spawn failure instead of silently dropping tasks"]
    pub(crate) fn enqueue(
        &self,
        task: impl FnOnce() + Send + 'static,
    ) -> Result<(), std::io::Error> {
        self.enqueue_with_spawner(task, |worker| {
            thread::Builder::new()
                .name("clipboardx-paste-executor".to_owned())
                .spawn(worker)
                .map(|_| ())
        })
    }

    fn enqueue_with_spawner<F>(
        &self,
        task: impl FnOnce() + Send + 'static,
        spawn_worker: F,
    ) -> Result<(), std::io::Error>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        let mut boxed: Option<BoxedPasteTask> = Some(Box::new(task));
        let mut slot = self
            .tx
            .lock()
            .map_err(|_| std::io::Error::other("paste executor lock poisoned"))?;

        if let Some(existing_tx) = slot.as_ref()
            && let Some(job) = boxed.take()
        {
            match existing_tx.send(job) {
                Ok(()) => return Ok(()),
                Err(rejected) => {
                    boxed = Some(rejected.0);
                    *slot = None;
                }
            }
        }

        let Some(job) = boxed.take() else {
            return Ok(());
        };
        let (tx, rx) = mpsc::channel::<BoxedPasteTask>();
        let worker: Box<dyn FnOnce() + Send> = Box::new(move || {
            while let Ok(next_task) = rx.recv() {
                next_task();
            }
        });
        spawn_worker(worker)?;
        tx.send(job).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::BrokenPipe, "paste worker exited")
        })?;
        *slot = Some(tx);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn counterexample_paste_executor_returns_err_on_spawn_failure_and_recovers_later() {
        let executor = PasteExecutor::new();
        let ran = Arc::new(AtomicUsize::new(0));
        let ran1 = Arc::clone(&ran);

        let first = executor.enqueue_with_spawner(
            move || {
                ran1.fetch_add(1, Ordering::AcqRel);
            },
            |_worker| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "EAGAIN",
                ))
            },
        );
        assert!(
            matches!(first, Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock),
            "spawn failure must return Err instead of silently dropping the first task"
        );
        assert_eq!(ran.load(Ordering::Acquire), 0);

        let (done_tx, done_rx) = mpsc::channel();
        let ran2 = Arc::clone(&ran);
        assert!(
            executor
                .enqueue(move || {
                    ran2.fetch_add(1, Ordering::AcqRel);
                    let _ = done_tx.send(());
                })
                .is_ok()
        );
        assert!(
            done_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_ok()
        );
        assert_eq!(ran.load(Ordering::Acquire), 1);
    }
}
