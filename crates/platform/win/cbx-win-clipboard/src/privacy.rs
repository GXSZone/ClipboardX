//! Windows native clipboard privacy marker probing & writing (`PL-04`).

#[cfg(windows)]
mod imp {
    use std::sync::OnceLock;

    use cbx_plat_clipboard::PrivacyProbeVerdict;
    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::core::PCWSTR;

    const PRESENCE_FORMATS: &[&str] = &["ExcludeClipboardContentFromMonitorProcessing"];
    const DWORD_ZERO_FORMATS: &[&str] = &["CanIncludeInClipboardHistory"];

    struct CachedIds {
        presence: Vec<u32>,
        dword_zero: Vec<u32>,
    }

    fn reg_format(name: &str) -> u32 {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: Valid NUL-terminated UTF-16 buffer alive across `RegisterClipboardFormatW`.
        unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) }
    }

    fn ids() -> &'static CachedIds {
        static CACHE: OnceLock<CachedIds> = OnceLock::new();
        CACHE.get_or_init(|| CachedIds {
            presence: PRESENCE_FORMATS
                .iter()
                .map(|n| reg_format(n))
                .filter(|&id| id != 0)
                .collect(),
            dword_zero: DWORD_ZERO_FORMATS
                .iter()
                .map(|n| reg_format(n))
                .filter(|&id| id != 0)
                .collect(),
        })
    }

    pub fn probe_privacy() -> PrivacyProbeVerdict {
        let cache = ids();
        for &id in &cache.presence {
            // SAFETY: Lock-free Win32 format availability check.
            if unsafe { IsClipboardFormatAvailable(id).is_ok() } {
                return PrivacyProbeVerdict::SkipConfidential;
            }
        }
        let any_dword = cache
            .dword_zero
            .iter()
            .any(|&id| unsafe { IsClipboardFormatAvailable(id).is_ok() });
        if !any_dword {
            return PrivacyProbeVerdict::AllowCapture;
        }
        // SAFETY: Opens clipboard briefly to read 4-byte DWORD flag and always closes it.
        if unsafe { OpenClipboard(None).is_err() } {
            return PrivacyProbeVerdict::AllowCapture;
        }
        let mut verdict = PrivacyProbeVerdict::AllowCapture;
        for &id in &cache.dword_zero {
            // SAFETY: Clipboard is open on this thread.
            if let Ok(handle) = unsafe { GetClipboardData(id) }
                && !handle.0.is_null()
            {
                let hglobal = HGLOBAL(handle.0);
                // SAFETY: `hglobal` belongs to open clipboard; lock read-only 4 bytes.
                let size = unsafe { GlobalSize(hglobal) };
                if size >= 4 {
                    let ptr = unsafe { GlobalLock(hglobal) };
                    if !ptr.is_null() {
                        // SAFETY: `size >= 4` and `ptr` locked.
                        let b = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), 4) };
                        let val = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                        // SAFETY: Pairs `GlobalLock`.
                        unsafe {
                            let _ = GlobalUnlock(hglobal);
                        }
                        if val == 0 {
                            verdict = PrivacyProbeVerdict::SkipConfidential;
                            break;
                        }
                    }
                }
            }
        }
        // SAFETY: Pairs `OpenClipboard(None)`.
        unsafe {
            let _ = CloseClipboard();
        }
        verdict
    }

    pub fn attach_windows_confidential_marker() {
        let Some(&fmt_id) = ids().presence.first() else {
            return;
        };
        // SAFETY: Opens clipboard, attaches 4-byte zero marker, and closes clipboard.
        unsafe {
            if OpenClipboard(None).is_err() {
                return;
            }
            if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, 4) {
                let ptr = GlobalLock(hmem);
                if !ptr.is_null() {
                    std::ptr::write_bytes(ptr.cast::<u8>(), 0, 4);
                    let _ = GlobalUnlock(hmem);
                    let _ = SetClipboardData(fmt_id, Some(HANDLE(hmem.0)));
                }
            }
            let _ = CloseClipboard();
        }
    }
}

#[cfg(windows)]
pub use imp::{attach_windows_confidential_marker, probe_privacy};

#[cfg(not(windows))]
pub fn probe_privacy() -> cbx_plat_clipboard::PrivacyProbeVerdict {
    cbx_plat_clipboard::PrivacyProbeVerdict::AllowCapture
}

#[cfg(not(windows))]
pub fn attach_windows_confidential_marker() {}
