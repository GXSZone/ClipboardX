//! macOS AppKit / CoreGraphics / CoreFoundation / Accessibility platform backend for ClipboardX.
//!
//! Physically isolates all macOS Objective-C runtime, CoreGraphics, CoreFoundation, and
//! Accessibility FFI calls behind the six orthogonal compile-time traits defined in
//! `clipboardx-platform-shared`.

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod display;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod drag_cocoa;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod focus;
#[cfg_attr(target_os = "macos", allow(unsafe_code))]
mod input;
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod objc_bridge;
#[cfg_attr(target_os = "macos", allow(unsafe_code))]
mod system;
#[cfg_attr(target_os = "macos", allow(unsafe_code))]
mod window;

pub use input::{
    K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_KEYBOARD_EVENTS,
    K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS,
    K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS, K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND,
    K_CG_EVENT_FLAG_MASK_COMMAND, K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG,
    K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL, paste_command_event_flags,
    paste_local_events_filter_mask,
};
pub use system::{
    MICROSOFT_WORD_LINK_SOURCE_TYPE, MICROSOFT_WORD_OBJECT_LINK_TYPE,
    has_deferred_word_link_object_types,
};
pub use window::{
    MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR, MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
    NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
    NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY,
    NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE, NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY,
    NS_WINDOW_SHARING_NONE, NS_WINDOW_SHARING_READ_ONLY, logical_corner_radius,
    main_window_collection_behavior, sharing_type_for_capture_protection,
};

/// macOS platform backend implementing all six orthogonal OS traits from
/// `clipboardx_platform_shared`.
#[cfg(target_os = "macos")]
pub struct MacOsBackend;

#[cfg(target_os = "macos")]
pub use system::{SingleInstanceHandle, has_deferred_word_link_object};

#[cfg(target_os = "macos")]
const _: fn() = clipboardx_platform_shared::assert_platform_backend_contract::<MacOsBackend>;

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use clipboardx_platform_shared::assert_platform_backend_contract;

    use crate::MacOsBackend;

    #[test]
    fn macos_backend_satisfies_platform_backend_contract() {
        assert_platform_backend_contract::<MacOsBackend>();
    }
}
