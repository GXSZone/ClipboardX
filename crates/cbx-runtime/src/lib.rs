#![forbid(unsafe_code)]

//! Non-UI runtime and host infrastructure extracted from `cbx-app`.
//!
//! Zero-GPU daemon-facing modules (`daemon`, `diagnose`, `host`, `i18n`, `logging`,
//! `platform_bundle`) compile without GPUI, UI primitives, or network features so the
//! thin `clipboardx-daemon` binary keeps a minimal dependency closure. The GPUI-coupled
//! `runtime` and `image_registry` modules are gated behind the `gui` feature.

pub mod daemon;
pub mod diagnose;
pub mod host;
pub mod i18n;
pub mod logging;
pub mod perf_trace;
pub mod platform_bundle;

#[cfg(feature = "gui")]
pub mod cli_ops;
#[cfg(feature = "gui")]
pub mod image_registry;
#[cfg(feature = "gui")]
pub mod runtime;
#[cfg(any(all(test, feature = "gui"), feature = "test-support"))]
pub mod test_support;
