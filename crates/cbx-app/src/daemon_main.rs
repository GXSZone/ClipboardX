#![forbid(unsafe_code)]

//! Zero-GPU resident thin daemon binary (`clipboardx-daemon`).
//!
//! Built with `--no-default-features` (no `gpui-kit`, `cbx-ui-primitives`, `wgpu`, `naga`,
//! `fontconfig`, or `wayland-client`), eliminating megabytes of ELF Full RELRO `.data.rel.ro`
//! dirty pages so standby memory stays in the single-digit MiB range while spawning the sibling
//! `clipboardx --ui-worker` strictly on demand.

use std::process::ExitCode;

fn main() -> ExitCode {
    cbx_platform::configure_process_allocator();
    cbx_daemon::daemon::launch::run_daemon_binary()
}
