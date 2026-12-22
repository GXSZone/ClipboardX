use super::*;

#[test]
fn x11_claim_target_map_populates_dual_channel_image_and_staged_file_uris() {
    let png_bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02];
    let payload = ClipboardPayload::Image {
        png_bytes: png_bytes.clone(),
        width: 16,
        height: 16,
    };

    // Without staged paths, only `image/png` is advertised.
    let image_only = build_x11_claim_target_map(&payload, &[], &[], ClipboardSensitivity::Standard);
    assert_eq!(image_only.len(), 1);
    assert_eq!(image_only.get("image/png"), Some(&png_bytes));
    assert!(!image_only.contains_key("text/uri-list"));
    assert!(!image_only.contains_key("x-special/gnome-copied-files"));

    // Blank staged paths must not emit empty URI targets.
    let blank_staged = build_x11_claim_target_map(
        &payload,
        &[],
        &["   ".to_owned()],
        ClipboardSensitivity::Standard,
    );
    assert_eq!(blank_staged.len(), 1);
    assert_eq!(blank_staged.get("image/png"), Some(&png_bytes));

    // With staged file path and a Linux native raw format, all targets coexist in one claim map.
    let staged = vec!["/tmp/cbx_staging/clip image 01.png".to_owned()];
    let custom_native = vec![
        CapturedNativeFormat {
            os_kind: OsKind::Linux,
            format_name: "application/x-cbx-meta".to_owned(),
            bytes: vec![0xAA, 0xBB],
        },
        CapturedNativeFormat {
            os_kind: OsKind::Windows,
            format_name: "Biff12".to_owned(),
            bytes: vec![0xCC],
        },
    ];
    let dual_map = build_x11_claim_target_map(
        &payload,
        &custom_native,
        &staged,
        ClipboardSensitivity::Standard,
    );
    assert_eq!(dual_map.get("image/png"), Some(&png_bytes));
    assert_eq!(
        dual_map.get("text/uri-list"),
        Some(&b"file:///tmp/cbx_staging/clip%20image%2001.png\r\n".to_vec())
    );
    assert_eq!(
        dual_map.get("x-special/gnome-copied-files"),
        Some(&b"copy\nfile:///tmp/cbx_staging/clip%20image%2001.png".to_vec())
    );
    assert_eq!(
        dual_map.get("application/x-cbx-meta"),
        Some(&vec![0xAA, 0xBB])
    );
    assert!(!dual_map.contains_key("Biff12"));
    assert!(!dual_map.contains_key("x-kde-passwordManagerHint"));

    // Multi-file `Files` claims must emit LF-only `x-special/gnome-copied-files` without CR.
    let files_payload = ClipboardPayload::Files {
        paths: vec![
            "/tmp/dir/first file.png".to_owned(),
            "/tmp/dir/second.txt".to_owned(),
        ],
    };
    let files_map =
        build_x11_claim_target_map(&files_payload, &[], &[], ClipboardSensitivity::Standard);
    assert_eq!(
        files_map.get("x-special/gnome-copied-files"),
        Some(&b"copy\nfile:///tmp/dir/first%20file.png\nfile:///tmp/dir/second.txt".to_vec())
    );

    // Confidential text claims must atomically include `x-kde-passwordManagerHint = "secret"`.
    let secret_payload = ClipboardPayload::Text {
        plain: "vault-secret-123".to_owned(),
    };
    let std_text =
        build_x11_claim_target_map(&secret_payload, &[], &[], ClipboardSensitivity::Standard);
    assert!(!std_text.contains_key("x-kde-passwordManagerHint"));
    let conf_text = build_x11_claim_target_map(
        &secret_payload,
        &[],
        &[],
        ClipboardSensitivity::Confidential,
    );
    assert_eq!(
        conf_text.get("UTF8_STRING"),
        Some(&b"vault-secret-123".to_vec())
    );
    assert_eq!(
        conf_text.get("x-kde-passwordManagerHint"),
        Some(&b"secret".to_vec())
    );
    assert!(
        conf_text
            .keys()
            .any(|k| is_linux_confidential_target_name(k))
    );

    // Self-owner filter ignores our own Selection owner window while never suppressing
    // uninitialized (`0`) or external owner handles.
    assert!(!is_self_selection_owner(0, 0));
    assert!(!is_self_selection_owner(0x420001, 0));
    assert!(is_self_selection_owner(0x420001, 0x420001));
    assert!(!is_self_selection_owner(0x420002, 0x420001));
}
