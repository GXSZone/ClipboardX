use cbx_platform_shared::{
    WIN_FORMAT_CAN_INCLUDE_IN_HISTORY, WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
    WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE, WIN_FORMAT_EXCLUDE_MONITOR,
    is_windows_confidential_format_value,
};

use super::*;

#[test]
fn win32_utf16le_utf8_dword_and_dropfiles_codecs_behave_accurately() {
    let mut buf: Vec<u8> = "你好Hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
    buf.extend_from_slice(&[0x00, 0x00, b'X', 0x00, b'Y', 0x00, 0xFF]);
    let (raw_le, text) = decode_win32_utf16le_nul_terminated(&buf);
    assert_eq!(text, "你好Hi");
    assert_eq!(raw_le.len(), "你好Hi".encode_utf16().count() * 2);

    let (lcid_raw, lcid_text) = decode_win32_utf16le_nul_terminated(&[0x04, 0x08, 0x00, 0x00]);
    assert_eq!(lcid_raw, vec![0x04, 0x08]);
    assert_eq!(lcid_text, "\u{0804}");

    assert_eq!(
        decode_win32_nul_terminated_utf8(b"Version:0.9\r\n<html>ok</html>\0TRAILING"),
        "Version:0.9\r\n<html>ok</html>"
    );

    assert_eq!(decode_le_dword(&[0x00, 0x00, 0x00, 0x00]), Some(0));
    assert_eq!(decode_le_dword(&[0x01, 0x00, 0x00, 0x00]), Some(1));
    assert_eq!(
        decode_le_dword(&[0x04, 0x08, 0x00, 0x00, 0x99]),
        Some(0x0804)
    );
    assert_eq!(decode_le_dword(&[0x01, 0x00, 0x00]), None);

    let drop_buf = encode_win32_dropfiles_wide(&[r"C:\Temp\a.png".to_owned()]);
    assert_eq!(decode_le_dword(&drop_buf[0..4]), Some(20));
    assert_eq!(decode_le_dword(&drop_buf[16..20]), Some(1));
    let (_, first_path) = decode_win32_utf16le_nul_terminated(&drop_buf[20..]);
    assert_eq!(first_path, r"C:\Temp\a.png");
}

#[test]
fn hdrop_filter_drops_deleted_temp_files_while_retaining_live_files_and_unc_shares() {
    let dir = std::env::temp_dir().join(format!("cbx_hdrop_filter_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let live_file = dir.join("live.png");
    let _ = std::fs::write(&live_file, b"ok");
    let live_str = live_file.to_string_lossy().into_owned();

    let filtered = filter_valid_hdrop_paths(vec![
        r"C:\Temp\pixpin_deleted_ephemeral_998877.png".to_owned(),
        live_str.clone(),
        r"\\nas-offline\design\shared.png".to_owned(),
    ]);
    assert_eq!(
        filtered,
        vec![live_str, r"\\nas-offline\design\shared.png".to_owned()]
    );

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn privacy_format_dword_evaluation_blocks_zero_and_allows_nonzero() {
    let zero = decode_le_dword(&0u32.to_le_bytes());
    let one = decode_le_dword(&1u32.to_le_bytes());

    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_EXCLUDE_MONITOR,
        None
    ));
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE,
        one
    ));
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        zero
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        one
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
        zero
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
        one
    ));
}

#[cfg(target_os = "windows")]
#[test]
fn cached_privacy_formats_and_native_watcher_lifecycle_work_on_windows() {
    use cbx_domain::{ActiveWindowInfo, AppConfig};
    use cbx_platform_shared::{
        WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
    };

    let (presence_count, dword_count, all_non_zero) = win_native::cached_privacy_formats_counts();
    assert_eq!(presence_count, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS.len());
    assert_eq!(dword_count, WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS.len());
    assert!(all_non_zero);

    let backend = WinClipboardBackend::new();
    assert_eq!(backend.native_png_format_name(), "PNG");
    assert!(backend.prefer_windows_multi_format_png_write());
    if let Some(seq) = backend.sequence_number() {
        assert!(seq > 0);
    }

    // Verify native `HWND_MESSAGE` + `AddClipboardFormatListener` startup and `WM_QUIT` teardown.
    let gate = CaptureGate::from_config(&AppConfig::default());
    let sup = SelfWriteSuppressor::new();
    let probe: ForegroundWindowProbe = Arc::new(ActiveWindowInfo::default);
    if let Ok(mut sub) = backend.start_watcher(gate, sup, probe, Box::new(|_| {})) {
        sub.stop();
    }
}

#[test]
fn counterexample_win32_dib_guard_skips_design_suite_with_text_and_preserves_pure_selection() {
    use cbx_platform_shared::should_skip_win32_dib_fallback;

    let ps_with_text = vec![
        "Adobe Photoshop Image".to_owned(),
        "CF_UNICODETEXT".to_owned(),
        "CF_DIB".to_owned(),
    ];
    assert!(should_skip_win32_dib_fallback(
        &ps_with_text,
        false,
        false,
        true
    ));
    assert!(!should_skip_win32_dib_fallback(
        &ps_with_text,
        false,
        false,
        false
    ));
    assert!(should_skip_win32_dib_fallback(
        &ps_with_text,
        false,
        true,
        false
    ));
    assert!(should_skip_win32_dib_fallback(
        &["CF_DIB".to_owned()],
        true,
        false,
        false
    ));
}

#[test]
fn counterexample_extract_windows_drive_root_handles_verbatim_and_unc() {
    assert_eq!(
        extract_windows_drive_root(r"c:\Users\demo\report.pdf"),
        Some([u16::from(b'C'), u16::from(b':'), u16::from(b'\\'), 0])
    );
    assert_eq!(
        extract_windows_drive_root(r"\\?\d:\Mounted\clip.png"),
        Some([u16::from(b'D'), u16::from(b':'), u16::from(b'\\'), 0])
    );
    assert_eq!(
        extract_windows_drive_root(r"\\fileserver\share\archive.zip"),
        None
    );
    assert_eq!(extract_windows_drive_root("relative/path.txt"), None);
}

#[test]
fn counterexample_locked_delayed_rendering_sequence_advance_is_adopted() {
    assert_eq!(
        resolve_locked_clipboard_sequence(16_283, 16_292),
        Some(16_292)
    );
    assert_eq!(
        resolve_locked_clipboard_sequence(16_292, 16_292),
        Some(16_292)
    );
    assert_eq!(resolve_locked_clipboard_sequence(16_283, 0), Some(16_283));
    assert_eq!(resolve_locked_clipboard_sequence(0, 16_292), Some(16_292));
    assert_eq!(resolve_locked_clipboard_sequence(0, 0), None);
}

#[cfg(target_os = "windows")]
#[test]
fn counterexample_cf_text_ansi_fallback_decodes_nul_terminated_payload() {
    let (raw_le, decoded) =
        crate::ffi::win32_clip::decode_win32_ansi_text_nul_terminated(b"phone_new\0ignored");
    assert_eq!(decoded, "phone_new");
    let expected_le: Vec<u8> = "phone_new"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    assert_eq!(raw_le, expected_le);

    let (empty_le, empty_str) =
        crate::ffi::win32_clip::decode_win32_ansi_text_nul_terminated(b"\0trailing");
    assert!(empty_le.is_empty());
    assert!(empty_str.is_empty());
}
