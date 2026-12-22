//! Zero-GPU daemon state machines, shared runtime primitives, paste executor, and UI-worker
//! IPC bridge shared by `cbx-runtime` and the remaining `cbx-app` daemon host modules.

pub mod paste_worker;
pub mod shared;
pub mod state;
pub mod worker_bridge;
