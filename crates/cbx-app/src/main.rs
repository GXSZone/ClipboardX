#![forbid(unsafe_code)]
#![cfg_attr(all(not(test), target_os = "windows"), windows_subsystem = "windows")]

//! Thin composition root for the ClipboardX GPUI desktop binary. Boot, CLI dispatch, smoke
//! verification, and window shell wiring live in `cbx-ui-shell::startup` / `cbx-ui-shell::smoke`.

use std::process::ExitCode;

#[global_allocator]
static GLOBAL_ALLOCATOR: cbx_platform::PlatformAllocator = cbx_platform::platform_allocator();

fn main() -> ExitCode {
    cbx_ui_shell::startup::run_ui_binary(env!("CARGO_BIN_NAME"))
}
