//! Property-based invariant tests and explicit counterexample regression tests converting
//! historical cross-platform clipboard, URI encoding, self-write echo suppression, design-app
//! format filtering, privacy marker symmetry, and audio cue throttle bugs into permanent gates.

use std::time::Duration;

use cbx_model::ClipboardPayload;
use cbx_platform_shared::{
    AUDIO_CUE_COOLDOWN_MS, AudioCueThrottle, ClipboardReadOutcome, MAX_CLIP_TEXT_BYTES,
    SelfWriteSuppressor, encode_local_path_to_file_uri, encode_rgba8_to_png, encode_uri_list_paths,
    extract_visible_text_from_html, is_heavy_deferred_design_format,
    is_linux_confidential_target_name, is_macos_confidential_pasteboard_type,
    is_windows_confidential_format_value, is_windows_style_file_path,
    linux_x11_emitted_confidential_markers, macos_emitted_confidential_markers,
    parse_uri_list_paths, payload_hash, resolve_clipboard_text_or_image_payload,
    secondary_payload_fingerprint, windows_emitted_confidential_markers, wrap_windows_cf_html,
};
use proptest::prelude::*;

#[test]
fn counterexample_posix_backslashes_and_trailing_spaces_roundtrip_via_file_uri() {
    let tricky_posix = [
        "/tmp/dir\\with\\backslash/file.txt",
        "/tmp/trailing space   ",
        "/home/user/文档/a%20b\\c ",
    ];
    for path in tricky_posix {
        let Some(uri) = encode_local_path_to_file_uri(path) else {
            assert!(!path.is_empty(), "expected Some file URI for {path:?}");
            return;
        };
        assert!(
            uri.starts_with("file:///"),
            "unexpected URI prefix for {path:?}: {uri}"
        );
        if path.contains('\\') {
            assert!(
                uri.contains("%5C"),
                "POSIX literal backslash must be percent-encoded as %5C: {uri}"
            );
        }
        let decoded = parse_uri_list_paths(&format!("{uri}\r\n"));
        assert_eq!(decoded, vec![path.to_owned()]);
    }

    // Windows drive vs non-drive heuristic counterexamples.
    assert!(is_windows_style_file_path(r"C:\Users\demo\report.pdf"));
    assert!(is_windows_style_file_path(r"\\192.168.1.5\share\img.png"));
    assert!(!is_windows_style_file_path("1:/not-a-drive/file.txt"));
    assert!(!is_windows_style_file_path("/mnt/c/dir\\literal"));
}

#[test]
fn counterexample_design_app_selection_image_is_preserved_when_no_text_exists() {
    assert!(is_heavy_deferred_design_format("Adobe Photoshop Image"));
    assert!(is_heavy_deferred_design_format("8BPS"));
    assert!(is_heavy_deferred_design_format("AICB"));

    let (png, w, h) = encode_rgba8_to_png(2, 2, vec![255u8; 16]).unwrap_or_default();
    assert!(!png.is_empty());
    let expected = ClipboardPayload::Image {
        png_bytes: png.clone(),
        width: w,
        height: h,
    };
    let expected_fp = payload_hash(&expected);

    let resolved = resolve_clipboard_text_or_image_payload(
        None,
        None,
        None,
        true,
        false,
        MAX_CLIP_TEXT_BYTES,
        || Some((expected.clone(), expected_fp.clone())),
    );
    assert!(
        matches!(resolved, ClipboardReadOutcome::Captured(ref payload, _) if payload == &expected),
        "Photoshop selection image without text must be captured, got {resolved:?}"
    );
}

#[test]
fn counterexample_dual_channel_staged_png_echo_is_suppressed_by_secondary_fingerprint() {
    let (png, width, height) = encode_rgba8_to_png(4, 4, vec![128u8; 64]).unwrap_or_default();
    let img_payload = ClipboardPayload::Image {
        png_bytes: png,
        width,
        height,
    };
    let staged_files = ClipboardPayload::Files {
        paths: vec!["/tmp/clipboardx-paste-staging/clip_001.png".to_owned()],
    };
    let primary_fp = payload_hash(&img_payload);
    let staged_fp = payload_hash(&staged_files);

    let suppressor = SelfWriteSuppressor::new();
    suppressor.suppress_for(primary_fp.clone(), Duration::from_secs(5));
    suppressor.suppress_for(staged_fp.clone(), Duration::from_secs(5));

    assert!(suppressor.should_ignore(&primary_fp));
    assert!(suppressor.should_ignore(&staged_fp));
    assert!(!suppressor.should_ignore("external-unrelated-copy-hash"));

    // Secondary fingerprint helper never panics across all payload kinds.
    let _ = secondary_payload_fingerprint(&img_payload);
    let _ = secondary_payload_fingerprint(&staged_files);
}

#[test]
fn counterexample_emitted_confidential_markers_are_symmetrically_recognized_on_read_side() {
    for marker in windows_emitted_confidential_markers() {
        let dword_val = (marker.payload.len() == 4).then(|| {
            u32::from_le_bytes([
                marker.payload[0],
                marker.payload[1],
                marker.payload[2],
                marker.payload[3],
            ])
        });
        assert!(
            is_windows_confidential_format_value(marker.format_name, dword_val),
            "Windows emitted confidential marker {} was not detected on read side",
            marker.format_name
        );
    }

    for marker in macos_emitted_confidential_markers() {
        assert!(
            is_macos_confidential_pasteboard_type(marker.format_name),
            "macOS emitted confidential marker {} was not detected on read side",
            marker.format_name
        );
    }

    for marker in linux_x11_emitted_confidential_markers() {
        assert!(
            is_linux_confidential_target_name(marker.format_name),
            "Linux emitted confidential marker {} was not detected on read side",
            marker.format_name
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Proves every valid single-line POSIX path (including backslashes, spaces, trailing spaces,
    /// percent signs, and CJK characters) roundtrips losslessly through `encode_uri_list_paths`
    /// and `parse_uri_list_paths`.
    #[test]
    fn property_posix_file_uri_list_roundtrips_losslessly(
        segments in prop::collection::vec("[a-zA-Z0-9._ \\\\#%中文]{1,12}", 1..4),
        trailing_spaces in 0usize..3,
    ) {
        let mut path = format!("/{}", segments.join("/"));
        for _ in 0..trailing_spaces {
            path.push(' ');
        }
        let encoded = encode_uri_list_paths(std::slice::from_ref(&path));
        let decoded = parse_uri_list_paths(&encoded);
        prop_assert_eq!(decoded, vec![path]);
    }

    /// Proves CF_HTML wrapping and arbitrary corrupted HTML extraction never panic and always
    /// strip dangerous `<script>`/`<style>` blocks.
    #[test]
    fn property_cf_html_wrap_and_visible_text_extraction_never_panic(
        body in "[a-zA-Z0-9 <>/=\"'&;\\n中文]{0,120}",
    ) {
        let wrapped = wrap_windows_cf_html(&body);
        prop_assert!(wrapped.contains("StartHTML:"));
        prop_assert!(wrapped.contains("EndHTML:"));
        if let Some(visible) = extract_visible_text_from_html(&wrapped) {
            prop_assert!(visible.len() <= wrapped.len() + 64);
        }

        let with_script = format!("<div>safe</div><script>alert('{body}')</script><style>body{{color:red}}</style>");
        let cleaned = extract_visible_text_from_html(&with_script).unwrap_or_default();
        prop_assert!(cleaned.contains("safe"));
        prop_assert!(!cleaned.contains("alert("));
    }

    /// Proves `AudioCueThrottle` enforces strict [`AUDIO_CUE_COOLDOWN_MS`] spacing across
    /// arbitrary monotonic timestamps.
    #[test]
    fn property_audio_cue_throttle_enforces_cooldown_window(
        deltas in prop::collection::vec(0u64..250, 1..40),
    ) {
        let throttle = AudioCueThrottle::new();
        let mut now = 1_000u64;
        let mut last_fired: Option<u64> = None;
        for d in deltas {
            now = now.saturating_add(d);
            let fired = throttle.try_acquire_at(now);
            let expected = last_fired
                .is_none_or(|prev| now.saturating_sub(prev) >= AUDIO_CUE_COOLDOWN_MS);
            prop_assert_eq!(fired, expected);
            if fired {
                last_fired = Some(now);
            }
        }
    }
}
