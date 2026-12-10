//! Windows system capability detection, local UTC timezone queries, standby working-set trimming,
//! rollback-safe directory swaps, native `MessageBoxW` confirmation alerts, `ShellExecuteW`
//! browser opening, Explorer file reveal, background child flag configuration, and WinRT OCR.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "windows")]
use cbx_model::SoundCue;
use cbx_model::{OcrError, OcrOutput, OcrProvider, PlatformCapabilities, PlatformError};
use cbx_platform_shared::{SystemBackend, validate_external_http_url, validate_reveal_path};

#[cfg(target_os = "windows")]
const FALLBACK_MAX_OCR_DIMENSION: u32 = 2600;

/// Windows native implementation of [`SystemBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSystemBackend;

impl WinSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Native Windows 10/11 OCR engine backed by safe WinRT `Windows.Media.Ocr`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsNativeOcrProvider;

impl WindowsNativeOcrProvider {
    pub const fn new() -> Self {
        Self
    }
}

/// Computes aspect-preserving scaled `(width, height)` when either side exceeds WinRT
/// `OcrEngine::MaxImageDimension()`, returning `None` when the image already fits.
#[cfg(any(target_os = "windows", test))]
fn compute_ocr_scaled_dimensions(width: u32, height: u32, max_dim: u32) -> Option<(u32, u32)> {
    let limit = max_dim.max(64);
    let longest = width.max(height);
    if width == 0 || height == 0 || longest <= limit {
        return None;
    }
    let scale = f64::from(limit) / f64::from(longest);
    let scaled_w = ((f64::from(width) * scale).floor() as u32).clamp(1, limit);
    let scaled_h = ((f64::from(height) * scale).floor() as u32).clamp(1, limit);
    Some((scaled_w, scaled_h))
}

#[cfg(any(target_os = "windows", test))]
fn is_cjk_or_fullwidth(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F
            | 0x3040..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xFF00..=0xFFEF
    )
}

/// Joins WinRT OCR word tokens without injecting spurious spaces between adjacent CJK characters,
/// while preserving standard spaces between Latin/ASCII words and numbers.
#[cfg(any(target_os = "windows", test))]
fn join_ocr_words(words: &[String]) -> String {
    let mut out = String::new();
    let mut prev_last: Option<char> = None;
    for word in words {
        let Some(first) = word.chars().next() else {
            continue;
        };
        if let Some(prev) = prev_last
            && !(is_cjk_or_fullwidth(prev) && is_cjk_or_fullwidth(first))
        {
            out.push(' ');
        }
        out.push_str(word);
        prev_last = word.chars().last();
    }
    out
}

fn unique_swap_backup_path(anchor: &Path) -> io::Result<PathBuf> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

    let parent = anchor.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory to swap has no parent directory",
        )
    })?;
    let stem = anchor
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("dir");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for _ in 0..16 {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.swap-{pid}-{nanos}-{seq}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary swap path",
    ))
}

fn atomic_swap_directories_impl(a: &Path, b: &Path) -> io::Result<()> {
    if a == b {
        return Ok(());
    }
    if !a.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("source directory does not exist: {}", a.display()),
        ));
    }
    if !b.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("target directory does not exist: {}", b.display()),
        ));
    }

    let backup = unique_swap_backup_path(a)?;
    std::fs::rename(a, &backup)?;

    if let Err(err) = std::fs::rename(b, a) {
        let _ = std::fs::rename(&backup, a);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&backup, b) {
        let _ = std::fs::rename(a, b);
        let _ = std::fs::rename(&backup, a);
        return Err(err);
    }

    Ok(())
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use cbx_model::PlatformError;
    use windows::Win32::System::Memory::{
        SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MESSAGEBOX_RESULT, MessageBoxW,
    };
    use windows::core::PCWSTR;

    use super::{validate_external_http_url, validate_reveal_path};
    use crate::ffi::win32_hwnd::encode_utf16_nul;

    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SW_SHOWNORMAL_CMD: i32 = 1;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32EmptyWorkingSet(h_process: *mut c_void) -> i32;
    }

    pub(super) fn local_utc_offset_seconds() -> i32 {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        // SAFETY: `GetTimeZoneInformation` writes into a valid stack `TIME_ZONE_INFORMATION`.
        let mode = unsafe { GetTimeZoneInformation(&mut tzi) };
        if mode == u32::MAX {
            return 0;
        }
        let bias_minutes = match mode {
            1 => tzi.Bias + tzi.StandardBias,
            2 => tzi.Bias + tzi.DaylightBias,
            _ => tzi.Bias,
        };
        -bias_minutes.saturating_mul(60)
    }

    pub(super) fn trim_process_working_set() {
        // SAFETY: `GetCurrentProcess()` returns the pseudo-handle for this process;
        // `K32EmptyWorkingSet` and `SetProcessWorkingSetSizeEx(..., -1, -1, 0)` cooperatively
        // trim idle working-set pages without affecting active virtual allocations.
        unsafe {
            let proc = GetCurrentProcess();
            let _ = K32EmptyWorkingSet(proc.0);
            let _ = SetProcessWorkingSetSizeEx(
                proc,
                usize::MAX,
                usize::MAX,
                SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
            );
        }
    }

    pub(super) fn show_native_confirm_dialog(
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        let body = if confirm_label.trim().is_empty() {
            message.to_owned()
        } else {
            format!("{message}\n\n[OK = {}]", confirm_label.trim())
        };
        let title_w = encode_utf16_nul(title);
        let body_w = encode_utf16_nul(&body);

        // SAFETY: Both `body_w` and `title_w` are NUL-terminated UTF-16 buffers alive for the
        // synchronous `MessageBoxW` call; `None` owner HWND is explicitly permitted by Win32.
        let res = unsafe {
            MessageBoxW(
                None,
                PCWSTR(body_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_OKCANCEL | MB_ICONWARNING | MB_SETFOREGROUND,
            )
        };
        if res == MESSAGEBOX_RESULT(0) {
            Err(io::Error::last_os_error())
        } else {
            Ok(res == IDOK)
        }
    }

    pub(super) fn open_external_url(url: &str) -> Result<(), PlatformError> {
        let validated = validate_external_http_url(url)?.to_owned();
        // Dispatch `ShellExecuteW` onto a detached background thread so invoking an external
        // browser never blocks the GPUI UI thread on DDE/Shell initialization or triggers
        // synchronous `WM_ACTIVATE` reentrancy while a GPUI `RefCell` borrow is active.
        std::thread::Builder::new()
            .name("cbx-open-url".to_owned())
            .spawn(move || {
                let open_w = encode_utf16_nul("open");
                let url_w = encode_utf16_nul(&validated);
                // SAFETY: `open_w` and `url_w` are NUL-terminated UTF-16 buffers owned by this
                // worker closure, and `validated` is strictly constrained to `http(s)://`.
                let status = unsafe {
                    ShellExecuteW(
                        std::ptr::null_mut(),
                        open_w.as_ptr(),
                        url_w.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        SW_SHOWNORMAL_CMD,
                    )
                };
                if status <= 32 {
                    tracing::warn!(
                        code = status,
                        "ShellExecuteW failed to launch default browser"
                    );
                }
            })
            .map_err(|err| PlatformError::Unsupported(format!("spawn url opener failed: {err}")))?;
        Ok(())
    }

    fn open_directory_in_explorer(dir: &Path) -> Result<(), PlatformError> {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(dir).creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
        Ok(())
    }

    pub(super) fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
        let trimmed = validate_reveal_path(raw_path)?;
        if cbx_model::is_network_unc_path(trimmed) {
            let normalized = trimmed.replace('/', "\\");
            let mut cmd = Command::new("explorer.exe");
            cmd.arg(format!("/select,{normalized}"))
                .creation_flags(CREATE_NO_WINDOW);
            cmd.spawn().map_err(|err| {
                PlatformError::Unsupported(format!("reveal network file failed: {err}"))
            })?;
            return Ok(());
        }
        let target = Path::new(trimmed);
        if !target.exists() {
            if let Some(parent) = target.parent().filter(|p| p.exists()) {
                return open_directory_in_explorer(parent);
            }
            return Err(PlatformError::Unsupported(
                "target file or directory does not exist".to_owned(),
            ));
        }

        if target.is_dir() {
            return open_directory_in_explorer(target);
        }

        let normalized = trimmed.replace('/', "\\");
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(format!("/select,{normalized}"))
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|err| PlatformError::Unsupported(format!("reveal file failed: {err}")))?;
        Ok(())
    }

    pub(super) fn configure_background_child_command(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    pub(super) fn play_wav_bytes_async(wav_bytes: &'static [u8]) {
        const WINMM_SND_ASYNC: u32 = 0x0001;
        const WINMM_SND_NODEFAULT: u32 = 0x0002;
        const WINMM_SND_MEMORY: u32 = 0x0004;

        #[link(name = "winmm")]
        unsafe extern "system" {
            fn PlaySoundW(psz_sound: *const u8, hmod: *mut std::ffi::c_void, fdw_sound: u32)
            -> i32;
        }

        // SAFETY: `wav_bytes` is backed by a `'static` `OnceLock<Vec<u8>>` buffer that remains
        // immutable and valid for the lifetime of the process while WinMM streams it asynchronously.
        unsafe {
            let _ = PlaySoundW(
                wav_bytes.as_ptr(),
                std::ptr::null_mut(),
                WINMM_SND_MEMORY | WINMM_SND_ASYNC | WINMM_SND_NODEFAULT,
            );
        }
    }
}

#[cfg(target_os = "windows")]
mod winrt_ocr {
    use cbx_model::{OcrError, OcrOutput};
    use windows::Graphics::Imaging::{
        BitmapAlphaMode, BitmapDecoder, BitmapInterpolationMode, BitmapPixelFormat,
        BitmapTransform, ColorManagementMode, ExifOrientationMode,
    };
    use windows::Media::Ocr::{OcrEngine, OcrResult};
    use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};

    use super::{FALLBACK_MAX_OCR_DIMENSION, compute_ocr_scaled_dimensions, join_ocr_words};

    pub(super) fn is_available() -> bool {
        OcrEngine::TryCreateFromUserProfileLanguages().is_ok()
    }

    pub(super) fn recognize_png(
        provider_id: &str,
        png_bytes: &[u8],
    ) -> Result<OcrOutput, OcrError> {
        if png_bytes.is_empty() {
            return Err(OcrError::Inference("empty image buffer".to_owned()));
        }

        let stream = InMemoryRandomAccessStream::new().map_err(|err| {
            OcrError::Inference(format!("create WinRT memory stream failed: {err}"))
        })?;
        let writer = DataWriter::CreateDataWriter(&stream)
            .map_err(|err| OcrError::Inference(format!("create DataWriter failed: {err}")))?;
        writer
            .WriteBytes(png_bytes)
            .map_err(|err| OcrError::Inference(format!("write image bytes failed: {err}")))?;
        writer
            .StoreAsync()
            .map_err(|err| OcrError::Inference(format!("store WinRT buffer failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await store buffer failed: {err}")))?;
        let _ = writer.DetachStream();
        stream
            .Seek(0)
            .map_err(|err| OcrError::Inference(format!("seek stream failed: {err}")))?;

        let decoder = BitmapDecoder::CreateAsync(&stream)
            .map_err(|err| OcrError::Inference(format!("create BitmapDecoder failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await BitmapDecoder failed: {err}")))?;

        let max_dim = OcrEngine::MaxImageDimension().unwrap_or(FALLBACK_MAX_OCR_DIMENSION);
        let raw_w = decoder.PixelWidth().unwrap_or(0);
        let raw_h = decoder.PixelHeight().unwrap_or(0);
        let transform = BitmapTransform::new()
            .map_err(|err| OcrError::Inference(format!("create BitmapTransform failed: {err}")))?;
        if let Some((scaled_w, scaled_h)) = compute_ocr_scaled_dimensions(raw_w, raw_h, max_dim) {
            let _ = transform.SetScaledWidth(scaled_w);
            let _ = transform.SetScaledHeight(scaled_h);
            let _ = transform.SetInterpolationMode(BitmapInterpolationMode::Fant);
        }

        let bitmap = decoder
            .GetSoftwareBitmapTransformedAsync(
                BitmapPixelFormat::Bgra8,
                BitmapAlphaMode::Premultiplied,
                &transform,
                ExifOrientationMode::RespectExifOrientation,
                ColorManagementMode::DoNotColorManage,
            )
            .map_err(|err| OcrError::Inference(format!("decode SoftwareBitmap failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await SoftwareBitmap failed: {err}")))?;

        let engine = OcrEngine::TryCreateFromUserProfileLanguages()
            .map_err(|err| OcrError::Unavailable(format!("init WinRT OcrEngine failed: {err}")))?;

        let result = engine
            .RecognizeAsync(&bitmap)
            .map_err(|err| OcrError::Inference(format!("start RecognizeAsync failed: {err}")))?
            .join()
            .map_err(|err| OcrError::Inference(format!("await RecognizeAsync failed: {err}")))?;

        let text = extract_structured_ocr_lines(&result)?;

        Ok(OcrOutput {
            full_text: text,
            provider_id: provider_id.to_owned(),
        })
    }

    fn extract_structured_ocr_lines(result: &OcrResult) -> Result<String, OcrError> {
        let Ok(lines) = result.Lines() else {
            let fallback = result
                .Text()
                .map_err(|err| OcrError::Inference(format!("extract OCR text failed: {err}")))?;
            return Ok(fallback.to_string_lossy().trim().to_owned());
        };

        let count = lines.Size().unwrap_or(0);
        let mut formatted_lines = Vec::with_capacity(count as usize);
        for idx in 0..count {
            let Ok(line) = lines.GetAt(idx) else {
                continue;
            };
            let line_str = if let Ok(words) = line.Words() {
                let wcount = words.Size().unwrap_or(0);
                let mut tokens = Vec::with_capacity(wcount as usize);
                for widx in 0..wcount {
                    if let Ok(word) = words.GetAt(widx)
                        && let Ok(t) = word.Text()
                    {
                        let s = t.to_string_lossy();
                        let trimmed = s.trim();
                        if !trimmed.is_empty() {
                            tokens.push(trimmed.to_owned());
                        }
                    }
                }
                join_ocr_words(&tokens)
            } else if let Ok(t) = line.Text() {
                t.to_string_lossy().trim().to_owned()
            } else {
                String::new()
            };
            if !line_str.is_empty() {
                formatted_lines.push(line_str);
            }
        }

        Ok(formatted_lines.join("\n"))
    }
}

impl OcrProvider for WindowsNativeOcrProvider {
    fn id(&self) -> &str {
        "native.windows.winrt"
    }

    fn display_name(&self) -> &str {
        "Windows WinRT OCR"
    }

    fn is_available(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            winrt_ocr::is_available()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    fn recognize_png(
        &self,
        png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<OcrOutput, OcrError> {
        #[cfg(target_os = "windows")]
        {
            winrt_ocr::recognize_png(self.id(), png_bytes)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = png_bytes;
            Err(OcrError::Unavailable(
                "Windows WinRT OCR is unavailable on non-Windows targets".to_owned(),
            ))
        }
    }
}

#[cfg(target_os = "windows")]
impl SystemBackend for WinSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        win_impl::local_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {
        win_impl::trim_process_working_set();
    }

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        atomic_swap_directories_impl(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        win_impl::show_native_confirm_dialog(title, message, confirm_label)
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        win_impl::open_external_url(url)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        win_impl::reveal_file_in_os(raw_path)
    }

    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(WindowsNativeOcrProvider::new())
    }

    fn configure_background_child_command(&self, cmd: &mut Command) {
        win_impl::configure_background_child_command(cmd);
    }

    fn play_sound_cue(&self, cue: SoundCue) {
        if cbx_platform_shared::try_acquire_global_audio_cue_slot() {
            win_impl::play_wav_bytes_async(cbx_platform_shared::sound_cue_wav_bytes(cue));
        }
    }
}

#[cfg(not(target_os = "windows"))]
impl SystemBackend for WinSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        0
    }

    fn trim_process_working_set(&self) {}

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        atomic_swap_directories_impl(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        _title: &str,
        _message: &str,
        _confirm_label: &str,
    ) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows native dialog is unavailable on non-Windows targets",
        ))
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        let _ = validate_external_http_url(url)?;
        Err(PlatformError::Unsupported(
            "Windows browser launcher is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        let _ = validate_reveal_path(raw_path)?;
        Err(PlatformError::Unsupported(
            "Windows Explorer reveal is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(WindowsNativeOcrProvider::new())
    }

    fn configure_background_child_command(&self, _cmd: &mut Command) {}
}

#[cfg(test)]
mod tests {
    use cbx_model::SecretStorePolicy;

    use super::*;

    #[test]
    fn windows_capabilities_and_url_reveal_validation_behave_accurately() {
        let backend = WinSystemBackend::new();
        let caps = backend.detect_capabilities();
        assert_eq!(caps.secret_store_policy, SecretStorePolicy::OsKeyring);
        assert!(caps.supports_trusted_vault_keyring());
        assert!(caps.capture_protection_supported);
        assert!(caps.strict_os_foreground_focus);
        assert!(!caps.remember_window_on_launch);
        assert!(!caps.primary_modifier_is_command);
        assert!(!caps.uses_native_tray_menu);
        assert!(caps.prefer_semibold_for_ui_bold);
        assert!(!backend.is_secure_event_input_enabled());

        let offset = backend.local_utc_offset_seconds();
        assert!((-14 * 3600..=14 * 3600).contains(&offset));

        assert!(
            backend
                .open_external_url("file:///C:/Windows/win.ini")
                .is_err()
        );
        assert!(backend.open_external_url("javascript:alert(1)").is_err());
        assert!(backend.reveal_file_in_os("   ").is_err());
        assert!(
            backend
                .reveal_file_in_os(r"Z:\__definitely_missing__\a\b\c.txt")
                .is_err()
        );
    }

    #[test]
    fn atomic_swap_directories_exchanges_contents_and_rejects_missing_dirs() {
        let backend = WinSystemBackend::new();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "clipboardx-win-swap-{}-{nanos}",
            std::process::id()
        ));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        assert!(std::fs::create_dir_all(&dir_a).is_ok());
        assert!(std::fs::create_dir_all(&dir_b).is_ok());
        assert!(std::fs::write(dir_a.join("marker.txt"), b"from-a").is_ok());
        assert!(std::fs::write(dir_b.join("marker.txt"), b"from-b").is_ok());

        let swap_res = backend.atomic_swap_directories(&dir_a, &dir_b);
        assert!(swap_res.is_ok());
        assert_eq!(
            std::fs::read_to_string(dir_a.join("marker.txt")).ok(),
            Some("from-b".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(dir_b.join("marker.txt")).ok(),
            Some("from-a".to_owned())
        );

        let missing = root.join("missing");
        assert!(backend.atomic_swap_directories(&dir_a, &missing).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn background_child_command_and_working_set_trim_execute_cleanly() {
        let backend = WinSystemBackend::new();
        backend.trim_process_working_set();

        let mut cmd = Command::new("cmd.exe");
        backend.configure_background_child_command(&mut cmd);
        let ocr = backend.native_ocr_provider();
        assert_eq!(ocr.id(), "native.windows.winrt");
    }

    #[test]
    fn winrt_ocr_provider_initializes_without_panic() {
        let provider = WindowsNativeOcrProvider::new();
        assert_eq!(provider.id(), "native.windows.winrt");
        assert_eq!(provider.display_name(), "Windows WinRT OCR");
        let _available = provider.is_available();
    }

    #[test]
    fn joins_cjk_words_tightly_while_keeping_latin_spaces() {
        let cjk = vec![
            "跨".to_owned(),
            "平".to_owned(),
            "台".to_owned(),
            "Rust".to_owned(),
            "剪".to_owned(),
            "贴".to_owned(),
            "板".to_owned(),
        ];
        assert_eq!(join_ocr_words(&cjk), "跨平台 Rust 剪贴板");

        let code = vec![
            "pub".to_owned(),
            "fn".to_owned(),
            "main()".to_owned(),
            "{".to_owned(),
        ];
        assert_eq!(join_ocr_words(&code), "pub fn main() {");
    }

    #[test]
    fn scales_oversized_tall_or_4k_images_within_winrt_limit() {
        assert_eq!(compute_ocr_scaled_dimensions(1920, 1080, 2600), None);
        assert_eq!(compute_ocr_scaled_dimensions(2600, 1200, 2600), None);
        let scaled = compute_ocr_scaled_dimensions(1200, 5200, 2600);
        assert_eq!(scaled, Some((600, 2600)));
        let wide = compute_ocr_scaled_dimensions(3840, 2160, 2600);
        assert_eq!(wide, Some((2600, 1462)));
    }
}
