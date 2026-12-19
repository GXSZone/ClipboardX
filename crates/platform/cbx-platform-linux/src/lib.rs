#![allow(unsafe_code)]

//! Unified Linux platform crate (`cbx-platform-linux`) organizing common, X11, and Wayland
//! desktop backends over a single deduplicated `dlopen` X11 FFI and pure-Rust `zbus` D-Bus layer.

pub(crate) mod ffi;

pub mod common;
pub mod wayland;
pub mod x11;

pub use cbx_platform_shared::{
    parse_net_workarea_quads, parse_wm_class_bytes, x11_moveresize_direction,
};
pub use common::desktop::{
    LinuxDesktopBackend, TrayDispatchGenerationGuard, TrayMenuEntrySpec, build_tray_menu_specs,
    decode_brand_tray_icon_argb32, rgba_to_argb32_network_order,
};
pub use common::display::{LinuxDisplayBackend, resolve_linux_monitor_work_areas};
pub use common::system::{
    DrmGpuDevice, DrmRuntimeStatus, ExistingGpuEnv, GNOME_BRIDGE_DBUS_IFACE,
    GNOME_BRIDGE_DBUS_NAME, GNOME_BRIDGE_DBUS_PATH, GNOME_BRIDGE_EXTENSION_JS,
    GNOME_BRIDGE_EXTENSION_UUID, GNOME_BRIDGE_EXTENSION_VERSION, GNOME_BRIDGE_METADATA_JSON,
    GNOME_BRIDGE_PROTOCOL_VERSION, GNOME_BRIDGE_TOKEN_HEX_LEN, GnomeActiveWindowRecord,
    GnomeBridgeSelectionPayload, GnomeExtensionDiskState, GpuVendorClass, LinuxSystemBackend,
    PCI_VENDOR_AMD, PCI_VENDOR_INTEL, PCI_VENDOR_NVIDIA, PORTAL_CLIPBOARD_OPT_IN_ENV,
    PortalMimeTypesWireShape, PortalSelectionOwnerEvent, VulkanIcdEntry, VulkanImplicitLayerEntry,
    arch_hint_matches_target, build_gnome_bridge_selection_payload, build_kdialog_confirm_args,
    build_xdg_open_path_arg, build_zenity_confirm_args, classify_gnome_companion_bridge_status,
    classify_gnome_extensions_enable_result, classify_linux_capabilities,
    classify_linux_capabilities_full, classify_linux_capabilities_with_portal,
    classify_linux_capabilities_with_portals, classify_vulkan_artifact_vendor,
    constant_time_token_eq, default_gnome_bridge_token_path, default_portal_clipboard_token_path,
    detect_gpu_env_overrides_at, encode_dbus_file_uri, ensure_or_create_gnome_bridge_token_at,
    filter_gnome_running_apps, gnome_bridge_extension_dir, has_dbus_session_bus_with,
    infer_vulkan_arch_hint, inspect_gnome_extension_files, install_gnome_bridge_extension_to,
    is_gnome_bridge_protocol_compatible, is_gnome_desktop_env, is_linux_wayland_env,
    is_own_clipboardx_window, is_portal_clipboard_opt_in_enabled, is_portal_clipboard_supported,
    is_portal_global_shortcuts_supported, is_portal_remote_desktop_supported,
    is_pure_suspended_idle_gpu, is_secret_collection_unlocked, is_valid_gnome_bridge_token,
    is_wgpu_renderer_explicitly_requested, linux_secret_store_policy, map_gnome_active_window,
    normalize_portal_owner_changed_event, parse_drm_hex_id, parse_drm_runtime_status,
    parse_portal_global_shortcuts_version_reply, parse_secret_collection_unlocked_reply,
    plan_linux_gpu_affinity_overrides, read_gnome_bridge_token_at, read_portal_clipboard_token_at,
    resolve_gnome_bridge_token_path_from_env, resolve_gnome_extensions_root,
    resolve_portal_clipboard_token_path_from_env, sanitize_gnome_mime_list,
    sanitize_portal_clipboard_mimes, scan_drm_gpus_in, scan_vulkan_icds_in,
    scan_vulkan_implicit_layers_in, vulkan_search_dirs_from_env, write_portal_clipboard_token_at,
};
pub use ffi::x11_incr::{
    X11_INCR_CHUNK_IDLE_TIMEOUT, X11_INCR_READ_TOTAL_TIMEOUT, X11_INCR_WRITE_CHUNK_BYTES,
    X11IncrReadAccumulator, X11IncrReadClock, X11IncrReadStep, X11IncrStartEffects,
    X11IncrWriteTable, X11IncrWriteTransfer, is_x11_selection_owner_torn,
};
pub use wayland::clipboard::{
    LinuxWaylandClipboardBackend, WaylandWatchEventState, build_wl_copy_args,
    classify_wayland_watch_probe, classify_wayland_watch_probe_with_stream,
    parse_wayland_watch_event_state, resolve_wayland_watch_mode_priority,
    should_probe_wayland_watch_event, wl_copy_help_supports_sensitive,
};
pub use wayland::input_drag::{
    EIS_HEADER_BYTES, EVDEV_KEY_ENTER, EVDEV_KEY_LEFTCTRL, EVDEV_KEY_LEFTSHIFT, EVDEV_KEY_TAB,
    EVDEV_KEY_V, EisFrame, EisKeyStep, EisKeyboardSession, LinuxWaylandDragBackend,
    LinuxWaylandInputBackend, PORTAL_APP_ID, PORTAL_HOST_REGISTRY_IFACE,
    PORTAL_REGISTER_RETRY_DELAYS_AFTER_WRITE, PORTAL_REGISTER_RETRY_DELAYS_EXISTING,
    PORTAL_SHORTCUT_ID_COMPACT, PORTAL_SHORTCUT_ID_PAUSE, PORTAL_SHORTCUT_ID_TOGGLE,
    PortalRegisterOutcome, default_portal_restore_token_path, desktop_entry_search_paths_from_env,
    eis_key_tap_steps, eis_paste_steps, encode_eis_frame, ensure_portal_desktop_entry_in,
    evaluate_portal_bound_shortcuts, format_desktop_entry_exec_arg,
    is_portal_registry_already_registered, is_private_portal_token_mode,
    is_retryable_portal_registry_error, is_valid_portal_app_id, map_portal_shortcut_signal,
    portal_registry_retry_delays, read_eis_frame, read_portal_restore_token_at,
    render_portal_desktop_entry, resolve_portal_restore_token_path_from_env,
    resolve_user_desktop_entry_path_from_env, run_portal_register_with_retry,
    sanitize_dbus_sender_token, should_retry_portal_session_once, to_xdg_portal_preferred_trigger,
    write_portal_restore_token_at,
};
pub use wayland::window::{LinuxWaylandWindowFocusBackend, LinuxWaylandWindowFrameBackend};
pub use x11::clipboard::LinuxX11ClipboardBackend;
pub use x11::drag::{
    LinuxX11DragBackend, XDND_DROP_FINISH_TIMEOUT, encode_xdnd_enter_flags, pack_xdnd_position_xy,
    parse_xdnd_status_accepts, resolve_xdnd_finished_dropped, xdnd_message_matches_target,
};
pub use x11::focus::{
    LinuxX11WindowFocusBackend, compute_x11_transient_popup_outer_frame, resolve_x11_app_identity,
    validate_x11_restore_token,
};
pub use x11::input::{
    EVDEV_FALLBACK_V_KEYCODE, HotkeyDispatchGenerationGuard, LinuxX11InputBackend,
    execute_x11_paste_sequence_with, plan_x11_paste_sequence, resolve_v_keycode,
};
pub use x11::window::{LinuxX11WindowFrameBackend, outer_to_visual_rect, visual_to_outer_frame};

/// Platform global allocator for Linux GUI binaries (`mimalloc::MiMalloc` when `gui-allocator`
/// is enabled, falling back to `std::alloc::System` for thin headless daemons).
#[cfg(all(target_os = "linux", feature = "gui-allocator"))]
pub type PlatformAllocator = mimalloc::MiMalloc;

#[cfg(not(all(target_os = "linux", feature = "gui-allocator")))]
pub type PlatformAllocator = std::alloc::System;

/// Constructs the Linux [`PlatformAllocator`] instance.
#[cfg(all(target_os = "linux", feature = "gui-allocator"))]
pub const fn platform_allocator() -> PlatformAllocator {
    mimalloc::MiMalloc
}

/// Constructs the Linux [`PlatformAllocator`] instance.
#[cfg(not(all(target_os = "linux", feature = "gui-allocator")))]
pub const fn platform_allocator() -> PlatformAllocator {
    std::alloc::System
}
