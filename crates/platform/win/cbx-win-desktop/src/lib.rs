#![allow(unsafe_code)]

//! Windows desktop shell integration: SID/session-isolated Win32 named single-instance mutex
//! (with file-lock fallback), registry launch-at-startup synchronization, and custom-menu tray icon.

#[cfg(target_os = "windows")]
use cbx_model::OsKind;
use cbx_model::{NativeTrayLabels, PlatformError};
#[cfg(target_os = "windows")]
use cbx_plat_desktop::sync_launch_at_startup_for_os;
use cbx_plat_desktop::{DesktopBackend, TrayController};

/// Windows native implementation of [`DesktopBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinDesktopBackend;

impl WinDesktopBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Formats a sanitized user/SID tag into a session-local Win32 named mutex identifier.
#[cfg(any(target_os = "windows", test))]
fn build_single_instance_mutex_name(raw_identity: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let trimmed = raw_identity.trim();
    let mut tag = String::with_capacity(48);
    for &b in trimmed.as_bytes() {
        if tag.len() >= 64 {
            break;
        }
        if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
            tag.push(char::from(b));
        } else {
            tag.push('_');
            tag.push(char::from(HEX[(b >> 4) as usize]));
            tag.push(char::from(HEX[(b & 0x0F) as usize]));
        }
    }
    if tag.is_empty() {
        tag.push_str("default");
    }
    format!("Local\\ClipboardX_SingleInstance_{tag}")
}

/// Parses a binary Windows `SID` slice (`Revision == 1`) into canonical `S-1-...` text.
#[cfg(any(target_os = "windows", test))]
fn format_binary_sid(sid_bytes: &[u8]) -> Option<String> {
    if sid_bytes.len() < 8 {
        return None;
    }
    let revision = sid_bytes[0];
    let sub_count = sid_bytes[1] as usize;
    if revision != 1 || sub_count > 15 {
        return None;
    }
    let needed = 8 + sub_count * 4;
    if sid_bytes.len() < needed {
        return None;
    }
    let authority = ((u64::from(sid_bytes[2])) << 40)
        | ((u64::from(sid_bytes[3])) << 32)
        | ((u64::from(sid_bytes[4])) << 24)
        | ((u64::from(sid_bytes[5])) << 16)
        | ((u64::from(sid_bytes[6])) << 8)
        | u64::from(sid_bytes[7]);

    let mut out = format!("S-1-{authority}");
    let (subs, _) = sid_bytes[8..needed].as_chunks::<4>();
    for chunk in subs {
        let sub = u32::from_le_bytes(*chunk);
        out.push('-');
        out.push_str(&sub.to_string());
    }
    Some(out)
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::sync::atomic::{AtomicBool, Ordering};

    use cbx_model::{NativeTrayLabels, PlatformError, TrayAction};
    use cbx_plat_desktop::{
        BRAND_TRAY_ICON_PNG, FileSingleInstanceLock, TRAY_APP_TITLE, TRAY_ICON_ID,
        TrayCallbackDispatchSlot, TrayController,
    };
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_QUERY, TokenUser};
    use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess, OpenProcessToken};
    use windows::core::PCWSTR;

    use super::{build_single_instance_mutex_name, format_binary_sid};

    static TRAY_DISPATCH_SLOT: TrayCallbackDispatchSlot = TrayCallbackDispatchSlot::new();

    #[derive(Debug)]
    pub(super) struct WinNamedMutexGuard(isize);

    impl Drop for WinNamedMutexGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                // SAFETY: `self.0` is an owned mutex `HANDLE` returned by `CreateMutexW`.
                unsafe {
                    let _ = CloseHandle(HANDLE(self.0 as *mut core::ffi::c_void));
                }
                self.0 = 0;
            }
        }
    }

    pub(super) enum NamedMutexOutcome {
        Acquired(WinNamedMutexGuard),
        AlreadyRunning,
        Failed,
    }

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&u| u != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    fn query_current_user_sid_string() -> Option<String> {
        let mut raw_token = HANDLE::default();
        // SAFETY: `GetCurrentProcess()` returns a pseudo-handle; `raw_token` is closed below.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token).is_err() }
            || raw_token.0.is_null()
        {
            return None;
        }

        let mut buf = [0u8; 128];
        let mut returned_len = 0u32;
        // SAFETY: `raw_token` is a valid `TOKEN_QUERY` handle and `buf` is a 128-byte stack buffer.
        let ok = unsafe {
            GetTokenInformation(
                raw_token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                buf.len() as u32,
                &mut returned_len,
            )
            .is_ok()
        };
        // SAFETY: Always close the opened process token handle.
        unsafe {
            let _ = CloseHandle(raw_token);
        }

        let used = returned_len as usize;
        let ptr_size = std::mem::size_of::<usize>();
        if !ok || used < ptr_size * 2 || used > buf.len() {
            return None;
        }
        let mut ptr_bytes = [0u8; std::mem::size_of::<usize>()];
        ptr_bytes.copy_from_slice(&buf[..ptr_size]);
        let sid_addr = usize::from_ne_bytes(ptr_bytes);
        let buf_addr = buf.as_ptr() as usize;
        if sid_addr < buf_addr || sid_addr >= buf_addr + used {
            return None;
        }
        let offset = sid_addr - buf_addr;
        format_binary_sid(&buf[offset..used])
    }

    fn current_user_mutex_name() -> String {
        if let Some(sid) = query_current_user_sid_string() {
            return build_single_instance_mutex_name(&sid);
        }
        let fallback_user = std::env::var("USERNAME").unwrap_or_else(|_| "user".to_owned());
        build_single_instance_mutex_name(&fallback_user)
    }

    pub(super) fn try_acquire_named_mutex(mutex_name: &str) -> NamedMutexOutcome {
        let wide = encode_utf16_nul(mutex_name);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 buffer alive across `CreateMutexW`;
        // `GetLastError` immediately checks whether another instance already owns the mutex.
        unsafe {
            let Ok(handle) = CreateMutexW(None, false, PCWSTR(wide.as_ptr())) else {
                return NamedMutexOutcome::Failed;
            };
            if handle.0.is_null() {
                return NamedMutexOutcome::Failed;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                NamedMutexOutcome::AlreadyRunning
            } else {
                NamedMutexOutcome::Acquired(WinNamedMutexGuard(handle.0 as isize))
            }
        }
    }

    pub(super) fn try_acquire_single_instance() -> Option<Box<dyn Send>> {
        let name = current_user_mutex_name();
        match try_acquire_named_mutex(&name) {
            NamedMutexOutcome::Acquired(guard) => Some(Box::new(guard)),
            NamedMutexOutcome::AlreadyRunning => None,
            NamedMutexOutcome::Failed => FileSingleInstanceLock::try_acquire_default()
                .map(|lock| Box::new(lock) as Box<dyn Send>),
        }
    }

    pub(super) fn map_tray_click_event(
        button: MouseButton,
        button_state: MouseButtonState,
        phys_x: f64,
        phys_y: f64,
    ) -> Option<TrayAction> {
        if button_state != MouseButtonState::Up {
            return None;
        }
        match button {
            MouseButton::Left => Some(TrayAction::ShowOrHide),
            MouseButton::Right => Some(TrayAction::OpenMenu {
                x: phys_x.round() as i32,
                y: phys_y.round() as i32,
            }),
            MouseButton::Middle => None,
        }
    }

    fn build_brand_tray_icon() -> Result<Icon, PlatformError> {
        let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG)
            .map_err(|err| PlatformError::Tray(format!("decode brand tray icon failed: {err}")))?
            .to_rgba8();
        let (width, height) = decoded.dimensions();
        Icon::from_rgba(decoded.into_raw(), width, height)
            .map_err(|err| PlatformError::Tray(format!("build tray icon pixels failed: {err}")))
    }

    struct WinTrayController {
        _tray: TrayIcon,
        owns_dispatch: AtomicBool,
    }

    impl WinTrayController {
        fn try_claim_dispatch(&self) -> bool {
            if self.owns_dispatch.load(Ordering::Acquire) {
                return true;
            }
            if TRAY_DISPATCH_SLOT.ensure_single_dispatcher() {
                self.owns_dispatch.store(true, Ordering::Release);
                true
            } else {
                false
            }
        }
    }

    impl TrayController for WinTrayController {
        fn poll_action(&self) -> Option<TrayAction> {
            if !self.try_claim_dispatch() {
                return None;
            }
            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button,
                    button_state,
                    position,
                    ..
                } = ev
                    && let Some(action) =
                        map_tray_click_event(button, button_state, position.x, position.y)
                {
                    return Some(action);
                }
            }
            None
        }

        fn sync_labels(&self, _labels: &NativeTrayLabels) {}
    }

    impl Drop for WinTrayController {
        fn drop(&mut self) {
            if self.owns_dispatch.swap(false, Ordering::AcqRel) {
                TRAY_DISPATCH_SLOT.release_dispatcher();
            }
        }
    }

    pub(super) fn create_tray(
        _initial_labels: &NativeTrayLabels,
    ) -> Result<Box<dyn TrayController>, PlatformError> {
        let icon = build_brand_tray_icon()?;
        let tray = TrayIconBuilder::new()
            .with_id(TRAY_ICON_ID)
            .with_tooltip(TRAY_APP_TITLE)
            .with_icon(icon)
            .build()
            .map_err(|err| PlatformError::Tray(format!("create tray icon failed: {err}")))?;
        let owns_dispatch = AtomicBool::new(TRAY_DISPATCH_SLOT.ensure_single_dispatcher());
        Ok(Box::new(WinTrayController {
            _tray: tray,
            owns_dispatch,
        }))
    }
}

#[cfg(target_os = "windows")]
impl DesktopBackend for WinDesktopBackend {
    fn try_acquire_single_instance(&self) -> Option<Box<dyn Send>> {
        win_impl::try_acquire_single_instance()
    }

    fn sync_launch_at_startup(&self, enabled: bool) -> Result<(), PlatformError> {
        sync_launch_at_startup_for_os(OsKind::Windows, enabled)
    }

    fn create_tray(
        &self,
        initial_labels: &NativeTrayLabels,
    ) -> Result<Box<dyn TrayController>, PlatformError> {
        win_impl::create_tray(initial_labels)
    }
}

#[cfg(not(target_os = "windows"))]
impl DesktopBackend for WinDesktopBackend {
    fn try_acquire_single_instance(&self) -> Option<Box<dyn Send>> {
        None
    }

    fn sync_launch_at_startup(&self, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows desktop backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn create_tray(
        &self,
        _initial_labels: &NativeTrayLabels,
    ) -> Result<Box<dyn TrayController>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows desktop backend is unavailable on non-Windows targets".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid_formatter_and_mutex_name_builder_produce_distinct_session_local_names() {
        let sid_bytes: [u8; 16] = [
            1, 2, 0, 0, 0, 0, 0, 5, // S-1-5
            32, 0, 0, 0, // -32
            32, 2, 0, 0, // -544
        ];
        assert_eq!(
            format_binary_sid(&sid_bytes),
            Some("S-1-5-32-544".to_owned())
        );
        assert_eq!(format_binary_sid(&[1, 2, 0, 0]), None);

        let name_a = build_single_instance_mutex_name("S-1-5-21-100-200-1001");
        let name_b = build_single_instance_mutex_name("S-1-5-21-100-200-1002");
        assert!(name_a.starts_with("Local\\ClipboardX_SingleInstance_"));
        assert_ne!(name_a, name_b);

        let non_ascii_a = build_single_instance_mutex_name("用户甲");
        let non_ascii_b = build_single_instance_mutex_name("用户乙");
        assert_ne!(non_ascii_a, non_ascii_b);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn embedded_brand_tray_icon_and_click_router_behave_accurately() {
        use cbx_model::TrayAction;
        use cbx_plat_desktop::BRAND_TRAY_ICON_PNG;
        use tray_icon::{MouseButton, MouseButtonState};

        let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG);
        assert!(decoded.is_ok());
        if let Ok(img) = decoded {
            assert_eq!(img.to_rgba8().dimensions(), (64, 64));
        }

        assert_eq!(
            win_impl::map_tray_click_event(MouseButton::Left, MouseButtonState::Down, 10.0, 20.0),
            None
        );
        assert_eq!(
            win_impl::map_tray_click_event(MouseButton::Left, MouseButtonState::Up, 10.0, 20.0),
            Some(TrayAction::ShowOrHide)
        );
        assert_eq!(
            win_impl::map_tray_click_event(MouseButton::Right, MouseButtonState::Up, 120.6, 879.4),
            Some(TrayAction::OpenMenu { x: 121, y: 879 })
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn named_mutex_enforces_exclusivity_and_releases_cleanly_on_drop() {
        use std::time::{SystemTime, UNIX_EPOCH};

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let test_name = format!("Local\\ClipboardX_TestMutex_{}_{nanos}", std::process::id());

        let first = win_impl::try_acquire_named_mutex(&test_name);
        assert!(matches!(first, win_impl::NamedMutexOutcome::Acquired(_)));
        assert!(matches!(
            win_impl::try_acquire_named_mutex(&test_name),
            win_impl::NamedMutexOutcome::AlreadyRunning
        ));
        drop(first);
        let reacquired = win_impl::try_acquire_named_mutex(&test_name);
        assert!(matches!(
            reacquired,
            win_impl::NamedMutexOutcome::Acquired(_)
        ));
    }
}
