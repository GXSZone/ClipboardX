#![forbid(unsafe_code)]

use clipboardx_model::{HotkeyEventKind, PlatformError};
use clipboardx_platform_shared::HotkeyModifiers;

#[cfg(target_os = "windows")]
pub use clipboardx_platform_win::hotkey_hook::CapturedHotkeyEvent;
#[cfg(target_os = "windows")]
use clipboardx_platform_win::hotkey_hook::{HookBinding, WinHotkeyCaptureGuard, WinHotkeyHook};

/// Events emitted by the short-lived Settings hotkey capture guard (Windows `WH_KEYBOARD_LL`).
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapturedHotkeyEvent {
    Cancelled,
    MissingModifier,
    ReservedBlocked(String),
    Unsupported(String),
    Captured(String),
}

pub(super) const ALLOW_WINDOWS_HOOK_FALLBACK: bool = cfg!(target_os = "windows");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PlannedHookBinding {
    pub(super) event: HotkeyEventKind,
    pub(super) modifiers: HotkeyModifiers,
    pub(super) vk: u32,
}

/// RAII guard for short-lived Windows hotkey recording capture in Settings.
/// Dropping the guard immediately unhooks `WH_KEYBOARD_LL` and joins its worker thread.
pub struct HotkeyCaptureGuard {
    #[cfg(target_os = "windows")]
    inner: WinHotkeyCaptureGuard,
}

impl HotkeyCaptureGuard {
    /// Non-blocking poll for captured shortcut events.
    pub fn try_recv(&self) -> Option<CapturedHotkeyEvent> {
        #[cfg(target_os = "windows")]
        {
            self.inner.try_recv()
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }
}

/// Starts a short-lived OS hotkey capture hook on Windows (`Ok(None)` on macOS/Linux).
pub fn start_hotkey_capture() -> Result<Option<HotkeyCaptureGuard>, PlatformError> {
    #[cfg(target_os = "windows")]
    {
        WinHotkeyCaptureGuard::start().map(|opt| opt.map(|inner| HotkeyCaptureGuard { inner }))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Ok(None)
    }
}

/// Cross-platform bridge encapsulating the optional Windows `WH_KEYBOARD_LL` fallback hook
/// so `hotkey/mod.rs` remains free of `target_os` conditionals.
pub(super) struct SystemHookBridge {
    #[cfg(target_os = "windows")]
    hook: Option<WinHotkeyHook>,
}

impl SystemHookBridge {
    #[cfg(target_os = "windows")]
    pub(super) fn start(bindings: Vec<PlannedHookBinding>) -> Result<Self, PlatformError> {
        let hook = if bindings.is_empty() {
            None
        } else {
            let native_bindings = bindings
                .into_iter()
                .map(|b| HookBinding {
                    event: b.event,
                    modifiers: b.modifiers,
                    vk: b.vk,
                })
                .collect();
            Some(WinHotkeyHook::start(native_bindings)?)
        };
        Ok(Self { hook })
    }

    #[cfg(not(target_os = "windows"))]
    pub(super) fn start(bindings: Vec<PlannedHookBinding>) -> Result<Self, PlatformError> {
        for binding in bindings {
            tracing::debug!(
                event = ?binding.event,
                modifiers = ?binding.modifiers,
                vk = binding.vk,
                "ignoring Windows low-level hook binding on non-Windows platform"
            );
        }
        Ok(Self {})
    }

    pub(super) const fn is_active(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.hook.is_some()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    pub(super) fn poll_event(&self) -> Option<HotkeyEventKind> {
        #[cfg(target_os = "windows")]
        {
            self.hook.as_ref().and_then(WinHotkeyHook::try_recv)
        }
        #[cfg(not(target_os = "windows"))]
        {
            None
        }
    }

    pub(super) fn stop(&mut self) {
        #[cfg(target_os = "windows")]
        {
            self.hook = None;
        }
    }
}
