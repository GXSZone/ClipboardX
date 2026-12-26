//! UI loop notifications, toasts, modal state, lifecycle and platform capabilities.
use cbx_domain::{ClipItemId, PlatformCapabilities};

use super::{ModalDialogGuard, UiEvent};

/// Minimal feedback surface for non-lifecycle views that only need to emit status toasts.
pub trait ToastPort {
    /// Queues a toast for the panel.
    fn push_toast(&self, message: String);
}

/// Services the UI shell and views need from the host outside any single feature.
pub trait ShellPort: ToastPort {
    /// Posts `event` to the UI loop.
    fn notify_ui(&self, event: UiEvent);
    /// Takes the queued toast, if any.
    fn take_pending_toast(&self) -> Option<String>;
    /// Whether a native modal dialog is open.
    fn has_active_modal_dialog(&self) -> bool;
    /// Keeps the panel open while a native modal dialog is shown.
    fn enter_modal_dialog(&self) -> ModalDialogGuard;
    /// Flushes state and stops background work before the process exits.
    fn shutdown_gracefully(&self);
    /// Probed platform capabilities.
    fn capabilities(&self) -> PlatformCapabilities;
    /// Opens item `id` in the external editor and watches for saves.
    fn open_in_external_editor(&self, id: ClipItemId);
    /// Whether an external editor session is open.
    fn has_active_external_editor(&self) -> bool;
    /// Marks the global hotkey trigger state machine hidden after panel collapse or hide.
    fn mark_trigger_hidden(&self) {}
    /// Marks the global hotkey trigger state machine shown after panel summon or expansion.
    fn mark_trigger_shown(&self) {}
}
