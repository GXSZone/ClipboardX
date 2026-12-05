#![forbid(unsafe_code)]

//! Pure deterministic window lifecycle state machine and explicit keyboard focus stack.
//!
//! Decoupled completely from GPUI and OS window handles so every hover-expand, blur-collapse,
//! context-menu switch, Escape unwind, and focus-reset transition can be exhaustively verified
//! in fast unit tests.

pub mod focus_stack;
pub mod shell_fsm;

pub use focus_stack::{EscapeOutcome, FocusLayer, FocusStack};
pub use shell_fsm::{
    ActiveOverlay, ExpandReason, PanelLayoutMode, ShellEffect, ShellEvent, ShellFsm, ShellState,
};
