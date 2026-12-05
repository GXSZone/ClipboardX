#![forbid(unsafe_code)]

//! pure-safe data & search engine (strictly zero `cfg(target_os)`):
//! - Columnar SoA in-memory [`HotIndex`] (`<= 5,000` items, `< 0.1ms` search with reusable
//!   `nucleo_matcher::Matcher`, `O(1)` group counts).
//! - Streaming [`truncate_preview_streaming`] operating in `O(limit)` time & `< 4 KiB` heap even
//!   on 20 MiB clipboard text payloads.
//! - Single-writer [`CoreEngineActor`] publishing immutable `Arc<RenderSnapshot>` via `ArcSwap`
//!   so UI rendering performs strictly zero SQL and zero disk I/O.

pub mod actor;
pub mod hot_index;
pub mod ingest;

pub use actor::{CoreEngineHandle, EngineCommand, RenderSnapshot};
pub use hot_index::{HotIndex, QuerySpec, SearchOutcome};
pub use ingest::{ClassifiedText, classify_text, truncate_preview_streaming};
