#![forbid(unsafe_code)]

//! Zero-GPU resident thin daemon binary (`clipboardx-daemon`).
//!
//! Built with `--no-default-features` (no `gpui-kit`, `cbx-ui-primitives`, `wgpu`, `naga`,
//! `fontconfig`, `wayland-client`, or `mimalloc`), eliminating megabytes of ELF Full RELRO
//! `.data.rel.ro` dirty pages and per-thread allocator arenas so standby memory stays in the
//! single-digit MiB range while spawning the sibling `clipboardx --ui-worker` strictly on demand.

use std::process::ExitCode;

fn main() -> ExitCode {
    cbx_daemon::daemon::launch::run_daemon_binary()
}
