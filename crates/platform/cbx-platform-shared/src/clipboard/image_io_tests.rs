//! Unit and counterexample tests for `clipboard::image_io`.

use super::*;
use crate::clipboard::html_codec::MAX_CLIP_TEXT_BYTES;

fn make_synthetic_png_with_ihdr(width: u32, height: u32, extra_payload: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(33 + extra_payload.len());
    raw.extend_from_slice(PNG_MAGIC_HEADER);
    raw.extend_from_slice(&13u32.to_be_bytes());
    raw.extend_from_slice(b"IHDR");
    raw.extend_from_slice(&width.to_be_bytes());
    raw.extend_from_slice(&height.to_be_bytes());
    raw.extend_from_slice(&[8, 6, 0, 0, 0]);
    raw.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
    raw.extend_from_slice(extra_payload);
    raw
}

#[test]
fn native_png_passthrough_and_bomb_guard_behave_accurately() {
    let original = make_synthetic_png_with_ihdr(1920, 1080, b"exact-original-chunk-sentinel");
    let expected_bytes = original.clone();
    let mut fallback_called = false;
    let resolved = resolve_clipboard_image_payload(Some(original), || {
        fallback_called = true;
        None
    });
    assert!(!fallback_called);
    let expected_payload = ClipboardPayload::Image {
        png_bytes: expected_bytes,
        width: 1920,
        height: 1080,
    };
    let expected_hash = payload_hash(&expected_payload);
    assert_eq!(resolved, Some((expected_payload, expected_hash)));

    let bomb_mp = make_synthetic_png_with_ihdr(6_000, 5_000, b"tiny-compressed-bomb");
    let mut bomb_fallback = false;
    assert!(
        resolve_clipboard_image_payload(Some(bomb_mp), || {
            bomb_fallback = true;
            None
        })
        .is_none()
    );
    assert!(!bomb_fallback);
}

#[test]
fn oversized_text_budget_and_deferred_word_link_object_guards_hold() {
    let outcome = resolve_clipboard_text_or_image_payload(
        Some("你好世界😀".to_owned()),
        Some("<table><tr><td>oversized-html-table</td></tr></table>".to_owned()),
        Some(r"{\rtf1\ansi oversized-rtf-document-content}".to_owned()),
        false,
        false,
        10,
        || None,
    );
    let expected_payload = ClipboardPayload::Text {
        plain: "你好世".to_owned(),
    };
    let expected_hash = payload_hash(&expected_payload);
    assert_eq!(
        outcome,
        ClipboardReadOutcome::Captured(expected_payload, expected_hash)
    );

    let mut image_reader_called = false;
    let deferred = resolve_clipboard_text_or_image_payload(
        None,
        None,
        None,
        true,
        true,
        MAX_CLIP_TEXT_BYTES,
        || {
            image_reader_called = true;
            None
        },
    );
    assert!(!image_reader_called);
    assert_eq!(deferred, ClipboardReadOutcome::Skipped);
}

#[test]
fn im_file_promotion_and_local_image_loading_work() {
    let single_file_uri = ClipboardPayload::Files {
        paths: vec!["file:///C:/Users/Demo/Lark/%E6%88%AA%E5%9B%BE%2001.webp".to_owned()],
    };
    assert_eq!(
        single_image_file_path_from_payload(&single_file_uri),
        Some(PathBuf::from("C:/Users/Demo/Lark/截图 01.webp"))
    );

    let dir = std::env::temp_dir().join(format!("cbx-plat-img-file-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let jpg_path = dir.join("chat_photo.jpg");
    let img = image::RgbImage::from_pixel(12, 8, image::Rgb([40, 120, 240]));
    assert!(img.save_with_format(&jpg_path, ImageFormat::Jpeg).is_ok());
    let loaded = load_image_file_as_png_with_dims(&jpg_path);
    assert!(loaded.is_some());
    if let Some((png_bytes, w, h)) = loaded {
        assert!(png_bytes.starts_with(PNG_MAGIC_HEADER));
        assert_eq!((w, h), (12, 8));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_fingerprint_and_throttle_detect_changes_cleanly() {
    let formats = vec!["image/png".to_owned()];
    let fp_a = compute_wayland_probe_fingerprint(&formats, &[("image/png", b"png-1")]);
    let fp_b = compute_wayland_probe_fingerprint(&formats, &[("image/png", b"png-2")]);
    assert_ne!(fp_a, fp_b);

    let mut throttle = WaylandImagePollThrottle::default();
    assert_eq!(throttle.current_stride(), 1);
    assert!(throttle.should_probe_image_now());
    throttle.record_image_unchanged();
    assert!(throttle.should_probe_image_now());
    throttle.record_image_unchanged();
    assert_eq!(throttle.current_stride(), 3);
    assert!(!throttle.should_probe_image_now());
    throttle.reset();
    assert_eq!(throttle.current_stride(), 1);
    assert!(should_resync_wayland_baseline(false, 2, 3));
}

#[test]
fn html_only_clipboard_backfills_visible_plain_text_without_breaking_image_shells() {
    let cf_html = concat!(
        "Version:0.9\r\n",
        "StartHTML:0000000105\r\n",
        "EndHTML:0000000280\r\n",
        "StartFragment:0000000141\r\n",
        "EndFragment:0000000250\r\n",
        "<html><body><!--StartFragment--><p>Hello <b>HTML</b></p><div>Row &amp; 2</div><!--EndFragment--></body></html>"
    );
    let outcome = resolve_clipboard_text_or_image_payload(
        None,
        Some(cf_html.to_owned()),
        None,
        false,
        false,
        MAX_CLIP_TEXT_BYTES,
        || None,
    );
    let expected_payload = ClipboardPayload::RichText {
        plain: "Hello HTML\nRow & 2".to_owned(),
        html: Some(cf_html.to_owned()),
        rtf: None,
    };
    let expected_hash = payload_hash(&expected_payload);
    assert_eq!(
        outcome,
        ClipboardReadOutcome::Captured(expected_payload, expected_hash)
    );

    // Browser "Copy Image" carries a single <img> HTML shell without plain text; must still read image.
    let img_bytes = make_synthetic_png_with_ihdr(64, 64, b"img");
    let expected_img = ClipboardPayload::Image {
        png_bytes: img_bytes.clone(),
        width: 64,
        height: 64,
    };
    let expected_img_hash = payload_hash(&expected_img);
    let img_outcome = resolve_clipboard_text_or_image_payload(
        None,
        Some(
            "<html><body><img src=\"https://cdn.example.com/a.png\" alt=\"pic\"/></body></html>"
                .to_owned(),
        ),
        None,
        true,
        false,
        MAX_CLIP_TEXT_BYTES,
        || Some((expected_img.clone(), expected_img_hash.clone())),
    );
    assert_eq!(
        img_outcome,
        ClipboardReadOutcome::Captured(expected_img, expected_img_hash)
    );
}

#[test]
fn unc_network_paths_skip_synchronous_disk_metadata_and_file_promotion() {
    for raw_unc in [
        r"\\nas-offline\design\banner.png",
        r"\\?\UNC\nas-offline\design\banner.png",
        "//nas-offline/design/banner.png",
        "file://nas-offline/design/banner.png",
    ] {
        let files_payload = ClipboardPayload::Files {
            paths: vec![raw_unc.to_owned()],
        };
        assert!(
            single_image_file_path_from_payload(&files_payload).is_none(),
            "expected UNC Files payload to skip synchronous local path promotion: {raw_unc}"
        );
        let text_payload = ClipboardPayload::Text {
            plain: raw_unc.to_owned(),
        };
        assert!(
            single_image_file_path_from_payload(&text_payload).is_none(),
            "expected UNC Text payload to skip synchronous is_file probe: {raw_unc}"
        );
        assert!(
            load_image_file_as_png_with_dims(Path::new(raw_unc)).is_none(),
            "expected UNC Path to skip synchronous fs::metadata probe: {raw_unc}"
        );
    }
}

#[test]
fn win32_dib_png_roundtrip_and_zero_alpha_gdi_healing_behave_accurately() {
    // 1. Roundtrip translucent RGBA8 PNG -> CF_DIB -> PNG preserves exact pixel values & alpha.
    let mut img = image::RgbaImage::new(4, 3);
    img.put_pixel(0, 0, image::Rgba([220, 40, 90, 128]));
    img.put_pixel(3, 2, image::Rgba([10, 200, 150, 255]));
    let mut cursor = Cursor::new(Vec::new());
    assert!(img.write_to(&mut cursor, ImageFormat::Png).is_ok());
    let src_png = cursor.into_inner();

    let dib = encode_png_to_win32_dib(&src_png).unwrap_or_default();
    assert!(!dib.is_empty());
    let (roundtrip_png, w, h) = decode_win32_dib_to_png(&dib).unwrap_or_default();
    assert_eq!((w, h), (4, 3));
    let decoded = image::load_from_memory(&roundtrip_png)
        .ok()
        .map(|d| d.into_rgba8());
    assert!(decoded.is_some());
    if let Some(rgba) = decoded {
        assert_eq!(*rgba.get_pixel(0, 0), image::Rgba([220, 40, 90, 128]));
        assert_eq!(*rgba.get_pixel(3, 2), image::Rgba([10, 200, 150, 255]));
    }

    // 2. Legacy GDI 32-bit BI_RGB with all-zero alpha channel heals to opaque 255.
    let mut gdi_dib = dib;
    let (bgra_pixels, _) = gdi_dib[40..].as_chunks_mut::<4>();
    for px in bgra_pixels {
        px[3] = 0;
    }
    let (healed_png, _, _) = decode_win32_dib_to_png(&gdi_dib).unwrap_or_default();
    if let Ok(healed) = image::load_from_memory(&healed_png) {
        assert_eq!(healed.into_rgba8().get_pixel(0, 0)[3], 255);
    }
}

#[test]
fn counterexample_win32_32bit_bi_bitfields_v1_and_dibv5_preserve_translucent_alpha() {
    fn build_bgra_bitfields_dib(header_size: u32, px: [u8; 4]) -> Vec<u8> {
        let extra_masks = if header_size == 40 { 12usize } else { 0usize };
        let mut buf = vec![0u8; (header_size as usize) + extra_masks + 4];
        buf[0..4].copy_from_slice(&header_size.to_le_bytes());
        buf[4..8].copy_from_slice(&1i32.to_le_bytes());
        buf[8..12].copy_from_slice(&(-1i32).to_le_bytes()); // top-down 1x1
        buf[12..14].copy_from_slice(&1u16.to_le_bytes());
        buf[14..16].copy_from_slice(&32u16.to_le_bytes());
        buf[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        buf[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        buf[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        buf[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        if header_size >= 56 {
            buf[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        }
        let px_off = (header_size as usize) + extra_masks;
        buf[px_off..px_off + 4].copy_from_slice(&px);
        buf
    }

    // BGRA [B=30, G=140, R=250, A=96] -> RGBA [250, 140, 30, 96]
    for hdr in [40u32, 108u32, 124u32] {
        let dib = build_bgra_bitfields_dib(hdr, [30, 140, 250, 96]);
        let (png, w, h) = decode_win32_dib_to_png(&dib).unwrap_or_default();
        assert_eq!((w, h), (1, 1), "header_size={hdr}");
        let rgba = image::load_from_memory(&png).ok().map(|d| d.into_rgba8());
        assert_eq!(
            rgba.as_ref().map(|img| *img.get_pixel(0, 0)),
            Some(image::Rgba([250, 140, 30, 96])),
            "alpha or channels corrupted for header_size={hdr}"
        );
    }
}

#[test]
fn counterexample_normalize_local_file_path_matches_rfc8089_and_blocks_remote_file_uris() {
    // `file://localhost/...`, uppercase `FILE://`, and `%3A` Windows drive colons must decode
    // consistently with `parse_uri_list_paths` while remote `file://server/...` URIs must be
    // blocked as network UNC paths.
    assert_eq!(
        normalize_local_file_path("file://localhost/Users/alice/My%20Shot.png"),
        Some(PathBuf::from("/Users/alice/My Shot.png"))
    );
    assert_eq!(
        normalize_local_file_path("FILE:///C%3A/Users/Alice/clip%2001.jpg"),
        Some(PathBuf::from("C:/Users/Alice/clip 01.jpg"))
    );
    assert_eq!(
        normalize_local_file_path("file://fileserver/share/secret.png"),
        None
    );
    assert_eq!(
        normalize_local_file_path("FILE://192.168.1.50/nas/pic.webp"),
        None
    );
    assert_eq!(
        normalize_local_file_path("file:///1:2.png"),
        Some(PathBuf::from("/1:2.png"))
    );
}

#[test]
fn property_normalize_local_file_path_always_rejects_remote_host_file_uris() {
    const HOSTS: &[&str] = &["nas.local", "10.0.0.5", "fileserver", "mac-studio"];
    const SCHEMES: &[&str] = &["file://", "FILE://", "File://"];
    const EXTS: &[&str] = &["png", "jpg", "webp", "bmp"];

    for &scheme in SCHEMES {
        for &host in HOSTS {
            for &ext in EXTS {
                let remote_uri = format!("{scheme}{host}/share/image.{ext}");
                assert_eq!(
                    normalize_local_file_path(&remote_uri),
                    None,
                    "remote file URI bypassed UNC guard: {remote_uri}"
                );

                let local_uri = format!("{scheme}localhost/tmp/image.{ext}");
                assert_eq!(
                    normalize_local_file_path(&local_uri),
                    Some(PathBuf::from(format!("/tmp/image.{ext}"))),
                    "localhost file URI failed to normalize: {local_uri}"
                );
            }
        }
    }
}

#[test]
fn previewable_image_file_probe_sniffs_content_and_enforces_budgets() {
    let dir = std::env::temp_dir().join(format!("cbx-plat-preview-probe-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    let png_path = dir.join("shot.png");
    let png = image::RgbaImage::from_pixel(20, 10, image::Rgba([10, 20, 30, 255]));
    assert!(png.save_with_format(&png_path, ImageFormat::Png).is_ok());
    let png_len = std::fs::metadata(&png_path).map(|m| m.len()).unwrap_or(0);
    let probed = probe_previewable_image_file(&png_path);
    assert_eq!(
        probed
            .as_ref()
            .map(|f| (&f.path, f.format, f.width, f.height, f.byte_len)),
        Some((&png_path, EncodedImageFormat::Png, 20, 10, png_len))
    );
    let first_key = probed
        .as_ref()
        .map(PreviewableImageFile::viewport_key)
        .unwrap_or_default();
    assert!(first_key.starts_with("file-img:"));
    assert!(!first_key.contains("shot.png"));
    assert_eq!(
        read_bounded_image_file_bytes(&png_path).map(|b| b.len() as u64),
        Some(png_len)
    );

    let larger = image::RgbaImage::from_pixel(32, 16, image::Rgba([40, 50, 60, 255]));
    assert!(larger.save_with_format(&png_path, ImageFormat::Png).is_ok());
    let updated_key = probe_previewable_image_file(&png_path)
        .as_ref()
        .map(PreviewableImageFile::viewport_key)
        .unwrap_or_default();
    assert_ne!(first_key, updated_key);

    let disguised = dir.join("photo.png");
    let jpg = image::RgbImage::from_pixel(7, 5, image::Rgb([200, 100, 50]));
    assert!(jpg.save_with_format(&disguised, ImageFormat::Jpeg).is_ok());
    assert_eq!(
        probe_previewable_image_file(&disguised).map(|f| (f.format, f.width, f.height)),
        Some((EncodedImageFormat::Jpeg, 7, 5))
    );

    let too_wide = dir.join("panorama.png");
    let wide = image::GrayImage::new(MAX_IMAGE_DECODE_DIMENSION + 1, 1);
    assert!(wide.save_with_format(&too_wide, ImageFormat::Png).is_ok());
    assert_eq!(probe_previewable_image_file(&too_wide), None);

    let empty = dir.join("empty.png");
    assert!(std::fs::write(&empty, b"").is_ok());
    assert_eq!(probe_previewable_image_file(&empty), None);

    let notes = dir.join("notes.txt");
    assert!(std::fs::write(&notes, b"plain text").is_ok());
    assert_eq!(probe_previewable_image_file(&notes), None);

    let oversized = dir.join("oversized.png");
    if let Ok(f) = std::fs::File::create(&oversized) {
        assert!(f.set_len(MAX_IMAGE_FILE_READ_BYTES + 1).is_ok());
        assert_eq!(read_bounded_image_file_bytes(&oversized), None);
    }

    assert_eq!(probe_previewable_image_file(&dir.join("missing.png")), None);
    assert_eq!(
        probe_previewable_image_file(Path::new(r"\\nas-offline\design\banner.png")),
        None
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn counterexample_mime_matching_never_slices_non_ascii_advertised_formats() {
    // A hostile or quirky clipboard owner can advertise arbitrary non-ASCII "MIME" strings.
    // Byte index 5 must never be used as a &str boundary: these must return false, not panic.
    for hostile in [
        "中文",
        "ééé",
        "téxt/中文",
        "中文/plain",
        "t\u{00e9}xt/plain;charset=utf-16",
    ] {
        assert!(!mime_matches_target(hostile, "text/plain;charset=utf-8"));
        assert!(!mime_matches_target(hostile, "text/plain"));
        assert!(!mime_matches_target("text/plain;charset=utf-8", hostile));
        // Both sides non-ASCII with empty parameters reach the text/ prefix probe; byte-index
        // slicing at index 5 inside a multi-byte character used to panic here.
        assert!(mime_matches_target(hostile, hostile));
    }
    let advertised: Vec<String> = ["中文", "ééé", "téxt/plain", "text/plain;charset=utf-8"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        select_advertised_mime(&advertised, &["text/plain;charset=utf-8", "text/plain"]),
        Some("text/plain;charset=utf-8")
    );
    // ASCII prefix behaviour is unchanged: wide charsets still fail unparameterized text targets.
    assert!(mime_matches_target(
        "text/plain;charset=utf-8",
        "text/plain"
    ));
    assert!(!mime_matches_target(
        "text/plain;charset=utf-16le",
        "text/plain"
    ));
    assert!(!mime_matches_target(
        "text/plain;charset=utf-16le",
        "text/plain;charset=utf-8"
    ));
}
