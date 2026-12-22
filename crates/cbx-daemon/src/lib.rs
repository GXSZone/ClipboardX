#![forbid(unsafe_code)]

//! Zero-GPU resident thin daemon host layer extracted from `cbx-app`.
//!
//! Owns CLI classification, startup/relaunch and smoke paths, the resident host loop, worker
//! IPC dispatch, configuration hot reload, the native standby capsule host, and ephemeral
//! `--ui-worker` process supervision without depending on GPUI or UI crates.

pub mod daemon;
