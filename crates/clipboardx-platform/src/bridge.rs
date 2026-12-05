#![forbid(unsafe_code)]

use std::thread;
use std::time::{Duration, Instant};

use clipboardx_model::{
    ClipboardPayload, ForegroundWindowToken, OsKind, PlatformBridge, PlatformCapabilities,
    PlatformError, SimulatedKey,
};
use clipboardx_platform_shared::{PasteShortcut, preferred_paste_shortcut_for_app};

use crate::clipboard::{
    clear_clipboard_with_suppressor, read_payload_snapshot, write_clipboard_payload,
};
use crate::privacy::SelfWriteSuppressor;

const FOCUS_VERIFY_MAX_WAIT: Duration = Duration::from_millis(180);
const FOCUS_VERIFY_POLL_INTERVAL: Duration = Duration::from_millis(15);
const FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(25);
const SECURE_INPUT_GRACE_WAIT: Duration = Duration::from_millis(60);
const SECURE_INPUT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MODIFIER_RELEASE_MAX_WAIT: Duration = Duration::from_millis(220);
const MODIFIER_RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(8);

#[derive(Debug, Clone, Copy)]
struct PasteTiming {
    focus_max_wait: Duration,
    focus_poll_interval: Duration,
    focus_settle_delay: Duration,
    secure_input_grace_wait: Duration,
    secure_input_poll_interval: Duration,
    modifier_max_wait: Duration,
    modifier_poll_interval: Duration,
}

impl PasteTiming {
    const DEFAULT: Self = Self {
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

/// Polls `is_secure_event_input_enabled` briefly after focus returns so transient cross-process
/// Secure Event Input release on macOS does not falsely abort automatic paste.
fn wait_for_secure_input_clear(
    platform: &dyn PlatformBridge,
    max_wait: Duration,
    poll_interval: Duration,
) -> bool {
    if !platform.is_secure_event_input_enabled() {
        return true;
    }
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !poll_interval.is_zero() {
            thread::sleep(poll_interval);
        }
        if !platform.is_secure_event_input_enabled() {
            return true;
        }
    }
    false
}

/// Production desktop implementation of `clipboardx_model::PlatformBridge`.
///
/// Pure-safe facade backed by the target-gated OS backend crate (`WindowsBackend`, `MacOsBackend`,
/// or `LinuxBackend`) with zero `enigo` dependency.
#[derive(Clone)]
pub struct DesktopPlatformBridge {
    suppressor: SelfWriteSuppressor,
}

impl DesktopPlatformBridge {
    pub fn new(suppressor: SelfWriteSuppressor) -> Self {
        Self { suppressor }
    }

    pub fn suppressor(&self) -> &SelfWriteSuppressor {
        &self.suppressor
    }

    /// Restores focus to `target`, verifies that `target` genuinely became the active foreground
    /// window (when supported by `capabilities().foreground_window_capture`), aborts safely when
    /// `target` belongs to a higher-privilege UAC-elevated process, and only then dispatches the
    /// native paste shortcut.
    pub fn restore_and_paste(&self, target: ForegroundWindowToken) -> Result<(), PlatformError> {
        restore_and_paste_with_timing(
            self,
            target,
            PasteTiming::DEFAULT,
            crate::are_any_modifiers_held,
        )
    }

    /// Stage-2 paste pipeline invoked after the UI thread has hidden the panel and restored
    /// focus to `target`: verifies target activation, waits briefly for transient Secure Event
    /// Input release, waits for held modifiers to release, re-verifies foreground ownership, and
    /// dispatches the native paste shortcut.
    pub fn verify_and_paste(&self, target: ForegroundWindowToken) -> Result<(), PlatformError> {
        verify_and_paste_with_timing(
            self,
            target,
            PasteTiming::DEFAULT,
            crate::are_any_modifiers_held,
        )
    }

    fn simulate_paste_with_shortcut(&self, shortcut: PasteShortcut) -> Result<(), PlatformError> {
        if self.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }

        // Wait up to 220ms for any held physical shortcut modifiers (Alt / Shift / Win / Cmd)
        // to release so synthetic paste chords never collide into an unintended shortcut.
        wait_for_modifiers_release(
            crate::are_any_modifiers_held,
            MODIFIER_RELEASE_MAX_WAIT,
            MODIFIER_RELEASE_POLL_INTERVAL,
        );

        if self.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }

        match crate::send_native_paste_with_shortcut(shortcut) {
            Some(res) => res,
            None => Err(PlatformError::Unsupported(
                "native OS paste backend unavailable".to_owned(),
            )),
        }
    }
}

pub(crate) fn simulate_paste_for_foreground(
    platform: &dyn PlatformBridge,
    os: OsKind,
) -> Result<(), PlatformError> {
    let shortcut = platform
        .foreground_app_name()
        .map(|app| preferred_paste_shortcut_for_app(os, &app))
        .unwrap_or(PasteShortcut::PrimaryV);
    match shortcut {
        PasteShortcut::PrimaryV => platform.simulate_paste(),
        PasteShortcut::CtrlShiftV => platform.simulate_paste_ctrl_shift_v(),
    }
}

fn restore_and_paste_with_timing(
    platform: &dyn PlatformBridge,
    target: ForegroundWindowToken,
    timing: PasteTiming,
    modifiers_held: impl FnMut() -> bool,
) -> Result<(), PlatformError> {
    let caps = platform.capabilities();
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

    // Always restore focus to the target application before checking Secure Event Input so the
    // user returns to the target input box even if Secure Event Input remains enabled (allowing
    // immediate manual Cmd+V), and so transient secure input clears once focus returns.
    platform.restore_foreground_window(target)?;
    verify_and_paste_with_timing(platform, target, timing, modifiers_held)
}

fn verify_and_paste_with_timing(
    platform: &dyn PlatformBridge,
    target: ForegroundWindowToken,
    timing: PasteTiming,
    modifiers_held: impl FnMut() -> bool,
) -> Result<(), PlatformError> {
    let caps = platform.capabilities();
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
        platform,
        target,
        timing.focus_max_wait,
        timing.focus_poll_interval,
        timing.focus_settle_delay,
    )?;

    if !wait_for_secure_input_clear(
        platform,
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

    if caps.foreground_window_capture && !platform.is_foreground_window(target) {
        tracing::warn!(
            target_token = target.0,
            "foreground window changed while waiting for modifiers to release; aborting paste"
        );
        return Err(PlatformError::Window(
            "target foreground window changed before paste".to_owned(),
        ));
    }

    if platform.is_secure_event_input_enabled() {
        tracing::warn!(
            target_token = target.0,
            "OS Secure Event Input became enabled before simulated paste; aborting paste"
        );
        return Err(PlatformError::SecureInputBlocked);
    }

    simulate_paste_for_foreground(platform, caps.os_kind())
}

/// Restores focus to `target` and verifies that `target` is genuinely the active OS foreground
/// window before allowing synthetic keystrokes to be emitted.
pub fn restore_and_verify_foreground(
    platform: &dyn PlatformBridge,
    target: ForegroundWindowToken,
    max_wait: Duration,
    poll_interval: Duration,
    settle_delay: Duration,
) -> Result<(), PlatformError> {
    platform.restore_foreground_window(target)?;
    verify_foreground_active(platform, target, max_wait, poll_interval, settle_delay)
}

fn verify_foreground_active(
    platform: &dyn PlatformBridge,
    target: ForegroundWindowToken,
    max_wait: Duration,
    poll_interval: Duration,
    settle_delay: Duration,
) -> Result<(), PlatformError> {
    let caps = platform.capabilities();
    if caps.foreground_window_capture {
        let deadline = Instant::now() + max_wait;
        let mut active = platform.is_foreground_window(target);
        while !active && Instant::now() < deadline {
            if !poll_interval.is_zero() {
                thread::sleep(poll_interval);
            }
            active = platform.is_foreground_window(target);
        }
        if !active {
            tracing::warn!(
                target_token = target.0,
                "target foreground window did not become active after restore; aborting simulated input"
            );
            return Err(PlatformError::Window(
                "target foreground window did not become active".to_owned(),
            ));
        }

        if !settle_delay.is_zero() {
            thread::sleep(settle_delay);
        }

        if !platform.is_foreground_window(target) {
            tracing::warn!(
                target_token = target.0,
                "foreground window changed before synthetic input; aborting paste"
            );
            return Err(PlatformError::Window(
                "target foreground window changed before paste".to_owned(),
            ));
        }
    } else if !settle_delay.is_zero() {
        thread::sleep(settle_delay);
    }

    if platform.is_foreground_target_elevated(target) {
        tracing::warn!(
            target_token = target.0,
            "target foreground window is elevated (UAC); aborting simulated input"
        );
        return Err(PlatformError::ElevatedTargetBlocked);
    }

    Ok(())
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

impl PlatformBridge for DesktopPlatformBridge {
    fn read_clipboard_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        read_payload_snapshot()
    }

    fn write_clipboard(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        write_clipboard_payload(payload, &self.suppressor)
    }

    fn clear_clipboard(&self) -> Result<(), PlatformError> {
        clear_clipboard_with_suppressor(&self.suppressor)
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        crate::capture_foreground_window()
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        crate::restore_foreground_window(token)
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        crate::is_foreground_window(token)
    }

    fn is_foreground_target_elevated(&self, token: ForegroundWindowToken) -> bool {
        crate::is_foreground_target_elevated(token)
    }

    fn is_secure_event_input_enabled(&self) -> bool {
        crate::is_secure_event_input_enabled()
    }

    fn foreground_app_name(&self) -> Option<String> {
        let info = crate::foreground_window_info();
        info.app_name.or(info.app_id)
    }

    fn simulate_paste(&self) -> Result<(), PlatformError> {
        self.simulate_paste_with_shortcut(PasteShortcut::PrimaryV)
    }

    fn simulate_paste_ctrl_shift_v(&self) -> Result<(), PlatformError> {
        self.simulate_paste_with_shortcut(PasteShortcut::CtrlShiftV)
    }

    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError> {
        if self.is_secure_event_input_enabled() {
            return Err(PlatformError::SecureInputBlocked);
        }
        let caps = self.capabilities();
        if !caps.accessibility_granted {
            return Err(PlatformError::AccessibilityPermissionDenied);
        }
        if !caps.auto_paste {
            return Err(auto_paste_unavailable_error(&caps));
        }

        match crate::send_native_key_tap(key) {
            Some(res) => res,
            None => Err(PlatformError::Unsupported(
                "native OS key-tap backend unavailable".to_owned(),
            )),
        }
    }

    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        crate::is_hotkey_modifier_held(hotkey_spec)
    }

    fn capabilities(&self) -> PlatformCapabilities {
        crate::detect_capabilities()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use clipboardx_model::ClipboardWatchMode;

    use super::*;

    struct MockBridge {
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

    impl MockBridge {
        fn new(caps: PlatformCapabilities, checks: impl IntoIterator<Item = bool>) -> Self {
            Self {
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
            }
        }

        fn with_elevated_target(mut self, elevated: bool) -> Self {
            self.target_elevated = elevated;
            self
        }

        fn with_secure_input(mut self, enabled: bool) -> Self {
            self.secure_input_enabled = enabled;
            self
        }

        fn with_secure_input_sequence(mut self, seq: impl IntoIterator<Item = bool>) -> Self {
            self.secure_input_checks = Mutex::new(seq.into_iter().collect());
            self
        }

        fn with_foreground_app(mut self, app_name: impl Into<String>) -> Self {
            self.foreground_app = Some(app_name.into());
            self
        }

        fn restore_call_count(&self) -> usize {
            self.restore_calls.load(Ordering::Acquire)
        }

        fn paste_call_count(&self) -> usize {
            self.paste_calls.load(Ordering::Acquire)
        }

        fn ctrl_shift_paste_call_count(&self) -> usize {
            self.ctrl_shift_paste_calls.load(Ordering::Acquire)
        }

        fn recorded_events(&self) -> Vec<&'static str> {
            self.events.lock().map(|g| g.clone()).unwrap_or_default()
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

    impl PlatformBridge for MockBridge {
        fn read_clipboard_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
            Ok(None)
        }
        fn write_clipboard(&self, _: &ClipboardPayload) -> Result<(), PlatformError> {
            Ok(())
        }
        fn clear_clipboard(&self) -> Result<(), PlatformError> {
            Ok(())
        }
        fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
            None
        }
        fn restore_foreground_window(&self, _: ForegroundWindowToken) -> Result<(), PlatformError> {
            self.restore_calls.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut ev) = self.events.lock() {
                ev.push("restore");
            }
            Ok(())
        }
        fn is_foreground_window(&self, _: ForegroundWindowToken) -> bool {
            self.foreground_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(false)
        }
        fn is_foreground_target_elevated(&self, _: ForegroundWindowToken) -> bool {
            self.target_elevated
        }
        fn is_secure_event_input_enabled(&self) -> bool {
            if let Ok(mut ev) = self.events.lock() {
                ev.push("secure_check");
            }
            self.secure_input_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(self.secure_input_enabled)
        }
        fn foreground_app_name(&self) -> Option<String> {
            self.foreground_app.clone()
        }
        fn simulate_paste(&self) -> Result<(), PlatformError> {
            self.paste_calls.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut ev) = self.events.lock() {
                ev.push("paste");
            }
            Ok(())
        }
        fn simulate_paste_ctrl_shift_v(&self) -> Result<(), PlatformError> {
            self.ctrl_shift_paste_calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn simulate_key_tap(&self, _: SimulatedKey) -> Result<(), PlatformError> {
            Ok(())
        }
        fn is_hotkey_modifier_held(&self, _: &str) -> bool {
            false
        }
        fn capabilities(&self) -> PlatformCapabilities {
            self.caps.clone()
        }
    }

    #[test]
    fn restore_and_verify_succeeds_after_brief_poll_and_final_check() {
        let bridge = MockBridge::new(
            PlatformCapabilities::windows_desktop(),
            [false, false, true, true],
        );
        let res = restore_and_verify_foreground(
            &bridge,
            ForegroundWindowToken(42),
            Duration::from_millis(80),
            Duration::from_millis(1),
            Duration::from_millis(1),
        );
        assert!(res.is_ok());
    }

    #[test]
    fn restore_and_verify_aborts_if_user_switches_window_before_paste() {
        // First check activates, second (post-settle) check detects user switched away.
        let switched_late = MockBridge::new(PlatformCapabilities::windows_desktop(), [true, false]);
        let res = restore_and_verify_foreground(
            &switched_late,
            ForegroundWindowToken(42),
            Duration::from_millis(30),
            Duration::from_millis(1),
            Duration::from_millis(1),
        );
        assert!(matches!(res, Err(PlatformError::Window(_))));

        // Never activates within timeout -> also aborts cleanly.
        let never_active = MockBridge::new(PlatformCapabilities::windows_desktop(), [false, false]);
        let res2 = restore_and_verify_foreground(
            &never_active,
            ForegroundWindowToken(42),
            Duration::from_millis(10),
            Duration::from_millis(1),
            Duration::from_millis(0),
        );
        assert!(matches!(res2, Err(PlatformError::Window(_))));
    }

    #[test]
    fn restore_and_verify_skips_token_polling_when_session_lacks_foreground_capture() {
        let mut caps = PlatformCapabilities::linux_wayland(
            false,
            ClipboardWatchMode::WaylandDataControlPolling,
        );
        caps.auto_paste = true;
        let bridge = MockBridge::new(caps, []);
        let res = restore_and_verify_foreground(
            &bridge,
            ForegroundWindowToken(42),
            Duration::from_millis(10),
            Duration::from_millis(1),
            Duration::from_millis(0),
        );
        assert!(res.is_ok());
    }

    #[test]
    fn restore_and_paste_blocks_elevated_uac_target_without_simulating_paste() {
        let elevated = MockBridge::new(PlatformCapabilities::windows_desktop(), [true, true, true])
            .with_elevated_target(true);
        let err = restore_and_paste_with_timing(
            &elevated,
            ForegroundWindowToken(77),
            fast_timing(),
            || false,
        );
        assert!(matches!(err, Err(PlatformError::ElevatedTargetBlocked)));
        assert_eq!(elevated.paste_call_count(), 0);
        assert_eq!(
            PlatformError::ElevatedTargetBlocked.to_string(),
            "target window is elevated (UAC); copied to clipboard without simulated paste"
        );

        let normal = MockBridge::new(PlatformCapabilities::windows_desktop(), [true, true, true])
            .with_elevated_target(false);
        let ok = restore_and_paste_with_timing(
            &normal,
            ForegroundWindowToken(78),
            fast_timing(),
            || false,
        );
        assert!(ok.is_ok());
        assert_eq!(normal.paste_call_count(), 1);
    }

    #[test]
    fn restore_and_paste_dispatches_ctrl_shift_v_for_linux_and_windows_terminals_only() {
        let linux_term = MockBridge::new(PlatformCapabilities::linux_x11(), [true, true, true])
            .with_foreground_app("Alacritty");
        assert!(
            restore_and_paste_with_timing(
                &linux_term,
                ForegroundWindowToken(10),
                fast_timing(),
                || false,
            )
            .is_ok()
        );
        assert_eq!(linux_term.ctrl_shift_paste_call_count(), 1);
        assert_eq!(linux_term.paste_call_count(), 0);

        let win_wezterm =
            MockBridge::new(PlatformCapabilities::windows_desktop(), [true, true, true])
                .with_foreground_app("wezterm-gui.exe");
        assert!(
            restore_and_paste_with_timing(
                &win_wezterm,
                ForegroundWindowToken(11),
                fast_timing(),
                || false,
            )
            .is_ok()
        );
        assert_eq!(win_wezterm.ctrl_shift_paste_call_count(), 1);
        assert_eq!(win_wezterm.paste_call_count(), 0);

        // Windows Terminal, VS Code, and macOS terminals stay on PrimaryV (Ctrl+V / Cmd+V).
        let win_wt = MockBridge::new(PlatformCapabilities::windows_desktop(), [true, true, true])
            .with_foreground_app("WindowsTerminal.exe");
        assert!(
            restore_and_paste_with_timing(
                &win_wt,
                ForegroundWindowToken(12),
                fast_timing(),
                || false,
            )
            .is_ok()
        );
        assert_eq!(win_wt.paste_call_count(), 1);
        assert_eq!(win_wt.ctrl_shift_paste_call_count(), 0);

        let mac_kitty =
            MockBridge::new(PlatformCapabilities::macos_cocoa(true), [true, true, true])
                .with_foreground_app("kitty");
        assert!(
            restore_and_paste_with_timing(
                &mac_kitty,
                ForegroundWindowToken(13),
                fast_timing(),
                || false,
            )
            .is_ok()
        );
        assert_eq!(mac_kitty.paste_call_count(), 1);
        assert_eq!(mac_kitty.ctrl_shift_paste_call_count(), 0);
    }

    #[test]
    fn restore_and_paste_restores_focus_before_checking_secure_input_and_blocks_missing_ax() {
        // Even when Secure Event Input stays enabled, focus MUST be restored to the target app
        // first so the user can manually Cmd+V without switching windows back.
        let secure_input =
            MockBridge::new(PlatformCapabilities::macos_cocoa(true), [true, true, true])
                .with_secure_input(true);
        let err_secure = restore_and_paste_with_timing(
            &secure_input,
            ForegroundWindowToken(88),
            fast_timing(),
            || false,
        );
        assert!(matches!(err_secure, Err(PlatformError::SecureInputBlocked)));
        assert_eq!(secure_input.restore_call_count(), 1);
        assert_eq!(secure_input.paste_call_count(), 0);
        let events = secure_input.recorded_events();
        assert_eq!(events.first().copied(), Some("restore"));
        assert!(events.len() >= 2 && events[1..].iter().all(|&e| e == "secure_check"));

        // When Secure Event Input clears transiently within the short post-restore grace window,
        // automatic paste succeeds without forcing the user to paste manually.
        let cleared_within_grace =
            MockBridge::new(PlatformCapabilities::macos_cocoa(true), [true, true, true])
                .with_secure_input_sequence([true, true, false, false]);
        let ok = restore_and_paste_with_timing(
            &cleared_within_grace,
            ForegroundWindowToken(880),
            fast_timing(),
            || false,
        );
        assert!(ok.is_ok());
        assert_eq!(cleared_within_grace.restore_call_count(), 1);
        assert_eq!(cleared_within_grace.paste_call_count(), 1);
        assert_eq!(
            cleared_within_grace.recorded_events(),
            vec![
                "restore",
                "secure_check",
                "secure_check",
                "secure_check",
                "secure_check",
                "paste"
            ]
        );

        // Stage-2 `verify_and_paste_with_timing` skips duplicate focus restore when the UI thread
        // already restored focus after hiding the panel.
        let stage2 = MockBridge::new(PlatformCapabilities::macos_cocoa(true), [true, true, true])
            .with_secure_input_sequence([true, false, false]);
        let ok_stage2 = verify_and_paste_with_timing(
            &stage2,
            ForegroundWindowToken(881),
            fast_timing(),
            || false,
        );
        assert!(ok_stage2.is_ok());
        assert_eq!(stage2.restore_call_count(), 0);
        assert_eq!(stage2.paste_call_count(), 1);

        let no_ax = MockBridge::new(PlatformCapabilities::macos_cocoa(false), [true, true, true]);
        let err_ax =
            restore_and_paste_with_timing(&no_ax, ForegroundWindowToken(89), fast_timing(), || {
                false
            });
        assert!(matches!(
            err_ax,
            Err(PlatformError::AccessibilityPermissionDenied)
        ));
        assert_eq!(no_ax.paste_call_count(), 0);
    }

    #[test]
    fn restore_and_paste_aborts_if_foreground_changes_while_waiting_for_modifiers() {
        // Focus restore and settle checks succeed (`true, true`), then the user switches apps
        // while holding/releasing modifiers so the pre-paste check returns `false`.
        let switched_during_wait =
            MockBridge::new(PlatformCapabilities::macos_cocoa(true), [true, true, false]);
        let mut modifier_polls = 0_u8;
        let err = restore_and_paste_with_timing(
            &switched_during_wait,
            ForegroundWindowToken(90),
            fast_timing(),
            || {
                modifier_polls += 1;
                modifier_polls <= 2
            },
        );
        assert!(matches!(err, Err(PlatformError::Window(_))));
        assert_eq!(switched_during_wait.restore_call_count(), 1);
        assert_eq!(switched_during_wait.paste_call_count(), 0);
        assert!(modifier_polls >= 3);
    }
}
