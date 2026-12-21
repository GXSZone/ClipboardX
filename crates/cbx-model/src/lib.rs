#![forbid(unsafe_code)]

//! Single Source of Truth (SSOT) domain contract layer for ClipboardX.
//!
//! Centralizes domain models, hot/cold storage projections, strongly typed IDs,
//! theme semantic tokens, layout constants, shortcut actions, application settings,
//! multi-monitor display geometry, window roles,
//! standardized domain errors, and cross-subsystem event contracts.

pub mod base64;
pub mod capabilities;
pub mod cli_spec;
pub mod clip;
mod clip_title;
pub mod display_space;
pub mod error;
pub mod events;
pub mod html_text;
pub mod interaction;
pub mod quick_paste;
pub mod redaction;
pub mod settings;
pub mod shortcuts;
pub mod sync_primitives;
pub mod sync_schedule;
pub mod theme;
pub mod tooling;
pub mod totp;
pub mod window_roles;
pub mod workflow;

// Explicit root re-exports: every name below is intentionally part of the crate facade.
pub use base64::{
    decode_base64_bytes, decode_base64_strict, decode_base64_utf8, encode_base64_standard,
};
pub use capabilities::{
    CUSTOM_SHADOW_MARGIN_LOGICAL, CapabilityBlockReason, CapabilityDegradeReason, CapabilityState,
    ClipboardAccessPermission, ClipboardWatchMode, CompanionBridgeInstallReport,
    DesktopCompanionBridgeStatus, DisplaySession, HoverPopupSurfaceStrategy, OsKind,
    PlatformCapabilities, RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL, SecretStorePolicy,
    SelfUpdateStrategy, current_release_platform_key, release_platform_key_for,
};
pub use cli_spec::{
    ALL_CLI_OPTION_SPECS, BACKGROUND_CLI_FLAG, CHECK_UPDATE_ONCE_CLI_FLAG, CliOptionSpec,
    CliValueArity, DAEMON_SMOKE_CLI_FLAG, DATA_DIR_CLI_FLAG, DIAGNOSE_CLI_FLAG, HELP_CLI_FLAG,
    INSTALL_GNOME_EXTENSION_CLI_FLAG, INSTALL_MACOS_UPDATE_CLI_FLAG, ISOLATED_SECRET_CLI_FLAG,
    MINIMIZED_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG, PASTE_SLOT_CLI_FLAG, SILENT_CLI_FLAG,
    SMOKE_TEST_CLI_FLAG, START_MACOS_UPDATE_CLI_FLAG, SYNC_WEBDAV_ONCE_CLI_FLAG, TOGGLE_CLI_FLAG,
    UI_WORKER_CLI_FLAG, VERSION_CLI_FLAG, cli_option_arity, find_cli_option_spec,
    public_cli_option_specs, render_cli_help,
};
pub use clip::{
    BadgeTone, CANONICAL_MIME_IMAGE_PNG, CANONICAL_MIME_TEXT_HTML, CANONICAL_MIME_TEXT_PLAIN,
    CANONICAL_MIME_TEXT_RTF, CANONICAL_MIME_URI_LIST, CapturedClipboardEvent, CapturedNativeFormat,
    ClipFormatDescriptor, ClipItem, ClipItemId, ClipKind, ClipSummary, ClipboardPayload,
    ClipboardSensitivity, ClipboardWriteBatch, CronDescription, FilterTab, FormatTier, Group,
    GroupId, MAX_GROUP_NAME_CHARS, MAX_SINGLE_NATIVE_FORMAT_BYTES, MAX_SOURCE_WINDOW_TITLE_CHARS,
    MAX_TOTAL_NATIVE_BATCH_BYTES, META_KEY_SOURCE_WINDOW_TITLE, PinMoveDirection, SemanticInsights,
    SemanticKind, SensitiveMatch, SmartSubtype, VaultCategory, VaultEntry, VaultEntryDraft,
    VaultEntryId, VaultFilterTab, VaultRowMeta, VaultSecretDetail, normalize_source_window_title,
    resolve_clip_badge, resolve_vault_monogram,
};
pub use display_space::{
    ActiveWindowInfo, BASE_DPI, HOVER_PREVIEW_FALLBACK_WORK_AREA, HoverPopupPlacement, RoundedBox,
    ScreenPoint, ScreenRect, WindowResizeEdge, clamp_origin_in_work_area,
    compute_hover_popup_layout, compute_transient_popup_origin, intersect_monitor_with_workarea,
    logical_x100_to_phys, phys_to_logical_x100, point_in_rect, rect_covers_display,
    select_work_area_for_point, work_span_bounds,
};
pub use error::{
    ArchiveError, ClipboardXError, ErrorCode, ErrorDetail, OcrError, PlatformError, Result,
    StorageError, UpdaterError,
};
pub use events::{
    BlobLifecycleLease, BlobStorePort, ClipboardEventHandler, DiskReclaimOutcome,
    ForegroundWindowToken, HotkeyEventKind, NativeTrayLabels, OcrOutput, OcrProvider, SecretStore,
    SimulatedKey, SingleInstanceWakeup, TrayAction, UpdateClient, UpdateReleaseInfo,
};
pub use html_text::{
    extract_visible_text_from_html, is_cf_html_header_line, normalize_html_for_clipboard_write,
};
pub use interaction::{
    BLIND_DRAG_THRESHOLD_LOGICAL_PX, BLIND_DRAG_THRESHOLD_SQ_F32, BlindDragMoveDecision,
    BlindDragOrigin, HotkeyKeyDecision, WindowInputArbiter, WindowInputPhase,
    blind_drag_threshold_sq_phys, extract_hotkey_main_key_lower, is_modifier_key_token,
};
pub use quick_paste::{
    QUICK_PASTE_SLOT_COUNT, QUICK_PASTE_SLOT_MAX, QUICK_PASTE_SLOT_MIN, QuickPasteHotkeyPrefix,
    is_valid_quick_paste_slot, parse_quick_paste_slot,
};
pub use redaction::{
    PreviewRedaction, RedactionLayer, RedactionSpan, SensitiveKind, detect_otp_code,
};
pub use settings::{
    AppConfig, CapsuleExpandTrigger, HotkeyTriggerMode, ListItemStyle, LocalMachineConfig, Locale,
    OcrLanguageStrategy, PasteActionMode, PortablePreferences, RetentionPolicy, SettingsTab,
    SoundCue, UpdateChannel, VaultUnlockPolicy, WebDavSyncCadence, WindowBlurBehavior,
    WindowGeometryState, WindowPopupPosition,
};
pub use shortcuts::{
    FOOTER_HINTS_DUAL, FOOTER_HINTS_SLIM, FooterHintSpec, PassivePanelKeyEvent, SHORTCUT_SPECS,
    ShortcutAction, ShortcutSpec, cheatsheet_delete_and_undo_label,
    cheatsheet_edit_content_and_alias_label, cheatsheet_enter_pair_label,
    cheatsheet_filter_tab_cycle_label, cheatsheet_group_assign_and_filter_label,
    cheatsheet_pin_and_favorite_label, cheatsheet_quick_paste_range_label,
    cheatsheet_search_and_compact_label, classify_passive_overlay_key,
    classify_passive_overlay_key_with_residual, is_passive_navigation_or_control_key,
    resolve_panel_shortcut,
};
pub use sync_primitives::{
    ClipLifecycleState, HlcClock, HlcTimestamp, SyncOpKind, UuidV7, local_hlc_node_id,
};
pub use sync_schedule::{AutoSyncDirectionToken, AutoSyncTriggerKind, AutoWebDavSyncScheduler};
pub use theme::{
    CATPPUCCIN_LATTE_TOKENS, CATPPUCCIN_MOCHA_TOKENS, DsRadius, DsType, LayoutSpec,
    MINIMAL_LIGHT_TOKENS, ONE_DARK_TOKENS, RgbColor, ThemeId, ThemeMode, ThemeSignature,
    ThemeTokens,
};
pub use tooling::{
    DEFAULT_COLOR_PICKER_GRID_RADIUS, ExplodedWordResult, ExplodedWordToken,
    MAX_COLOR_PICKER_GRID_RADIUS, PendingEvictionStats, ScreenPixelGrid, TagSummary,
    WordExplodeJoinMode, WordExplodeMode, WordTokenKind,
};
pub use totp::{TotpSnapshot, evaluate_totp_at, has_valid_totp_secret};
pub use window_roles::{
    KeyInjectionKind, NativeWindowHandle, WAYLAND_DESKTOP_APP_ID, WindowRole, wayland_window_app_id,
};
pub use workflow::{
    AppPasteFormatMode, AppPasteRule, AppPasteShortcutMode, MouseTriggerButton, TextTransformKind,
};
