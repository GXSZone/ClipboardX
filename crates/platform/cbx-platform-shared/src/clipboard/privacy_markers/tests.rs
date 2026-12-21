use super::*;

#[test]
fn windows_privacy_rules_distinguish_presence_only_and_dword_zero_semantics() {
    assert_eq!(
        windows_privacy_rule_kind(WIN_FORMAT_EXCLUDE_MONITOR),
        Some(WindowsPrivacyRuleKind::PresenceOnly)
    );
    assert_eq!(
        windows_privacy_rule_kind(WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE),
        Some(WindowsPrivacyRuleKind::PresenceOnly)
    );
    assert_eq!(
        windows_privacy_rule_kind(WIN_FORMAT_CAN_INCLUDE_IN_HISTORY),
        Some(WindowsPrivacyRuleKind::ZeroDwordMeansConfidential)
    );
    assert_eq!(
        windows_privacy_rule_kind(WIN_FORMAT_CAN_UPLOAD_TO_CLOUD),
        None
    );
    assert_eq!(windows_privacy_rule_kind("CF_UNICODETEXT"), None);

    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_EXCLUDE_MONITOR,
        None
    ));
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE,
        Some(1)
    ));
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        Some(0)
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        Some(1)
    ));
    // Missing/unreadable DWORD payload must fail closed as confidential.
    assert!(is_windows_confidential_format_value(
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
        None
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
        Some(0)
    ));
    assert!(!is_windows_confidential_format_value(
        WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
        Some(1)
    ));
}

#[test]
fn macos_and_linux_confidential_markers_match_all_known_password_managers() {
    for uti in MACOS_CONFIDENTIAL_PASTEBOARD_TYPES {
        assert!(is_macos_confidential_pasteboard_type(uti));
    }
    assert!(!is_macos_confidential_pasteboard_type(
        "public.utf8-plain-text"
    ));

    for target in LINUX_CONFIDENTIAL_TARGET_NAMES {
        assert!(is_linux_confidential_target_name(target));
    }
    assert!(is_linux_confidential_target_name(
        "X-KDE-PASSWORDMANAGERHINT"
    ));
    assert!(!is_linux_confidential_target_name("UTF8_STRING"));
    assert!(!is_linux_confidential_target_name("text/plain"));
}

#[test]
fn emitted_confidential_markers_roundtrip_into_read_detectors_on_all_platforms() {
    let win_markers = windows_emitted_confidential_markers();
    assert_eq!(win_markers.len(), 4);
    for marker in win_markers {
        let dword = (marker.payload.len() >= 4).then(|| {
            u32::from_le_bytes([
                marker.payload[0],
                marker.payload[1],
                marker.payload[2],
                marker.payload[3],
            ])
        });
        let expected_read_confidential = !marker
            .format_name
            .eq_ignore_ascii_case(WIN_FORMAT_CAN_UPLOAD_TO_CLOUD);
        assert_eq!(
            is_windows_confidential_format_value(marker.format_name, dword),
            expected_read_confidential,
            "emitted Windows marker `{}` read-side confidentiality must match policy",
            marker.format_name
        );
        assert!(
            is_forbidden_native_raw_format(marker.format_name),
            "emitted Windows marker `{}` must never be captured as raw native format",
            marker.format_name
        );
    }

    let mac_markers = macos_emitted_confidential_markers();
    assert_eq!(
        mac_markers.len(),
        MACOS_EMITTED_CONFIDENTIAL_PASTEBOARD_TYPES.len()
    );
    for marker in mac_markers {
        assert!(
            is_macos_confidential_pasteboard_type(marker.format_name),
            "emitted macOS marker `{}` must be recognized by read side",
            marker.format_name
        );
        assert!(is_forbidden_native_raw_format(marker.format_name));
    }

    let linux_markers = linux_x11_emitted_confidential_markers();
    assert_eq!(linux_markers.len(), 1);
    assert_eq!(linux_markers[0].payload, b"secret");
    for marker in linux_markers {
        assert!(
            is_linux_confidential_target_name(marker.format_name),
            "emitted Linux marker `{}` must be recognized by read side",
            marker.format_name
        );
        assert!(is_forbidden_native_raw_format(marker.format_name));
    }
}

#[test]
fn private_browser_and_password_extension_titles_are_detected_accurately() {
    assert!(is_private_browser_window_title(
        "msedge.exe",
        Some("GitHub - [InPrivate] - Microsoft\u{200B} Edge")
    ));
    assert!(is_private_browser_window_title(
        "Google Chrome",
        Some("New Tab - Google Chrome (Incognito)")
    ));
    assert!(is_private_browser_window_title(
        "chrome",
        Some("银行登录 - 无痕模式 - Google Chrome")
    ));
    assert!(is_private_browser_window_title(
        "firefox",
        Some("Mozilla Firefox Private Browsing")
    ));
    assert!(is_private_browser_window_title(
        "Safari",
        Some("隐私浏览 — Safari")
    ));
    assert!(is_private_browser_window_title(
        "Brave Browser",
        Some("New Private Tab - Brave (Private)")
    ));
    assert!(is_private_browser_window_title(
        "Vivaldi",
        Some("隐私窗口 - Vivaldi")
    ));
    assert!(is_private_browser_window_title(
        "Arc",
        Some("Private Window - Arc")
    ));
    assert!(is_private_browser_window_title(
        "Opera",
        Some("Private Browsing - Opera")
    ));
    assert!(is_private_browser_window_title(
        "chrome",
        Some("Bitwarden - Extension")
    ));
    assert!(is_private_browser_window_title("msedge", Some("1Password")));
    assert!(!is_private_browser_window_title(
        "chrome",
        Some("GitHub - GXSZone/ClipboardX")
    ));
    assert!(!is_private_browser_window_title(
        "Code",
        Some("incognito_test.rs - ClipboardX - Visual Studio Code")
    ));
    assert!(!is_private_browser_window_title("chrome", None));
}

#[test]
fn heavy_deferred_design_formats_and_app_read_backoffs_match_spec() {
    for fmt in [
        "Adobe Photoshop Image",
        "com.adobe.photoshop.clipboard",
        "Adobe Illustrator",
        "com.adobe.illustrator.aicb",
        "AICB",
        "Adobe InDesign",
        "com.adobe.indesign.snippet",
        "AutoCAD.r24",
        "com.autodesk.autocad.dwg",
    ] {
        assert!(is_heavy_deferred_design_format(fmt));
    }
    for normal in [
        "CF_UNICODETEXT",
        "PNG",
        "image/png",
        "text/html",
        "HTML Format",
    ] {
        assert!(!is_heavy_deferred_design_format(normal));
    }

    assert!(has_delay_saving_format(&[
        "PNG".to_owned(),
        "DelaySavingData".to_owned(),
    ]));
    assert!(!has_delay_saving_format(&["PNG".to_owned()]));

    for app in [
        "mstsc.exe",
        "rdpclip",
        "vmware.exe",
        "VirtualBox",
        "wfica32.exe",
        "Citrix Workspace",
        "AnyDesk",
        "rustdesk",
        "ToDesk.exe",
    ] {
        assert_eq!(clipboard_read_backoff_ms_for_app(app), 80, "app={app}");
    }
    for app in ["SnippingTool.exe", "ScreenClippingHost", "ScreenSketch.exe"] {
        assert_eq!(clipboard_read_backoff_ms_for_app(app), 100, "app={app}");
    }
    for app in ["soffice.bin", "soffice.exe", "scalc"] {
        assert_eq!(clipboard_read_backoff_ms_for_app(app), 60, "app={app}");
    }
    assert_eq!(clipboard_read_backoff_ms_for_app("Code.exe"), 0);
    assert_eq!(clipboard_read_backoff_ms_for_app("Notepad"), 0);
    assert_eq!(clipboard_read_backoff_ms_for_app(""), 0);
}

#[test]
fn forbidden_native_raw_format_blacklist_blocks_canonical_ole_gdi_shell_and_privacy_types() {
    assert!(is_forbidden_native_raw_format(""));
    assert!(is_forbidden_native_raw_format("   "));

    for canonical in CANONICAL_HANDLED_CLIPBOARD_FORMATS {
        assert!(
            is_forbidden_native_raw_format(canonical),
            "canonical format `{canonical}` must be excluded"
        );
        assert!(
            is_forbidden_native_raw_format(&canonical.to_ascii_lowercase()),
            "lowercase canonical format `{canonical}` must be excluded"
        );
    }
    assert!(is_forbidden_native_raw_format("text/plain;charset=utf-8"));
    assert!(is_forbidden_native_raw_format("TEXT/HTML; charset=UTF-8"));

    for hazardous in HAZARDOUS_NATIVE_CLIPBOARD_FORMATS {
        assert!(
            is_forbidden_native_raw_format(hazardous),
            "hazardous format `{hazardous}` must be blocked"
        );
        assert!(
            is_forbidden_native_raw_format(&hazardous.to_ascii_uppercase()),
            "uppercase hazardous format `{hazardous}` must be blocked"
        );
    }

    for fmt in WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS
        .iter()
        .chain(WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS.iter())
        .chain(MACOS_CONFIDENTIAL_PASTEBOARD_TYPES.iter())
        .chain(LINUX_CONFIDENTIAL_TARGET_NAMES.iter())
    {
        assert!(
            is_forbidden_native_raw_format(fmt),
            "confidential marker `{fmt}` must be blocked"
        );
    }
    assert!(is_forbidden_native_raw_format("Adobe Photoshop Image"));
    assert!(is_forbidden_native_raw_format("com.autodesk.autocad.dwg"));

    for safe_custom in [
        "Biff12",
        "Biff8",
        "XML Spreadsheet",
        "Csv",
        "Art::GVML ClipFormat",
        "ClipboardX.Spreadsheet.Biff12",
        "com.apple.iWork.TSPNativeData",
    ] {
        assert!(
            !is_forbidden_native_raw_format(safe_custom),
            "safe productivity format `{safe_custom}` must be permitted"
        );
    }
}

#[test]
fn native_format_budget_collector_enforces_blacklist_dedup_16mib_single_and_32mib_total_caps() {
    let mut collector = NativeFormatBudgetCollector::new(OsKind::Windows);
    assert!(collector.is_empty());
    assert_eq!(collector.os_kind(), OsKind::Windows);
    assert_eq!(
        collector.remaining_budget_bytes(),
        MAX_TOTAL_NATIVE_BATCH_BYTES
    );

    // Reject empty names, empty byte slices, canonical formats, and hazardous OLE formats.
    assert!(!collector.try_push("", vec![1, 2, 3]));
    assert!(!collector.try_push("   ", vec![1, 2, 3]));
    assert!(!collector.try_push("Biff12", Vec::new()));
    assert!(!collector.try_push("ObjectLink", vec![1, 2, 3]));
    assert!(!collector.try_push("objectlink", vec![1, 2, 3]));
    assert!(!collector.try_push("DataObject", vec![4, 5, 6]));
    assert!(!collector.try_push("HTML Format", b"<p>dup</p>".to_vec()));
    assert!(!collector.try_push(WIN_FORMAT_EXCLUDE_MONITOR, vec![1]));
    assert!(collector.is_empty());

    // Accept safe spreadsheet formats and enforce case-insensitive deduplication.
    assert!(collector.try_push("  Biff12  ", vec![0xB1, 0xFF, 0x12]));
    assert!(!collector.try_push("biff12", vec![0x99]));
    assert!(!collector.can_accept_name("BIFF12"));
    assert!(collector.try_push("XML Spreadsheet", b"<Workbook/>".to_vec()));
    assert_eq!(collector.len(), 2);
    assert_eq!(collector.total_bytes(), 3 + b"<Workbook/>".len());

    // Single-format > 16 MiB must be skipped without aborting subsequent valid formats.
    let mut cap_collector = NativeFormatBudgetCollector::new(OsKind::Windows);
    assert!(!cap_collector.can_accept_len(MAX_SINGLE_NATIVE_FORMAT_BYTES + 1));
    assert!(!cap_collector.try_push(
        "Oversized.CadBlob",
        vec![0x11; MAX_SINGLE_NATIVE_FORMAT_BYTES + 1]
    ));
    assert!(cap_collector.is_empty());

    // Exact 16 MiB single format succeeds.
    assert!(cap_collector.try_push("Biff12", vec![0x22; MAX_SINGLE_NATIVE_FORMAT_BYTES]));
    assert_eq!(cap_collector.total_bytes(), MAX_SINGLE_NATIVE_FORMAT_BYTES);
    assert_eq!(
        cap_collector.remaining_budget_bytes(),
        MAX_TOTAL_NATIVE_BATCH_BYTES - MAX_SINGLE_NATIVE_FORMAT_BYTES
    );

    // Add 12 MiB (cumulative 28 MiB), then verify an 8 MiB format is skipped due to total
    // 32 MiB cap while a trailing 4 MiB format still fits to reach exact 32 MiB.
    let twelve_mib = 12 * 1024 * 1024;
    let eight_mib = 8 * 1024 * 1024;
    let four_mib = 4 * 1024 * 1024;
    assert!(cap_collector.try_push("XML Spreadsheet", vec![0x33; twelve_mib]));
    assert!(!cap_collector.can_accept_len(eight_mib));
    assert!(!cap_collector.try_push("TooLargeForRemainder", vec![0x44; eight_mib]));
    assert!(cap_collector.can_accept_len(four_mib));
    assert!(cap_collector.try_push("Csv", vec![0x55; four_mib]));
    assert_eq!(cap_collector.total_bytes(), MAX_TOTAL_NATIVE_BATCH_BYTES);
    assert_eq!(cap_collector.remaining_budget_bytes(), 0);
    assert!(!cap_collector.can_accept_len(1));
    assert!(!cap_collector.try_push("ExtraOneByte", vec![0x66]));

    let out = cap_collector.finish();
    assert_eq!(out.len(), 3);
    assert_eq!(out[0].format_name, "Biff12");
    assert_eq!(out[1].format_name, "XML Spreadsheet");
    assert_eq!(out[2].format_name, "Csv");
}

#[test]
fn counterexample_office_and_wps_apps_receive_cooperative_120ms_read_backoff() {
    for app in [
        "EXCEL.EXE",
        "C:\\Program Files\\Microsoft Office\\root\\Office16\\EXCEL.EXE",
        "wps.exe",
        "et.exe",
        "WINWORD.EXE",
        "com.microsoft.Excel",
    ] {
        assert_eq!(
            clipboard_read_backoff_ms_for_app(app),
            120,
            "expected 120ms backoff for {app}"
        );
    }
    assert_eq!(clipboard_read_backoff_ms_for_app("notepad.exe"), 0);
}

#[test]
fn property_deferred_word_link_formats_require_both_link_source_and_object_link() {
    assert!(has_deferred_word_link_formats(&[
        "CF_UNICODETEXT".to_owned(),
        "Link Source".to_owned(),
        "ObjectLink".to_owned(),
    ]));
    assert!(has_deferred_word_link_formats(&[
        "com.microsoft.Link-Source".to_owned(),
        "com.microsoft.ObjectLink".to_owned(),
    ]));
    for incomplete in [
        vec!["Link Source".to_owned()],
        vec!["ObjectLink".to_owned()],
        vec!["Adobe Photoshop Image".to_owned(), "PNG".to_owned()],
        Vec::new(),
    ] {
        assert!(!has_deferred_word_link_formats(&incomplete));
    }
}

#[test]
fn counterexample_multilingual_private_windows_and_extended_browsers_are_suppressed() {
    for (app, title) in [
        ("chrome.exe", "新分頁 (無痕) - Google Chrome"),
        ("firefox", "新規プライベートウィンドウ — Mozilla Firefox"),
        ("chrome", "시크릿 탭 - Chrome"),
        ("chromium", "Neuer Inkognito-Tab - Chromium"),
        ("firefox", "Navigation privée - Firefox"),
        ("msedge.exe", "Nueva ventana de incógnito - Edge"),
        ("yandex.exe", "Режим инкогнито - Yandex"),
        ("qqbrowser.exe", "无痕窗口 - QQ浏览器"),
        ("floorp", "Private Browsing — Floorp"),
    ] {
        assert!(
            is_private_browser_window_title(app, Some(title)),
            "expected private session detection for ({app}, {title})"
        );
    }
    assert!(!is_private_browser_window_title(
        "notepad.exe",
        Some("notes about incognito mode")
    ));
}
