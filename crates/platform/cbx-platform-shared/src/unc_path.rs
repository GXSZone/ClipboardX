//! Cross-platform UNC / RFC 8089 remote file URI detection preventing blocking SMB probes on
//! unreachable network shares during clipboard, drag, and file preview inspection.

/// Returns `true` when `raw` points to a Windows/SMB UNC network share (`\\server\share...`,
/// `//server/share...`, `\\?\UNC\server\share...`, RFC 8089 2/4/5-slash remote `file://` URIs
/// including IPv6 literal hosts such as `file://[2001:db8::1]/share...`) whose synchronous
/// `metadata()` / `exists()` / `is_file()` probes can stall threads for 20-60 seconds when the
/// remote host or NAS is unreachable.
///
/// Local drive extended paths (`\\?\C:\...`), local device paths (`\\.\...`), and local `file:///`
/// or `file://localhost/` URIs return `false`.
pub fn is_network_unc_path(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.len() < 3 || trimmed.contains('\n') || trimmed.contains('\r') {
        return false;
    }

    if let Some(rest) = strip_ascii_prefix_ci(trimmed, "file://") {
        let normalized_rest = if let Some(after_local) = strip_ascii_prefix_ci(rest, "localhost") {
            if after_local.is_empty() {
                return false;
            }
            if strip_uri_slash(after_local).is_some() {
                after_local
            } else {
                rest
            }
        } else {
            rest
        };

        if let Some(after_third) = strip_uri_slash(normalized_rest) {
            if let Some(after_fourth) = strip_uri_slash(after_third) {
                if let Some(after_fifth) = strip_uri_slash(after_fourth) {
                    if strip_uri_slash(after_fifth).is_some() {
                        return false;
                    }
                    return is_unc_remote_tail(after_fifth);
                }
                return is_unc_remote_tail(after_fourth);
            }
            return false;
        }
        let host = split_first_uri_segment(normalized_rest).0;
        return !host.is_empty()
            && !host.eq_ignore_ascii_case("localhost")
            && !is_windows_drive_token(host);
    }

    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && is_path_sep(bytes[0]) && is_path_sep(bytes[1]) {
        let rest = &trimmed[2..];
        if rest.is_empty() || rest.as_bytes().first().copied().is_some_and(is_path_sep) {
            return false;
        }
        if let Some(after_q) = rest.strip_prefix('?')
            && after_q.as_bytes().first().copied().is_some_and(is_path_sep)
        {
            let device_tail = &after_q[1..];
            if let Some(unc_tail) = strip_ascii_prefix_ci(device_tail, "UNC")
                && unc_tail
                    .as_bytes()
                    .first()
                    .copied()
                    .is_some_and(is_path_sep)
            {
                return !unc_tail[1..].trim_matches(['\\', '/']).is_empty();
            }
            return false;
        }
        if let Some(after_dot) = rest.strip_prefix('.')
            && after_dot
                .as_bytes()
                .first()
                .copied()
                .is_some_and(is_path_sep)
        {
            return false;
        }
        if bytes[0] == b'\\' && bytes[1] == b'\\' {
            return true;
        }
        if let Some((host, share_rest)) = split_first_path_sep(rest) {
            return !host.is_empty()
                && !is_windows_drive_token(host)
                && host != "."
                && host != "?"
                && !share_rest.trim_matches(['/', '\\']).is_empty();
        }
    }

    false
}

const fn is_path_sep(byte: u8) -> bool {
    byte == b'/' || byte == b'\\'
}

fn split_first_path_sep(input: &str) -> Option<(&str, &str)> {
    let idx = input.find(['/', '\\'])?;
    Some((&input[..idx], &input[idx + 1..]))
}

fn strip_ascii_prefix_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then_some(&input[prefix.len()..])
}

fn strip_uri_slash(input: &str) -> Option<&str> {
    input
        .strip_prefix('/')
        .or_else(|| strip_ascii_prefix_ci(input, "%2F"))
}

fn strip_uri_backslash(input: &str) -> Option<&str> {
    input
        .strip_prefix('\\')
        .or_else(|| strip_ascii_prefix_ci(input, "%5C"))
}

fn is_windows_drive_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    match bytes.len() {
        2 => bytes[0].is_ascii_alphabetic() && bytes[1] == b':',
        4 => bytes[0].is_ascii_alphabetic() && token[1..].eq_ignore_ascii_case("%3A"),
        _ => false,
    }
}

fn is_uri_question_token(token: &str) -> bool {
    token == "?" || token.eq_ignore_ascii_case("%3F")
}

fn is_uri_dot_token(token: &str) -> bool {
    token == "." || token.eq_ignore_ascii_case("%2E")
}

fn split_first_uri_segment(input: &str) -> (&str, Option<&str>) {
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' || bytes[i] == b'\\' {
            return (&input[..i], Some(&input[i + 1..]));
        }
        if bytes[i] == b'%'
            && let Some(tail) = input.get(i..i + 3)
            && (tail.eq_ignore_ascii_case("%2F") || tail.eq_ignore_ascii_case("%5C"))
        {
            return (&input[..i], Some(&input[i + 3..]));
        }
        i += 1;
    }
    (input, None)
}

fn has_non_slash_uri_content(mut input: &str) -> bool {
    while let Some(rest) = strip_uri_slash(input).or_else(|| strip_uri_backslash(input)) {
        input = rest;
    }
    !input.is_empty()
}

fn is_unc_remote_tail(tail: &str) -> bool {
    let (host, Some(share_rest)) = split_first_uri_segment(tail) else {
        return false;
    };
    if host.is_empty() || is_windows_drive_token(host) || is_uri_dot_token(host) {
        return false;
    }
    if is_uri_question_token(host) {
        let (sub, Some(unc_tail)) = split_first_uri_segment(share_rest) else {
            return false;
        };
        return sub.eq_ignore_ascii_case("UNC") && has_non_slash_uri_content(unc_tail);
    }
    has_non_slash_uri_content(share_rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_network_path_detector_distinguishes_remote_shares_from_local_paths() {
        assert!(is_network_unc_path(r"\\nas-offline\design\hero.png"));
        assert!(is_network_unc_path(
            r#"  "\\192.168.10.5\share\archive.zip"  "#
        ));
        assert!(is_network_unc_path(r"\\?\UNC\nas-offline\share\photo.webp"));
        assert!(is_network_unc_path(r"\\?\unc\corp-files\team\spec.pdf"));
        assert!(is_network_unc_path("//nas-offline/design/hero.png"));
        assert!(is_network_unc_path("file://nas-offline/design/hero.png"));

        assert!(!is_network_unc_path(r"C:\Users\Demo\Pictures\hero.png"));
        assert!(!is_network_unc_path(r"\\?\C:\Users\Demo\Pictures\hero.png"));
        assert!(!is_network_unc_path(r"\\.\PhysicalDrive0"));
        assert!(!is_network_unc_path("/Users/demo/Pictures/hero.png"));
        assert!(!is_network_unc_path("///Users/demo/Pictures/hero.png"));
        assert!(!is_network_unc_path(
            "file:///C:/Users/Demo/Pictures/hero.png"
        ));
        assert!(!is_network_unc_path("file:///Users/demo/Pictures/hero.png"));
        assert!(!is_network_unc_path(
            "file://localhost/Users/demo/Pictures/hero.png"
        ));
        assert!(!is_network_unc_path(
            "file://C:/Users/Demo/Pictures/hero.png"
        ));
        assert!(!is_network_unc_path("https://cdn.example.com/hero.png"));
    }

    #[test]
    fn counterexample_network_unc_rejects_rfc8089_4_and_5_slash_and_ipv6_remote_uris() {
        assert!(is_network_unc_path("file:////nas-offline/design/hero.png"));
        assert!(is_network_unc_path("FILE://///nas-offline/design/hero.png"));
        assert!(is_network_unc_path(
            "file:///%2Fnas-offline/design/hero.png"
        ));
        assert!(is_network_unc_path(
            "file:///%2f%2fnas-offline/design/hero.png"
        ));
        assert!(is_network_unc_path(
            "file:////?/UNC/nas-offline/share/spec.pdf"
        ));
        assert!(is_network_unc_path("file://[2001:db8::1]/share/hero.png"));
        assert!(is_network_unc_path("file:////[2001:db8::1]/share/hero.png"));
        assert!(is_network_unc_path(
            "file://///[2001:db8::1]/share/hero.png"
        ));
        assert!(is_network_unc_path("//[2001:db8::1]/share/hero.png"));

        assert!(!is_network_unc_path("file:////?/C:/Users/Alice/a.png"));
        assert!(!is_network_unc_path("file:////./PhysicalDrive0"));
        assert!(!is_network_unc_path("file://C:/Users/Alice/a.png"));
        assert!(!is_network_unc_path("file://C%3A/Users/Alice/a.png"));
        assert!(!is_network_unc_path("file://///C:/Users/Alice/a.png"));
        assert!(!is_network_unc_path("file://////Users/demo/a.png"));
        assert!(!is_network_unc_path("//C:/Users/Alice/a.png"));
    }

    #[test]
    fn counterexample_network_unc_blocks_mixed_slashes_localhost_unc_and_encoded_separators() {
        assert!(is_network_unc_path(r"//nas-offline\share\hero.png"));
        assert!(is_network_unc_path(r"\/nas-offline\share\hero.png"));
        assert!(is_network_unc_path(r"/\nas-offline/share/hero.png"));
        assert!(is_network_unc_path(r"//?\UNC\nas-offline\share\a.png"));
        assert!(is_network_unc_path(r"\\?/UNC/nas-offline/share/a.png"));
        assert!(is_network_unc_path(
            "file://localhost//nas-offline/share/a.png"
        ));
        assert!(is_network_unc_path(
            "FILE://LOCALHOST///nas-offline/share/a.png"
        ));
        assert!(is_network_unc_path(
            "file://localhost%2F%2Fnas-offline/share/a.png"
        ));
        assert!(is_network_unc_path(
            "file://localhost//?/UNC/nas-offline/share/a.png"
        ));
        assert!(is_network_unc_path(
            "file:////%3F/UNC/nas-offline/share/a.png"
        ));
        assert!(is_network_unc_path("file://localhost.evil.com/share/a.png"));

        assert!(!is_network_unc_path(r"//?\C:\Users\Alice\a.png"));
        assert!(!is_network_unc_path(r"\\?/C:/Users/Alice/a.png"));
        assert!(!is_network_unc_path(r"//.\PhysicalDrive0"));
        assert!(!is_network_unc_path("file:////%3F/C:/Users/Alice/a.png"));
        assert!(!is_network_unc_path("file:////%2E/PhysicalDrive0"));
        assert!(!is_network_unc_path("file:///%5C%5C%20"));
        assert!(!is_network_unc_path(
            "file://localhost//?/C:/Users/Alice/a.png"
        ));
        assert!(!is_network_unc_path("file://%2Fnas-offline/share/a.png"));
    }

    #[test]
    fn property_network_unc_consistently_classifies_remote_hosts_and_local_paths() {
        const REMOTE_HOSTS: &[&str] = &[
            "fileserver",
            "192.168.1.50",
            "[2001:db8::1]",
            "[fe80::1]",
            "nas.corp.local",
        ];
        const SHARES: &[&str] = &["share/doc.pdf", "public/a%20b.png", "team/sub/item.txt"];
        const SCHEMES: &[&str] = &["file://", "FILE://", "File://"];

        for &host in REMOTE_HOSTS {
            for &share in SHARES {
                assert!(is_network_unc_path(&format!("//{host}/{share}")));
                for &scheme in SCHEMES {
                    assert!(is_network_unc_path(&format!("{scheme}{host}/{share}")));
                    assert!(is_network_unc_path(&format!("{scheme}//{host}/{share}")));
                    assert!(is_network_unc_path(&format!("{scheme}///{host}/{share}")));
                    assert!(is_network_unc_path(&format!("{scheme}/%2F{host}/{share}")));
                    assert!(is_network_unc_path(&format!(
                        "{scheme}/%2F%2F{host}/{share}"
                    )));
                }
            }
        }

        const LOCAL_URIS: &[&str] = &[
            "file:///Users/alice/a.png",
            "file:///C:/Users/alice/a.png",
            "file:///C%3A/Users/alice/a.png",
            "file://localhost/Users/alice/a.png",
            "FILE://LOCALHOST/C:/Users/alice/a.png",
            "file:////?/C:/Users/alice/a.png",
            "file:////./PhysicalDrive0",
        ];
        for &uri in LOCAL_URIS {
            assert!(!is_network_unc_path(uri), "expected local URI: {uri}");
        }
    }
}
