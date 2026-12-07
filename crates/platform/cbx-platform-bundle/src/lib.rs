#![forbid(unsafe_code)]

//! Pure-safe cross-platform assembly facade uniting the 8 orthogonal capability contracts
//! (`window-frame`, `window-focus`, `display`, `clipboard`, `input`, `drag`, `desktop`, `system`)
//! with conditional target OS micro-crate wiring, verified two-stage auto-paste orchestration,
//! and account vault autofill execution.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use cbx_model::{
    ClipboardEventHandler, ClipboardPayload, ClipboardXError, ForegroundWindowToken,
    PlatformCapabilities, PlatformError, SimulatedKey, VaultEntry, VaultSecretDetail,
};
pub use cbx_plat_clipboard::{
    AtomicClipboardTextSnapshot, AtomicTextSnapshotResult, AutofillAction, AutofillTargetDriver,
    CaptureGate, ClipboardBackend, ClipboardRestoreGuard, ClipboardWatchSubscription,
    ForegroundWindowProbe, MAX_CLIP_TEXT_BYTES, SelfWriteSuppressor, execute_account_autofill,
    execute_secret_autofill, is_file_manager_app, is_supported_image_file_path,
    load_image_file_as_png_bytes, load_image_file_as_png_with_dims,
    normalize_html_for_clipboard_write, payload_hash, should_promote_image_file_to_image,
    single_image_file_path_from_payload,
};
pub use cbx_plat_desktop::{
    BRAND_TRAY_ICON_PNG, DesktopBackend, FileSingleInstanceLock, TRAY_APP_TITLE, TRAY_ICON_ID,
    TrayCallbackDispatchSlot, TrayController, clear_stale_single_instance_wakeup,
    format_autostart_app_path, poll_single_instance_wakeup, resolve_autostart_executable_path,
    send_single_instance_wakeup, sync_launch_at_startup_for_os,
};
pub use cbx_plat_display::{
    DisplayBackend, is_wayland_env, is_wayland_env_from_process, parse_net_workarea_quads,
    parse_wm_class_bytes, x11_moveresize_direction,
};
pub use cbx_plat_drag::{
    ActiveNativeDragGuard, DragBackend, NativeDragData, NativeDragOutcome,
    cleanup_stale_temp_drag_pngs, cleanup_temp_drag_dir_older_than, encode_drop_files,
    encode_unicode_text, encode_uri_list, is_http_url, is_native_drag_active,
    mark_native_drag_finished, mark_native_drag_started, temp_drag_dir, write_temp_drag_png,
    write_temp_drag_png_in,
};
pub use cbx_plat_input::{
    CanonicalKey, CapturedHotkeyEvent, GlobalHotkeyDispatchSlot, HotkeyCaptureSubscription,
    HotkeyModifiers, HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySlotSpecs,
    HotkeySubscription, HotkeyTriggerStateMachine, InputBackend, ParsedGlobalHotkey,
    ParsedHotkeySpec, PasteShortcut, TriggerOutcome, is_reserved_system_hotkey, parse_hotkey,
    parse_hotkey_spec, preferred_paste_shortcut_for_app,
};
pub use cbx_plat_system::{
    SystemBackend, UnavailableNativeOcrProvider, parse_utc_offset_z, query_unix_utc_offset_seconds,
    swap_directories_with_rollback, validate_external_http_url, validate_reveal_path,
};
pub use cbx_plat_window_focus::{
    FocusVerifyTiming, WindowFocusBackend, restore_and_verify_foreground, verify_foreground_active,
};
pub use cbx_plat_window_frame::{AtomicWindowTransitionGuard, WindowFrameBackend};

const FOCUS_VERIFY_MAX_WAIT: Duration = Duration::from_millis(180);
const FOCUS_VERIFY_POLL_INTERVAL: Duration = Duration::from_millis(15);
const FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(25);
const AUTOFILL_FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(35);
const SECURE_INPUT_GRACE_WAIT: Duration = Duration::from_millis(60);
const SECURE_INPUT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MODIFIER_RELEASE_MAX_WAIT: Duration = Duration::from_millis(220);
const MODIFIER_RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Timing parameters governing focus verification, Secure Event Input grace polling,
/// and physical modifier key release waiting prior to synthetic paste emission.
#[derive(Debug, Clone, Copy)]
pub struct PasteTiming {
    pub focus_max_wait: Duration,
    pub focus_poll_interval: Duration,
    pub focus_settle_delay: Duration,
    pub secure_input_grace_wait: Duration,
    pub secure_input_poll_interval: Duration,
    pub modifier_max_wait: Duration,
    pub modifier_poll_interval: Duration,
}

impl PasteTiming {
    pub const DEFAULT: Self = Self {
        focus_max_wait: FOCUS_VERIFY_MAX_WAIT,
        focus_poll_interval: FOCUS_VERIFY_POLL_INTERVAL,
        focus_settle_delay: FOCUS_SETTLE_DELAY,
        secure_input_grace_wait: SECURE_INPUT_GRACE_WAIT,
        secure_input_poll_interval: SECURE_INPUT_POLL_INTERVAL,
        modifier_max_wait: MODIFIER_RELEASE_MAX_WAIT,
        modifier_poll_interval: MODIFIER_RELEASE_POLL_INTERVAL,
    };
}

fn wait_for_modifiers_release(
    mut modifiers_held: impl FnMut() -> bool,
    max_wait: Duration,
    poll_interval: Duration,
) {
    let deadline = Instant::now() + max_wait;
    while modifiers_held() && Instant::now() < deadline {
        if !poll_interval.is_zero() {
            thread::sleep(poll_interval);
        }
    }
}

fn wait_for_secure_input_clear(
    system: &dyn SystemBackend,
    max_wait: Duration,
    poll_interval: Duration,
) -> bool {
    if !system.is_secure_event_input_enabled() {
        return true;
    }
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !poll_interval.is_zero() {
            thread::sleep(poll_interval);
        }
        if !system.is_secure_event_input_enabled() {
            return true;
        }
    }
    false
}

fn auto_paste_unavailable_error(caps: &PlatformCapabilities) -> PlatformError {
    if caps.is_restricted_wayland() {
        PlatformError::Unsupported("Wayland session blocks synthetic input".to_owned())
    } else if caps.requires_accessibility_permission() || !caps.accessibility_granted {
        PlatformError::AccessibilityPermissionDenied
    } else {
        PlatformError::Unsupported("synthetic input unavailable in current session".to_owned())
    }
}

/// Assembled cross-platform OS capability bundle consumed by the runtime and application layers.
#[derive(Clone)]
pub struct PlatformBundle {
    pub window_frame: Arc<dyn WindowFrameBackend>,
    pub window_focus: Arc<dyn WindowFocusBackend>,
    pub display: Arc<dyn DisplayBackend>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub input: Arc<dyn InputBackend>,
    pub drag: Arc<dyn DragBackend>,
    pub desktop: Arc<dyn DesktopBackend>,
    pub system: Arc<dyn SystemBackend>,
    pub suppressor: SelfWriteSuppressor,
}

impl PlatformBundle {
    /// Detects the active desktop session and wires the corresponding target OS micro-crates.
    pub fn detect() -> Self {
        Self::detect_with_suppressor(SelfWriteSuppressor::new())
    }

    /// Detects the active desktop session using an externally shared [`SelfWriteSuppressor`].
    pub fn detect_with_suppressor(suppressor: SelfWriteSuppressor) -> Self {
        #[cfg(target_os = "windows")]
        {
            Self {
                window_frame: Arc::new(cbx_win_window_frame::WinWindowFrameBackend::new()),
                window_focus: Arc::new(cbx_win_window_focus::WinWindowFocusBackend::new()),
                display: Arc::new(cbx_win_display::WinDisplayBackend::new()),
                clipboard: Arc::new(cbx_win_clipboard::WinClipboardBackend::new()),
                input: Arc::new(cbx_win_input::WinInputBackend::new()),
                drag: Arc::new(cbx_win_drag::WinDragBackend::new()),
                desktop: Arc::new(cbx_win_desktop::WinDesktopBackend::new()),
                system: Arc::new(cbx_win_system::WinSystemBackend::new()),
                suppressor,
            }
        }
        #[cfg(target_os = "macos")]
        {
            Self {
                window_frame: Arc::new(cbx_macos_window_frame::MacosWindowFrameBackend::new()),
                window_focus: Arc::new(cbx_macos_window_focus::MacosWindowFocusBackend::new()),
                display: Arc::new(cbx_macos_display::MacosDisplayBackend::new()),
                clipboard: Arc::new(cbx_macos_clipboard::MacosClipboardBackend::new()),
                input: Arc::new(cbx_macos_input::MacosInputBackend::new()),
                drag: Arc::new(cbx_macos_drag::MacosDragBackend::new()),
                desktop: Arc::new(cbx_macos_desktop::MacosDesktopBackend::new()),
                system: Arc::new(cbx_macos_system::MacosSystemBackend::new()),
                suppressor,
            }
        }
        #[cfg(target_os = "linux")]
        {
            let display = Arc::new(cbx_linux_display::LinuxDisplayBackend::new());
            let desktop = Arc::new(cbx_linux_desktop::LinuxDesktopBackend::new());
            let system = Arc::new(cbx_linux_system::LinuxSystemBackend::new());
            if is_wayland_env_from_process() {
                Self {
                    window_frame: Arc::new(
                        cbx_linux_wayland_window::LinuxWaylandWindowFrameBackend::new(),
                    ),
                    window_focus: Arc::new(
                        cbx_linux_wayland_window::LinuxWaylandWindowFocusBackend::new(),
                    ),
                    display,
                    clipboard: Arc::new(
                        cbx_linux_wayland_clipboard::LinuxWaylandClipboardBackend::new(),
                    ),
                    input: Arc::new(cbx_linux_wayland_input_drag::LinuxWaylandInputBackend::new()),
                    drag: Arc::new(cbx_linux_wayland_input_drag::LinuxWaylandDragBackend::new()),
                    desktop,
                    system,
                    suppressor,
                }
            } else {
                Self {
                    window_frame: Arc::new(
                        cbx_linux_x11_window_frame::LinuxX11WindowFrameBackend::new(),
                    ),
                    window_focus: Arc::new(
                        cbx_linux_x11_window_focus::LinuxX11WindowFocusBackend::new(),
                    ),
                    display,
                    clipboard: Arc::new(cbx_linux_x11_clipboard::LinuxX11ClipboardBackend::new()),
                    input: Arc::new(cbx_linux_x11_input_drag::LinuxX11InputBackend::new()),
                    drag: Arc::new(cbx_linux_x11_input_drag::LinuxX11DragBackend::new()),
                    desktop,
                    system,
                    suppressor,
                }
            }
        }
    }

    /// Queries live platform capabilities from the active [`SystemBackend`] and [`ClipboardBackend`].
    pub fn capabilities(&self) -> PlatformCapabilities {
        let mut caps = self.system.detect_capabilities();
        caps.clipboard_watch_mode = self.clipboard.detect_watch_mode();
        caps
    }

    /// Creates an RAII guard around an atomic main-window transition.
    pub fn enter_atomic_window_transition(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> AtomicWindowTransitionGuard {
        AtomicWindowTransitionGuard::enter(
            Arc::clone(&self.window_frame),
            phys_vis_x,
            phys_vis_y,
            phys_vis_w,
            phys_vis_h,
            flush_before_capture,
        )
    }

    /// Starts the background OS clipboard watcher wired to live foreground window metadata.
    pub fn start_clipboard_watcher(
        &self,
        gate: CaptureGate,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        let focus = Arc::clone(&self.window_focus);
        let probe: ForegroundWindowProbe = Arc::new(move || focus.query_active_window_info());
        self.clipboard
            .start_watcher(gate, self.suppressor.clone(), probe, on_event)
    }

    /// Synchronizes the post-pause clipboard sequence and polling baseline without capturing.
    pub fn sync_resume_baseline(&self, gate: &CaptureGate) {
        gate.sync_resume_baseline(&self.suppressor, self.clipboard.sequence_number());
    }

    /// Resumes clipboard capture and synchronizes the live OS clipboard sequence baseline.
    pub fn resume_capture(&self, gate: &CaptureGate) {
        gate.resume_and_sync(&self.suppressor, self.clipboard.sequence_number());
    }

    /// Reads a point-in-time snapshot of the current OS clipboard contents.
    pub fn read_clipboard_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        self.clipboard.read_snapshot()
    }

    /// Writes `payload` to the OS clipboard under self-write suppression.
    pub fn write_clipboard(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.clipboard.write_payload(payload, &self.suppressor)
    }

    /// Clears the OS clipboard under self-write suppression.
    pub fn clear_clipboard(&self) -> Result<(), PlatformError> {
        self.clipboard.clear(&self.suppressor)
    }

    /// Resolves the foreground application display name or identifier for terminal paste routing.
    pub fn foreground_app_name(&self) -> Option<String> {
        let info = self.window_focus.query_active_window_info();
        info.app_name.or(info.app_id)
    }

    /// Simulates a paste chord with Secure Event Input, Accessibility, and modifier-release guards.
    pub fn simulate_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Result<(), PlatformError> {
        if self.system.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }

        wait_for_modifiers_release(
            || self.input.are_any_modifiers_held(),
            MODIFIER_RELEASE_MAX_WAIT,
            MODIFIER_RELEASE_POLL_INTERVAL,
        );

        if self.system.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }

        match self.input.send_native_paste_with_shortcut(shortcut) {
            Some(res) => res,
            None => Err(PlatformError::Unsupported(
                "native OS paste backend unavailable".to_owned(),
            )),
        }
    }

    /// Restores focus to `target`, verifies activation and UAC/Secure-Input safety, and pastes.
    pub fn restore_and_paste(&self, target: ForegroundWindowToken) -> Result<(), PlatformError> {
        self.restore_and_paste_with_timing(target, PasteTiming::DEFAULT, || {
            self.input.are_any_modifiers_held()
        })
    }

    /// Verifies an already-restored target window and dispatches the appropriate paste shortcut.
    pub fn verify_and_paste(&self, target: ForegroundWindowToken) -> Result<(), PlatformError> {
        self.verify_and_paste_with_timing(target, PasteTiming::DEFAULT, || {
            self.input.are_any_modifiers_held()
        })
    }

    pub fn restore_and_paste_with_timing(
        &self,
        target: ForegroundWindowToken,
        timing: PasteTiming,
        modifiers_held: impl FnMut() -> bool,
    ) -> Result<(), PlatformError> {
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            tracing::warn!(
                target_token = target.0,
                "OS Accessibility permission denied; aborting simulated paste"
            );
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }

        self.window_focus.restore_foreground_window(target)?;
        self.verify_and_paste_with_timing(target, timing, modifiers_held)
    }

    pub fn verify_and_paste_with_timing(
        &self,
        target: ForegroundWindowToken,
        timing: PasteTiming,
        modifiers_held: impl FnMut() -> bool,
    ) -> Result<(), PlatformError> {
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            tracing::warn!(
                target_token = target.0,
                "OS Accessibility permission denied; aborting simulated paste"
            );
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }

        verify_foreground_active(
            self.window_focus.as_ref(),
            &caps,
            target,
            FocusVerifyTiming {
                max_wait: timing.focus_max_wait,
                poll_interval: timing.focus_poll_interval,
                settle_delay: timing.focus_settle_delay,
            },
        )?;

        if !wait_for_secure_input_clear(
            self.system.as_ref(),
            timing.secure_input_grace_wait,
            timing.secure_input_poll_interval,
        ) {
            tracing::warn!(
                target_token = target.0,
                "OS Secure Event Input remained enabled after focus restore; aborting simulated paste"
            );
            return Err(PlatformError::SecureInputBlocked);
        }

        wait_for_modifiers_release(
            modifiers_held,
            timing.modifier_max_wait,
            timing.modifier_poll_interval,
        );

        if caps.foreground_window_capture && !self.window_focus.is_foreground_window(target) {
            tracing::warn!(
                target_token = target.0,
                "foreground window changed while waiting for modifiers to release; aborting paste"
            );
            return Err(PlatformError::Window(
                "target foreground window changed before paste".to_owned(),
            ));
        }

        if self.system.is_secure_event_input_enabled() {
            tracing::warn!(
                target_token = target.0,
                "OS Secure Event Input became enabled before simulated paste; aborting paste"
            );
            return Err(PlatformError::SecureInputBlocked);
        }

        let shortcut = self
            .foreground_app_name()
            .map(|app| preferred_paste_shortcut_for_app(caps.os_kind(), &app))
            .unwrap_or(PasteShortcut::PrimaryV);
        match self.input.send_native_paste_with_shortcut(shortcut) {
            Some(res) => res,
            None => Err(PlatformError::Unsupported(
                "native OS paste backend unavailable".to_owned(),
            )),
        }
    }

    /// Executes vault credential autofill using zeroizing [`VaultSecretDetail`].
    pub fn autofill_secret(
        &self,
        foreground: Option<ForegroundWindowToken>,
        secret: &VaultSecretDetail,
        action: AutofillAction,
        restore_clipboard: bool,
    ) -> Result<(), ClipboardXError> {
        execute_secret_autofill(
            self,
            &self.suppressor,
            foreground,
            secret,
            action,
            restore_clipboard,
        )
    }

    /// Executes vault credential autofill from a full [`VaultEntry`].
    pub fn autofill_entry(
        &self,
        foreground: Option<ForegroundWindowToken>,
        entry: &VaultEntry,
        action: AutofillAction,
        restore_clipboard: bool,
    ) -> Result<(), ClipboardXError> {
        execute_account_autofill(
            self,
            &self.suppressor,
            foreground,
            entry,
            action,
            restore_clipboard,
        )
    }
}

impl AutofillTargetDriver for PlatformBundle {
    fn capabilities(&self) -> PlatformCapabilities {
        self.capabilities()
    }

    fn read_clipboard_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        self.read_clipboard_snapshot()
    }

    fn write_clipboard(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.write_clipboard(payload)
    }

    fn clear_clipboard(&self) -> Result<(), PlatformError> {
        self.clear_clipboard()
    }

    fn restore_and_verify_autofill_target(
        &self,
        target: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        let caps = self.capabilities();
        restore_and_verify_foreground(
            self.window_focus.as_ref(),
            &caps,
            target,
            FocusVerifyTiming {
                max_wait: FOCUS_VERIFY_MAX_WAIT,
                poll_interval: FOCUS_VERIFY_POLL_INTERVAL,
                settle_delay: AUTOFILL_FOCUS_SETTLE_DELAY,
            },
        )
    }

    fn is_foreground_window(&self, target: ForegroundWindowToken) -> bool {
        self.window_focus.is_foreground_window(target)
    }

    fn simulate_paste_for_foreground(&self) -> Result<(), PlatformError> {
        let caps = self.capabilities();
        let shortcut = self
            .foreground_app_name()
            .map(|app| preferred_paste_shortcut_for_app(caps.os_kind(), &app))
            .unwrap_or(PasteShortcut::PrimaryV);
        self.simulate_paste_with_shortcut(shortcut)
    }

    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError> {
        if self.system.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }
        match self.input.send_native_key_tap(key) {
            Some(res) => res,
            None => Err(PlatformError::Unsupported(
                "native OS key-tap backend unavailable".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use cbx_model::{
        ActiveWindowInfo, ClipboardWatchMode, HotkeyEventKind, HoverPopupPlacement,
        NativeTrayLabels, ScreenPoint, ScreenRect, WindowResizeEdge,
    };

    use super::*;

    struct SharedMockState {
        caps: PlatformCapabilities,
        foreground_checks: Mutex<VecDeque<bool>>,
        target_elevated: bool,
        secure_input_enabled: bool,
        secure_input_checks: Mutex<VecDeque<bool>>,
        foreground_app: Option<String>,
        restore_calls: AtomicUsize,
        paste_calls: AtomicUsize,
        ctrl_shift_paste_calls: AtomicUsize,
        events: Mutex<Vec<&'static str>>,
    }

    impl SharedMockState {
        fn new(caps: PlatformCapabilities, checks: impl IntoIterator<Item = bool>) -> Arc<Self> {
            Arc::new(Self {
                caps,
                foreground_checks: Mutex::new(checks.into_iter().collect()),
                target_elevated: false,
                secure_input_enabled: false,
                secure_input_checks: Mutex::new(VecDeque::new()),
                foreground_app: None,
                restore_calls: AtomicUsize::new(0),
                paste_calls: AtomicUsize::new(0),
                ctrl_shift_paste_calls: AtomicUsize::new(0),
                events: Mutex::new(Vec::new()),
            })
        }
    }

    struct MockAll(Arc<SharedMockState>);

    impl WindowFrameBackend for MockAll {
        fn remember_main_window(&self) {}
        fn reset_main_window(&self) {}
        fn set_main_window_topmost(&self, _: bool) {}
        fn set_main_window_capture_protection(&self, _: bool) -> bool {
            false
        }
        fn bring_main_window_to_front(&self, _: bool) {}
        fn configure_custom_shadow_window(&self, _: i32, _: i32) {}
        fn configure_pin_sticker_window(&self) {}
        fn begin_native_window_drag(&self) {}
        fn begin_native_window_resize(&self, _: WindowResizeEdge) {}
        fn main_window_visual_rect(&self) -> Option<ScreenRect> {
            None
        }
        fn move_main_window_visual_to(&self, _: i32, _: i32) -> bool {
            false
        }
        fn apply_main_window_visual_bounds(
            &self,
            _: i32,
            _: i32,
            _: i32,
            _: i32,
            _: Option<bool>,
        ) -> bool {
            false
        }
        fn predict_clamped_visual_origin(
            &self,
            _: i32,
            _: i32,
            _: Option<ScreenPoint>,
            _: i32,
        ) -> Option<ScreenPoint> {
            None
        }
        fn resize_main_window_clamped(
            &self,
            _: i32,
            _: i32,
            _: Option<ScreenPoint>,
            _: i32,
        ) -> Option<ScreenPoint> {
            None
        }
        fn flush_main_window_paint(&self) {}
        fn begin_atomic_window_transition(&self, _: i32, _: i32, _: i32, _: i32, _: bool) -> bool {
            false
        }
        fn finish_atomic_window_transition(&self, _: bool) {}
    }

    impl WindowFocusBackend for MockAll {
        fn query_active_window_info(&self) -> ActiveWindowInfo {
            ActiveWindowInfo {
                app_name: self.0.foreground_app.clone(),
                app_id: None,
                window_title: None,
            }
        }
        fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
            None
        }
        fn restore_foreground_window(&self, _: ForegroundWindowToken) -> Result<(), PlatformError> {
            self.0.restore_calls.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut ev) = self.0.events.lock() {
                ev.push("restore");
            }
            Ok(())
        }
        fn is_foreground_window(&self, _: ForegroundWindowToken) -> bool {
            self.0
                .foreground_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(false)
        }
        fn is_foreground_target_elevated(&self, _: ForegroundWindowToken) -> bool {
            self.0.target_elevated
        }
        fn is_own_process_foreground(&self) -> bool {
            false
        }
        fn list_running_desktop_apps(&self) -> Vec<String> {
            Vec::new()
        }
        fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
            None
        }
        fn register_hover_preview_window(&self) {}
        fn reset_hover_preview_window(&self) {}
        fn register_tray_popup_window(&self) {}
        fn reset_tray_popup_window(&self) {}
        fn configure_transient_popup_window(&self, _: i32, _: i32, _: i32, _: i32, _: i32) {}
        fn position_hover_preview_popup(&self, _: HoverPopupPlacement) -> bool {
            false
        }
        fn hide_hover_preview_popup(&self) {}
        fn activate_hover_preview_popup(&self) {}
        fn restore_main_window_focus_from_hover_preview(&self) {}
        fn is_cursor_over_main_window(&self) -> Option<bool> {
            None
        }
        fn is_cursor_over_hover_preview(&self) -> Option<bool> {
            None
        }
    }

    impl DisplayBackend for MockAll {
        fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
            None
        }
        fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
            None
        }
        fn monitor_work_area_at(&self, _: i32, _: i32) -> Option<ScreenRect> {
            None
        }
        fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
            Vec::new()
        }
    }

    impl ClipboardBackend for MockAll {
        fn detect_watch_mode(&self) -> ClipboardWatchMode {
            self.0.caps.clipboard_watch_mode
        }
        fn sequence_number(&self) -> Option<u64> {
            None
        }
        fn has_confidential_marker(&self) -> bool {
            false
        }
        fn native_png_format_name(&self) -> &'static str {
            "PNG"
        }
        fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
            Ok(None)
        }
        fn write_payload(
            &self,
            _: &ClipboardPayload,
            _: &SelfWriteSuppressor,
        ) -> Result<(), PlatformError> {
            Ok(())
        }
        fn clear(&self, _: &SelfWriteSuppressor) -> Result<(), PlatformError> {
            Ok(())
        }
        fn start_watcher(
            &self,
            _: CaptureGate,
            _: SelfWriteSuppressor,
            _: ForegroundWindowProbe,
            _: ClipboardEventHandler,
        ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
            Err(PlatformError::Unsupported("mock".to_owned()))
        }
    }

    impl InputBackend for MockAll {
        fn is_hotkey_modifier_held(&self, _: &str) -> bool {
            false
        }
        fn is_hotkey_main_key_held(&self, _: &str) -> bool {
            false
        }
        fn are_any_modifiers_held(&self) -> bool {
            false
        }
        fn is_left_mouse_button_down(&self) -> bool {
            false
        }
        fn is_any_mouse_button_down(&self) -> bool {
            false
        }
        fn is_accessibility_trusted(&self) -> bool {
            self.0.caps.accessibility_granted
        }
        fn send_native_paste_with_shortcut(
            &self,
            shortcut: PasteShortcut,
        ) -> Option<Result<(), PlatformError>> {
            match shortcut {
                PasteShortcut::PrimaryV => {
                    self.0.paste_calls.fetch_add(1, Ordering::AcqRel);
                    if let Ok(mut ev) = self.0.events.lock() {
                        ev.push("paste");
                    }
                }
                PasteShortcut::CtrlShiftV => {
                    self.0.ctrl_shift_paste_calls.fetch_add(1, Ordering::AcqRel);
                }
            }
            Some(Ok(()))
        }
        fn send_native_key_tap(&self, _: SimulatedKey) -> Option<Result<(), PlatformError>> {
            Some(Ok(()))
        }
        fn register_hotkeys(
            &self,
            _: &str,
            _: &str,
            _: &str,
            _: Option<HotkeyEventKind>,
            _: HotkeyRegistrationIssueCallback,
        ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
            Err(PlatformError::Unsupported("mock".to_owned()))
        }
    }

    impl DragBackend for MockAll {
        fn start_native_drag(&self, _: &NativeDragData) -> NativeDragOutcome {
            NativeDragOutcome::Unsupported
        }
    }

    impl DesktopBackend for MockAll {
        fn try_acquire_single_instance(&self) -> Option<Box<dyn Send>> {
            None
        }
        fn sync_launch_at_startup(&self, _: bool) -> Result<(), PlatformError> {
            Ok(())
        }
        fn create_tray(
            &self,
            _: &NativeTrayLabels,
        ) -> Result<Box<dyn TrayController>, PlatformError> {
            Err(PlatformError::Unsupported("mock".to_owned()))
        }
    }

    impl SystemBackend for MockAll {
        fn detect_capabilities(&self) -> PlatformCapabilities {
            self.0.caps.clone()
        }
        fn is_secure_event_input_enabled(&self) -> bool {
            if let Ok(mut ev) = self.0.events.lock() {
                ev.push("secure_check");
            }
            self.0
                .secure_input_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(self.0.secure_input_enabled)
        }
        fn local_utc_offset_seconds(&self) -> i32 {
            0
        }
        fn trim_process_working_set(&self) {}
        fn show_native_confirm_dialog(&self, _: &str, _: &str, _: &str) -> io::Result<bool> {
            Ok(false)
        }
        fn open_external_url(&self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn reveal_file_in_os(&self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    fn make_bundle(state: Arc<SharedMockState>) -> PlatformBundle {
        let m = Arc::new(MockAll(state));
        PlatformBundle {
            window_frame: m.clone(),
            window_focus: m.clone(),
            display: m.clone(),
            clipboard: m.clone(),
            input: m.clone(),
            drag: m.clone(),
            desktop: m.clone(),
            system: m,
            suppressor: SelfWriteSuppressor::new(),
        }
    }

    fn fast_timing() -> PasteTiming {
        PasteTiming {
            focus_max_wait: Duration::from_millis(20),
            focus_poll_interval: Duration::from_millis(1),
            focus_settle_delay: Duration::from_millis(0),
            secure_input_grace_wait: Duration::from_millis(12),
            secure_input_poll_interval: Duration::from_millis(1),
            modifier_max_wait: Duration::from_millis(20),
            modifier_poll_interval: Duration::from_millis(1),
        }
    }

    #[test]
    fn restore_and_paste_blocks_elevated_uac_and_routes_terminals_to_ctrl_shift_v() {
        let mut elevated_state =
            SharedMockState::new(PlatformCapabilities::windows_desktop(), [true, true, true]);
        if let Some(mut_ref) = Arc::get_mut(&mut elevated_state) {
            mut_ref.target_elevated = true;
        }
        let elevated_bundle = make_bundle(Arc::clone(&elevated_state));
        assert_eq!(
            elevated_bundle.restore_and_paste_with_timing(
                ForegroundWindowToken(77),
                fast_timing(),
                || false,
            ),
            Err(PlatformError::ElevatedTargetBlocked)
        );
        assert_eq!(elevated_state.paste_calls.load(Ordering::Acquire), 0);

        let mut term_state =
            SharedMockState::new(PlatformCapabilities::linux_x11(), [true, true, true]);
        if let Some(mut_ref) = Arc::get_mut(&mut term_state) {
            mut_ref.foreground_app = Some("Alacritty".to_owned());
        }
        let term_bundle = make_bundle(Arc::clone(&term_state));
        assert!(
            term_bundle
                .restore_and_paste_with_timing(ForegroundWindowToken(10), fast_timing(), || false)
                .is_ok()
        );
        assert_eq!(term_state.ctrl_shift_paste_calls.load(Ordering::Acquire), 1);
        assert_eq!(term_state.paste_calls.load(Ordering::Acquire), 0);
    }

    #[test]
    fn restore_and_paste_handles_secure_input_grace_missing_ax_and_modifier_switch() {
        let mut grace_state =
            SharedMockState::new(PlatformCapabilities::macos_cocoa(true), [true, true, true]);
        if let Some(mut_ref) = Arc::get_mut(&mut grace_state) {
            mut_ref.secure_input_checks = Mutex::new(VecDeque::from([true, true, false, false]));
        }
        let grace_bundle = make_bundle(Arc::clone(&grace_state));
        assert!(
            grace_bundle
                .restore_and_paste_with_timing(ForegroundWindowToken(88), fast_timing(), || false)
                .is_ok()
        );
        assert_eq!(grace_state.restore_calls.load(Ordering::Acquire), 1);
        assert_eq!(grace_state.paste_calls.load(Ordering::Acquire), 1);
        let events = grace_state
            .events
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(events.first().copied(), Some("restore"));

        let no_ax_state =
            SharedMockState::new(PlatformCapabilities::macos_cocoa(false), [true, true, true]);
        let no_ax_bundle = make_bundle(Arc::clone(&no_ax_state));
        assert_eq!(
            no_ax_bundle.restore_and_paste_with_timing(
                ForegroundWindowToken(89),
                fast_timing(),
                || false,
            ),
            Err(PlatformError::AccessibilityPermissionDenied)
        );

        let switched_state =
            SharedMockState::new(PlatformCapabilities::macos_cocoa(true), [true, true, false]);
        let switched_bundle = make_bundle(Arc::clone(&switched_state));
        let mut polls = 0_u8;
        assert!(matches!(
            switched_bundle.restore_and_paste_with_timing(
                ForegroundWindowToken(90),
                fast_timing(),
                || {
                    polls += 1;
                    polls <= 2
                },
            ),
            Err(PlatformError::Window(_))
        ));
        assert_eq!(switched_state.paste_calls.load(Ordering::Acquire), 0);

        let mut wayland_caps = PlatformCapabilities::linux_wayland(
            false,
            ClipboardWatchMode::WaylandDataControlPolling,
        );
        wayland_caps.auto_paste = true;
        let wayland_state = SharedMockState::new(wayland_caps, []);
        let wayland_bundle = make_bundle(Arc::clone(&wayland_state));
        assert!(
            wayland_bundle
                .verify_and_paste_with_timing(ForegroundWindowToken(91), fast_timing(), || false)
                .is_ok()
        );
    }
}
