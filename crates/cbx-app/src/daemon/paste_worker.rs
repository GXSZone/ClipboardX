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
    pub(crate) fn enqueue(&self, task: impl FnOnce() + Send + 'static) {
        let mut boxed: Option<BoxedPasteTask> = Some(Box::new(task));
        let Ok(mut slot) = self.tx.lock() else {
            return;
        };

        if let Some(existing_tx) = slot.as_ref()
            && let Some(job) = boxed.take()
        {
            match existing_tx.send(job) {
                Ok(()) => return,
                Err(rejected) => {
                    boxed = Some(rejected.0);
                    *slot = None;
                }
            }
        }

        let Some(job) = boxed.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel::<BoxedPasteTask>();
        let spawned = thread::Builder::new()
            .name("clipboardx-paste-executor".to_owned())
            .spawn(move || {
                while let Ok(next_task) = rx.recv() {
                    next_task();
                }
            });
        if spawned.is_ok() {
            let _ = tx.send(job);
            *slot = Some(tx);
        }
    }
}
