use super::*;

#[test]
fn browser_copy_image_single_img_html_shells_yield_to_image_payload() {
    let chrome_html = concat!(
        "<html>\r\n<body>\r\n",
        "<!--StartFragment-->",
        "<img src=\"https://cdn.example.com/assets/hero.png?w=1200\" alt=\"Hero Banner\"/>",
        "<!--EndFragment-->\r\n</body>\r\n</html>"
    );
    assert!(!prefer_rich_text_over_image(
        Some("https://cdn.example.com/assets/hero.png?w=1200"),
        Some(chrome_html),
        None,
        true,
    ));
    assert!(!prefer_rich_text_over_image(
        Some("Hero Banner"),
        Some(chrome_html),
        None,
        true,
    ));
    assert!(prefer_rich_text_over_image(
        Some("https://cdn.example.com/assets/hero.png?w=1200"),
        Some(chrome_html),
        None,
        false,
    ));
}

#[test]
fn mixed_rich_text_selections_spreadsheets_and_rtf_stay_rich_text() {
    assert!(prefer_rich_text_over_image(
        Some("A1\tB1\n10\t20"),
        Some("<table><tr><td>A1</td><td>B1</td></tr></table>"),
        None,
        true,
    ));
    let figure_html = "<figure><img src=\"https://example.com/a.png\"><figcaption>图 1：系统架构</figcaption></figure>";
    assert!(prefer_rich_text_over_image(
        Some("图 1：系统架构"),
        Some(figure_html),
        None,
        true,
    ));
    assert!(prefer_rich_text_over_image(
        Some("Styled title"),
        Some("<img src=\"https://example.com/a.png\">"),
        Some(r"{\rtf1\ansi Styled title}"),
        true,
    ));
}

#[test]
fn normalize_html_for_clipboard_write_strips_cf_html_headers_without_double_wrapping() {
    let cf_html = concat!(
        "Version:0.9\r\n",
        "StartHTML:0000000105\r\n",
        "EndHTML:0000000240\r\n",
        "StartFragment:0000000141\r\n",
        "EndFragment:0000000204\r\n",
        "SourceURL:https://example.com\r\n",
        "<html>\r\n<body>\r\n",
        "<!--StartFragment--><b>Hello &amp; <i>World</i></b><!--EndFragment-->\r\n",
        "</body>\r\n</html>"
    );
    assert_eq!(
        normalize_html_for_clipboard_write(cf_html),
        "<b>Hello &amp; <i>World</i></b>"
    );

    let double_wrapped = format!(
        "Version:0.9\r\nStartHTML:0000000097\r\nEndHTML:0000000500\r\nStartFragment:0000000133\r\nEndFragment:0000000460\r\n<html><body><!--StartFragment-->{cf_html}<!--EndFragment--></body></html>"
    );
    assert_eq!(
        normalize_html_for_clipboard_write(&double_wrapped),
        "<b>Hello &amp; <i>World</i></b>"
    );

    let plain_html = "<p>Version:0.9 StartHTML:0000000105</p>";
    assert_eq!(normalize_html_for_clipboard_write(plain_html), plain_html);
}

#[test]
fn extract_visible_text_and_ghost_detection_handle_html_and_rtf() {
    let cf_html = concat!(
        "Version:0.9\r\n",
        "StartHTML:0000000105\r\n",
        "EndHTML:0000000300\r\n",
        "StartFragment:0000000141\r\n",
        "EndFragment:0000000270\r\n",
        "<html><head><style>.a{color:red}</style></head><body>",
        "<!--StartFragment--><div>Hello &amp; &#x4E2D;&#25991;<br>Line 2</div><!--EndFragment-->",
        "</body></html>"
    );
    assert_eq!(
        extract_visible_text_from_html(cf_html),
        Some("Hello & 中文\nLine 2".to_owned())
    );

    let ghost_html = "<html><head><style>body { color: red; }</style></head><body><!--StartFragment--><p>&nbsp;  </p><br><!--EndFragment--></body></html>";
    assert!(!has_substantive_html(ghost_html));
    assert!(has_substantive_html("<div><b>Hello</b></div>"));

    let ghost_rtf = r"{\rtf1\ansi\deff0 {\fonttbl{\f0 Arial;}} {\colortbl;\red0\green0\blue0;} \par \tab \'20 \'a0 }";
    assert!(!has_substantive_rtf(ghost_rtf));
    assert!(has_substantive_rtf(r"{\rtf1\ansi Hello}"));
    assert!(has_substantive_rtf(r"{\rtf1\ansi \u20013?}"));
}

#[test]
fn cf_html_wrapper_and_uri_list_codec_preserve_exact_utf8_offsets_and_paths() {
    let snippet = "<p>你好 &amp; <b>ClipboardX</b></p>";
    let wrapped = wrap_windows_cf_html(snippet);
    assert_eq!(normalize_html_for_clipboard_write(&wrapped), snippet);
    assert!(
        wrapped
            .as_bytes()
            .get(105..)
            .is_some_and(|b| b.starts_with(b"<html>"))
    );

    let paths = vec![
        "/home/alice/My Photos/截图 01.png".to_owned(),
        "//nas-offline/design/hero.png".to_owned(),
    ];
    let encoded = encode_uri_list_paths(&paths);
    let parsed = parse_uri_list_paths(&format!("# comment\r\n{encoded}"));
    assert_eq!(parsed, paths);
}

#[test]
fn counterexample_posix_literal_backslash_encodes_as_percent_5c_without_splitting_dirs() {
    // Reproduces Linux filename `/tmp/a\b` being misencoded as `/tmp/a/b`, plus significant
    // trailing spaces and colon-prefixed relative names that must not trigger Windows rules.
    let posix_paths = vec![
        r"/tmp/a\b".to_owned(),
        r"/home/alice/dir/foo\bar baz.png".to_owned(),
        r"/c:literal\file".to_owned(),
        "/tmp/trailing ".to_owned(),
    ];
    let encoded = encode_uri_list_paths(&posix_paths);
    assert_eq!(
        encoded,
        "file:///tmp/a%5Cb\r\nfile:///home/alice/dir/foo%5Cbar%20baz.png\r\nfile:///c%3Aliteral%5Cfile\r\nfile:///tmp/trailing%20\r\n"
    );
    assert_eq!(parse_uri_list_paths(&encoded), posix_paths);

    assert!(!is_windows_style_file_path(r"a:b\c"));
    assert_eq!(
        encode_local_path_to_file_uri(r"a:b\c"),
        Some("file:///a%3Ab%5Cc".to_owned())
    );

    // Windows drive and UNC paths still normalize directory separators to `/`.
    let win_paths = vec![
        r"C:\Users\Alice\My Pic.png".to_owned(),
        r"\\192.168.1.10\share\a b.txt".to_owned(),
    ];
    let win_encoded = encode_uri_list_paths(&win_paths);
    assert_eq!(
        win_encoded,
        "file:///C:/Users/Alice/My%20Pic.png\r\nfile://192.168.1.10/share/a%20b.txt\r\n"
    );
}

#[test]
fn property_posix_uri_list_roundtrip_preserves_backslashes_spaces_colons_and_unicode() {
    const SEGMENTS: &[&str] = &[
        "a\\b",
        "back\\\\double",
        "12:30",
        "c:root",
        "space name",
        "100%real",
        "截图_中文",
        "a,b;c#d",
    ];

    let mut seed: u64 = 0x2026_1211_3030_5C5C;
    for _ in 0..256 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let seg1 = SEGMENTS[(seed as usize) % SEGMENTS.len()];
        let seg2 = SEGMENTS[((seed >> 8) as usize) % SEGMENTS.len()];
        let path = format!("/{seg1}/{seg2}");
        let encoded = encode_uri_list_paths(std::slice::from_ref(&path));
        assert!(
            !encoded.contains('\\'),
            "raw backslash leaked into URI: {encoded}"
        );
        assert_eq!(
            encoded.matches("%5C").count(),
            path.matches('\\').count(),
            "backslash count mismatch for {path} -> {encoded}"
        );
        assert_eq!(parse_uri_list_paths(&encoded), vec![path]);
    }
}

#[test]
fn counterexample_file_uri_handles_percent_encoded_drive_colon_case_and_posix_colons() {
    // Percent-encoded Windows drive colons (`%3A`/`%3a`) and uppercase scheme/authority
    // must decode identically to standard `file:///C:/...` paths without leaving a bogus `/`.
    assert_eq!(
        decode_file_uri_path("file:///C%3A/Users/Alice/My%20Pic.png"),
        Some("C:/Users/Alice/My Pic.png".to_owned())
    );
    assert_eq!(
        decode_file_uri_path("FILE://LOCALHOST/d%3a/docs/report.pdf"),
        Some("d:/docs/report.pdf".to_owned())
    );
    assert_eq!(
        decode_file_uri_path("File://LocalHost/Users/alice/shot%201.png"),
        Some("/Users/alice/shot 1.png".to_owned())
    );

    // POSIX filenames containing colons at index 1 must keep their leading `/` because they
    // are not Windows drive-letter paths.
    assert_eq!(
        decode_file_uri_path("file:///1:2.png"),
        Some("/1:2.png".to_owned())
    );
    assert_eq!(
        decode_file_uri_path("file:///a:b/test.png"),
        Some("/a:b/test.png".to_owned())
    );

    // Remote file URI authority preserves the `//` UNC prefix and bare authority-only URIs
    // degrade cleanly instead of emitting broken relative paths.
    assert_eq!(
        decode_file_uri_path("FILE://fileserver/share/a%20b.png"),
        Some("//fileserver/share/a b.png".to_owned())
    );
    assert_eq!(decode_file_uri_path("file://"), None);
    assert_eq!(decode_file_uri_path("file://localhost"), None);

    // Uppercase `FILE://` inputs passed to the encoder must not be double-wrapped.
    assert_eq!(
        encode_local_path_to_file_uri("FILE:///tmp/already.txt"),
        Some("FILE:///tmp/already.txt".to_owned())
    );
}

#[test]
fn counterexample_rfc8089_4_and_5_slash_and_ipv6_unc_uris_stay_blocked_after_decode() {
    use crate::is_network_unc_path;

    let cases = [
        (
            "file:////nas-offline/design/hero%201.png",
            "//nas-offline/design/hero 1.png",
        ),
        (
            "FILE://///nas-offline/design/hero%201.png",
            "//nas-offline/design/hero 1.png",
        ),
        (
            "file:///%2Fnas-offline/design/hero.png",
            "//nas-offline/design/hero.png",
        ),
        (
            "file:///%2F%2Fnas-offline/design/hero.png",
            "//nas-offline/design/hero.png",
        ),
        (
            "file://[2001:db8::1]/share/spec%201.pdf",
            "//[2001:db8::1]/share/spec 1.pdf",
        ),
        (
            "file:////[2001:db8::1]/share/spec%201.pdf",
            "//[2001:db8::1]/share/spec 1.pdf",
        ),
        (
            "file://///[2001:db8::1]/share/spec%201.pdf",
            "//[2001:db8::1]/share/spec 1.pdf",
        ),
        (
            "file://///?/UNC/nas-offline/share/a.png",
            "//?/UNC/nas-offline/share/a.png",
        ),
    ];

    for (uri, expected_decoded) in cases {
        assert!(
            is_network_unc_path(uri),
            "raw URI must be blocked as UNC: {uri}"
        );
        let decoded = decode_file_uri_path(uri);
        assert_eq!(decoded.as_deref(), Some(expected_decoded), "uri={uri}");
        assert!(
            is_network_unc_path(expected_decoded),
            "decoded path must stay blocked as UNC: {expected_decoded}"
        );
    }
}

#[test]
fn counterexample_file_uri_and_unc_agree_on_mixed_slashes_localhost_unc_and_drive_authorities() {
    use crate::is_network_unc_path;

    // `file://C:/...` is classified as a local drive path and must decode to `C:/...`
    // rather than `//C:/...`.
    assert_eq!(
        decode_file_uri_path("file://C:/Users/Alice/My%20Pic.png"),
        Some("C:/Users/Alice/My Pic.png".to_owned())
    );
    assert_eq!(
        decode_file_uri_path("file://C%3A/Users/Alice/My%20Pic.png"),
        Some("C:/Users/Alice/My Pic.png".to_owned())
    );

    // Bare remote authorities without a share segment cannot be opened as files and return None.
    assert_eq!(decode_file_uri_path("file://nas-offline"), None);
    assert_eq!(decode_file_uri_path("file://nas-offline/"), None);

    // Mixed slashes, `file://localhost//...`, encoded `%5C%5C`, `%3F`, and `%2F` prefixes must
    // preserve identical UNC classification before and after decoding.
    let cases = [
        (
            "file://localhost//nas-offline/share/a.png",
            "//nas-offline/share/a.png",
            true,
        ),
        (
            "file://localhost///nas-offline/share/a.png",
            "//nas-offline/share/a.png",
            true,
        ),
        (
            r"file:////nas-offline\share\a.png",
            r"//nas-offline\share\a.png",
            true,
        ),
        (
            r"file://///nas-offline\share\a.png",
            r"//nas-offline\share\a.png",
            true,
        ),
        (
            "file:////%3F/UNC/nas-offline/share/a.png",
            "//?/UNC/nas-offline/share/a.png",
            true,
        ),
        (
            "file://localhost.evil.com/share/a.png",
            "//localhost.evil.com/share/a.png",
            true,
        ),
        (
            "file:////%3F/C:/Users/Alice/a.png",
            "//?/C:/Users/Alice/a.png",
            false,
        ),
        ("file:///%5C%5C%20", r"/\\ ", false),
        (
            "file://%2Fnas-offline/share/a.png",
            "/nas-offline/share/a.png",
            false,
        ),
        (
            "file://%2F%2Fnas-offline/share/a.png",
            "//nas-offline/share/a.png",
            true,
        ),
    ];

    for (uri, expected_decoded, expected_unc) in cases {
        assert_eq!(
            is_network_unc_path(uri),
            expected_unc,
            "raw UNC mismatch for {uri}"
        );
        let decoded = decode_file_uri_path(uri);
        assert_eq!(decoded.as_deref(), Some(expected_decoded), "uri={uri}");
        assert_eq!(
            is_network_unc_path(expected_decoded),
            expected_unc,
            "decoded UNC mismatch for {expected_decoded}"
        );
    }
}

#[test]
fn property_unc_classification_is_invariant_across_file_uri_decoding() {
    use crate::is_network_unc_path;

    let schemes = ["file://", "FILE://", "File://"];
    let authorities = ["", "localhost", "LOCALHOST"];
    let slash_prefixes = ["/", "//", "///", "/%2F", "%2F", "%2F%2F", "/%2F%2F"];
    let tails = [
        "Users/alice/shot%201.png",
        "C:/Users/alice/shot%201.png",
        "C%3A/Users/alice/shot%201.png",
        "?/C:/Users/alice/a.png",
        "%3F/C:/Users/alice/a.png",
        "./PhysicalDrive0",
        "%2E/PhysicalDrive0",
        "?/UNC/nas-offline/share/a.png",
        "%3F/UNC/nas-offline/share/a.png",
        r"?\UNC\nas-offline\share\a.png",
        "nas-offline/share/a.png",
        r"nas-offline\share\a.png",
        "[2001:db8::1]/share/a.png",
        "%5C%5Cnas-offline%5Cshare%5Ca.png",
        "%5C%5C%3F%5CC:%5CUsers%5Ca.png",
        "%5C%5C%3F%5CUNC%5Cnas%5Cshare%5Ca.png",
    ];

    let mut tested = 0usize;
    for &scheme in &schemes {
        for &auth in &authorities {
            for &slashes in &slash_prefixes {
                for &tail in &tails {
                    let uri = format!("{scheme}{auth}{slashes}{tail}");
                    if let Some(decoded) = decode_file_uri_path(&uri) {
                        assert_eq!(
                            is_network_unc_path(&uri),
                            is_network_unc_path(&decoded),
                            "UNC classification diverged between raw `{uri}` and decoded `{decoded}`"
                        );
                        tested += 1;
                    }
                }
            }
        }
        for &direct_tail in &[
            "C:/Users/alice/a.png",
            "C%3A/Users/alice/a.png",
            "nas-offline/share/a.png",
            r"nas-offline\share\a.png",
            "[2001:db8::1]/share/a.png",
            "localhost.evil.com/share/a.png",
        ] {
            let uri = format!("{scheme}{direct_tail}");
            let decoded = decode_file_uri_path(&uri);
            assert!(decoded.is_some(), "expected decodable URI: {uri}");
            if let Some(path) = decoded {
                assert_eq!(
                    is_network_unc_path(&uri),
                    is_network_unc_path(&path),
                    "UNC classification diverged between raw `{uri}` and decoded `{path}`"
                );
                tested += 1;
            }
        }
    }
    assert!(tested > 900);
}

#[test]
fn property_rfc8089_file_uri_case_and_colon_encoding_invariants() {
    const SCHEMES: &[&str] = &["file://", "FILE://", "File://"];
    const AUTH_PREFIXES: &[&str] = &["/", "localhost/", "LOCALHOST/", "LocalHost/"];
    const COLONS: &[&str] = &[":", "%3A", "%3a"];
    const DRIVES: &[char] = &['C', 'D', 'z', 'a'];
    const TAILS: &[&str] = &["Users/Alice/a%20b.png", "dir/sub/file.txt", ""];

    for &scheme in SCHEMES {
        for &auth in AUTH_PREFIXES {
            for &drive in DRIVES {
                for &colon in COLONS {
                    for &tail in TAILS {
                        let uri = if tail.is_empty() {
                            format!("{scheme}{auth}{drive}{colon}")
                        } else {
                            format!("{scheme}{auth}{drive}{colon}/{tail}")
                        };
                        let expected = if tail.is_empty() {
                            format!("{drive}:")
                        } else {
                            format!("{drive}:/{}", percent_decode_bytes(tail))
                        };
                        assert_eq!(
                            decode_file_uri_path(&uri),
                            Some(expected.clone()),
                            "mismatch for {uri}"
                        );
                        assert_eq!(parse_uri_list_paths(&uri), vec![expected]);
                    }
                }
            }
        }
    }
}
