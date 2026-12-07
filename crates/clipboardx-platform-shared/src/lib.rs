#![forbid(unsafe_code)]

//! Pure-safe cross-platform foundation crate shared by all ClipboardX OS backends.
//!
//! Centralizes the orthogonal compile-time backend traits, shared geometry and multi-monitor
//! coordinate math, window-role mutual-exclusion registries, file-backed single-instance locking,
//! cross-platform password-manager privacy marker rules, native drag-out codecs/guards, and
//! hotkey/X11/Cocoa protocol parsers so every OS backend builds against a single safe foundation
//! testable on any host platform.

pub mod drag_codec;
pub mod geometry;
pub mod keymap;
pub mod privacy_markers;
pub mod single_instance;
pub mod traits;
pub mod types;
pub mod window_roles;

pub use drag_codec::{
    ActiveNativeDragGuard, DROPFILES_HEADER_BYTES, NATIVE_DRAG_STALE_TIMEOUT_MS,
    cleanup_stale_temp_drag_pngs, cleanup_temp_drag_dir_older_than, encode_drop_files,
    encode_unicode_text, encode_uri_list, is_http_url, is_native_drag_active,
    mark_native_drag_finished, mark_native_drag_started, temp_drag_dir, write_temp_drag_png,
    write_temp_drag_png_in,
};
pub use geometry::{
    BASE_DPI, CocoaMultiDisplaySpace, CocoaScreenMetrics, RoundedBox, clamp_origin_in_work_area,
    cocoa_rect_to_top_left, compute_hover_popup_layout, compute_transient_popup_origin,
    intersect_monitor_with_workarea, logical_x100_to_phys, phys_to_logical_x100, point_in_rect,
    rect_covers_display, sanitize_backing_scale, select_work_area_for_point,
    top_left_to_cocoa_origin,
};
pub use keymap::{
    CanonicalKey, HotkeyModifiers, ParsedHotkeySpec, PasteShortcut, is_wayland_env,
    is_wayland_env_from_process, macos_virtual_keycode, parse_hotkey_spec,
    parse_net_workarea_quads, parse_utc_offset_z, parse_wm_class_bytes,
    preferred_paste_shortcut_for_app, query_unix_utc_offset_seconds, split_hotkey_spec,
    windows_vk_for_key, x11_keymap_has_keycode, x11_keysym_for_key, x11_moveresize_direction,
};
pub use privacy_markers::{
    LINUX_CONFIDENTIAL_TARGET_NAMES, MACOS_CONFIDENTIAL_PASTEBOARD_TYPES,
    WIN_FORMAT_CAN_INCLUDE_IN_HISTORY, WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
    WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE, WIN_FORMAT_EXCLUDE_MONITOR,
    WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
    WindowsPrivacyRuleKind, clipboard_read_backoff_ms_for_app, has_delay_saving_format,
    is_heavy_deferred_design_format, is_linux_confidential_target_name,
    is_macos_confidential_pasteboard_type, is_private_browser_window_title,
    is_windows_confidential_format_value, is_windows_dword_flag_confidential_format,
    is_windows_presence_confidential_format, windows_privacy_rule_kind,
};
pub use single_instance::FileSingleInstanceLock;
pub use traits::{
    DisplayBackend, DragBackend, FocusBackend, InputBackend, PlatformBackend, SystemBackend,
    WindowBackend, assert_platform_backend_contract,
};
pub use types::{
    ActiveWindowInfo, AtomicClipboardTextSnapshot, AtomicTextSnapshotResult, HoverPopupPlacement,
    NativeDragData, NativeDragOutcome, ScreenPoint, ScreenRect, WindowResizeEdge,
};
pub use window_roles::{WindowRole, WindowRoleRegistry, register_pin_sticker_in};
