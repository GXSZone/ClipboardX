//! Single-consumer serial task worker used by the host to serialize focus-sensitive paste and credential autofill operations in strict FIFO order.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;

/// Bounded FIFO capacity for queued paste and autofill tasks.
pub const PASTE_WORKER_QUEUE_CAPACITY: usize = 32;

type BoxedPasteTask = Box<dyn FnOnce() + Send + 'static>;

/// On-demand single-queue serial worker executing OS focus verification, synthetic paste
/// chords, and vault autofill sequences strictly one after another in bounded FIFO order.
#[derive(Clone, Default)]
pub struct PasteExecutor {
    tx: Arc<Mutex<Option<SyncSender<BoxedPasteTask>>>>,
    shutting_down: Arc<AtomicBool>,
}

impl PasteExecutor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stops accepting new paste/autofill tasks and closes the worker sender during shutdown.
    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        if let Ok(mut slot) = self.tx.lock() {
            *slot = None;
        }
    }

    /// Enqueues a focus-sensitive paste or autofill closure onto the bounded single-consumer
    /// worker thread, lazily spawning the worker on first use and respawning if disconnected.
    ///
    /// Returns `Err` when shutting down, when the bounded queue is full, or when spawning the
    /// worker thread fails so callers surface explicit feedback instead of dropping tasks.
    #[must_use = "handle paste worker spawn or backpressure failure instead of silently dropping tasks"]
    pub fn enqueue(&self, task: impl FnOnce() + Send + 'static) -> Result<(), std::io::Error> {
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
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "paste executor is shutting down",
            ));
        }
        let mut boxed: Option<BoxedPasteTask> = Some(Box::new(task));
        let mut slot = self
            .tx
            .lock()
            .map_err(|_| std::io::Error::other("paste executor lock poisoned"))?;

        if let Some(existing_tx) = slot.as_ref()
            && let Some(job) = boxed.take()
        {
            match existing_tx.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(_)) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::WouldBlock,
                        "paste executor queue is full",
                    ));
                }
                Err(TrySendError::Disconnected(rejected)) => {
                    boxed = Some(rejected);
                    *slot = None;
                }
            }
        }

        let Some(job) = boxed.take() else {
            return Ok(());
        };
        let (tx, rx) = mpsc::sync_channel::<BoxedPasteTask>(PASTE_WORKER_QUEUE_CAPACITY);
        let worker: Box<dyn FnOnce() + Send> = Box::new(move || {
            while let Ok(next_task) = rx.recv() {
                next_task();
            }
        });
        spawn_worker(worker)?;
        tx.try_send(job).map_err(|_| {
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

    #[test]
    fn counterexample_paste_executor_enforces_bounded_capacity_and_rejects_after_shutdown() {
        let executor = PasteExecutor::new();
        let (entered_tx, entered_rx) = mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = mpsc::sync_channel::<()>(1);

        assert!(
            executor
                .enqueue(move || {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                })
                .is_ok()
        );
        assert!(
            entered_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_ok()
        );

        for _ in 0..PASTE_WORKER_QUEUE_CAPACITY {
            assert!(executor.enqueue(|| {}).is_ok());
        }
        let overflow = executor.enqueue(|| {});
        assert!(
            matches!(overflow, Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock),
            "paste queue must reject with WouldBlock once full"
        );

        let _ = release_tx.send(());
        executor.shutdown();
        let after_shutdown = executor.enqueue(|| {});
        assert!(
            matches!(after_shutdown, Err(ref err) if err.kind() == std::io::ErrorKind::BrokenPipe),
            "paste executor must reject tasks after shutdown"
        );
    }
}
