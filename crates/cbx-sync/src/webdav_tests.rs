use cbx_domain::encode_base64_standard;

use super::*;

#[test]
fn propfind_xml_parser_handles_diverse_webdav_namespace_dialects() {
    let sample_xml = r#"
            <?xml version="1.0" encoding="utf-8"?>
            <D:multistatus xmlns:D="DAV:" xmlns:lp1="DAV:">
                <D:response>
                    <D:href>/dav/ClipboardX-Sync/nodes/</D:href>
                </D:response>
                <D:response>
                    <D:href>/dav/ClipboardX-Sync/nodes/0123456789abcdef.cxs</D:href>
                </D:response>
                <d:response xmlns:d="DAV:">
                    <d:href>https://cloud.example.com/remote.php/dav/files/user/ClipboardX-Sync/nodes/fedcba9876543210.cxs</d:href>
                </d:response>
                <response>
                    <href>/ClipboardX-Sync/nodes/subcollection/</href>
                </response>
            </D:multistatus>
        "#;

    let names = extract_webdav_propfind_filenames(sample_xml, "nodes");
    assert_eq!(
        names,
        vec![
            "0123456789abcdef.cxs".to_owned(),
            "fedcba9876543210.cxs".to_owned(),
        ]
    );
}

#[test]
fn base64_and_rel_path_normalization_enforce_rfc4648_and_reject_traversal() {
    assert_eq!(encode_base64_standard(b""), "");
    assert_eq!(encode_base64_standard(b"f"), "Zg==");
    assert_eq!(encode_base64_standard(b"fo"), "Zm8=");
    assert_eq!(encode_base64_standard(b"foo"), "Zm9v");
    assert_eq!(encode_base64_standard(b"user:pass123"), "dXNlcjpwYXNzMTIz");

    assert_eq!(
        normalize_rel_path("/batches/node-1.cxs/", false),
        Ok("batches/node-1.cxs".to_owned())
    );
    assert!(normalize_rel_path("../secret", false).is_err());
    assert!(normalize_rel_path("batches/../../etc/passwd", false).is_err());
}

#[test]
fn counterexample_public_plaintext_http_webdav_rejected_while_lan_and_https_allowed() {
    assert!(
        WebDavTransport::new(
            "http://dav.example.com/dav",
            "user",
            Zeroizing::new("secret".to_owned()),
            "ClipboardX-Sync",
        )
        .is_err()
    );
    assert!(
        WebDavTransport::new(
            "http://8.8.8.8:8080/dav",
            "user",
            Zeroizing::new("secret".to_owned()),
            "ClipboardX-Sync",
        )
        .is_err()
    );
    for allowed in [
        "https://dav.example.com/dav",
        "http://127.0.0.1:5244/dav",
        "http://192.168.1.50:5244/dav",
        "http://10.0.0.12/dav",
        "http://100.88.1.2:5244/dav",
        "http://nas.local:5005/dav",
    ] {
        assert!(
            WebDavTransport::new(
                allowed,
                "user",
                Zeroizing::new("secret".to_owned()),
                "ClipboardX-Sync",
            )
            .is_ok(),
            "expected allowed endpoint {allowed}"
        );
    }
}

#[test]
fn property_plaintext_http_policy_allows_only_private_or_loopback_hosts() {
    for (url, expected) in [
        ("http://localhost:8080/dav", true),
        ("http://[::1]:8080/dav", true),
        ("http://[fd12:3456::1]:5244/dav", true),
        ("http://172.16.0.1/dav", true),
        ("http://172.31.255.254/dav", true),
        ("http://172.32.0.1/dav", false),
        ("http://1.1.1.1/dav", false),
        ("http://cloud.jianguoyun.com/dav", false),
    ] {
        assert_eq!(is_private_or_loopback_endpoint(url), expected, "url={url}");
    }
}

#[test]
fn property_webdav_agent_policy_disables_redirects_and_locks_https_endpoints() {
    for (url, expect_https_only, expect_proxy) in [
        ("https://dav.example.com/dav", true, true),
        ("https://127.0.0.1:8443/dav", true, false),
        ("http://127.0.0.1:5244/dav", false, false),
        ("http://192.168.1.50:5244/dav", false, true),
    ] {
        let policy = resolve_webdav_agent_policy(url);
        assert_eq!(policy.https_only, expect_https_only, "url={url}");
        assert_eq!(policy.use_env_proxy, expect_proxy, "url={url}");
        assert_eq!(policy.max_redirects, 0, "url={url}");
    }
}

#[test]
fn counterexample_webdav_refuses_302_redirect_and_never_follows_to_ssrf_target()
-> Result<(), Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    let trap_listener = TcpListener::bind("127.0.0.1:0")?;
    let trap_port = trap_listener.local_addr()?.port();
    trap_listener.set_nonblocking(true)?;
    let trap_hit = Arc::new(AtomicBool::new(false));
    let trap_hit_bg = Arc::clone(&trap_hit);
    let trap_stop = Arc::new(AtomicBool::new(false));
    let trap_stop_bg = Arc::clone(&trap_stop);
    let trap_thread = std::thread::spawn(move || {
        while !trap_stop_bg.load(Ordering::Acquire) {
            if let Ok((mut s, _)) = trap_listener.accept() {
                trap_hit_bg.store(true, Ordering::Release);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });

    let redirect_listener = TcpListener::bind("127.0.0.1:0")?;
    let redirect_port = redirect_listener.local_addr()?.port();
    let redirect_thread = std::thread::spawn(move || {
        // Serve 3 requests: MKCOL, GET, HEAD.
        for _ in 0..3 {
            if let Ok((mut stream, _)) = redirect_listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                let resp = format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{trap_port}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });

    let transport = WebDavTransport::new(
        format!("http://127.0.0.1:{redirect_port}/dav"),
        "user",
        Zeroizing::new("secret".to_owned()),
        "ClipboardX-Sync",
    )?;

    assert!(
        transport.ensure_dir("batches").is_err(),
        "MKCOL 302 redirect must not be treated as collection creation success"
    );
    assert!(
        transport.get_optional("repo_meta.json").is_err(),
        "GET 302 redirect must fail instead of following Location"
    );
    assert!(
        transport.exists("repo_meta.json").is_err(),
        "HEAD 302 redirect must fail instead of following Location"
    );

    let _ = redirect_thread.join();
    trap_stop.store(true, Ordering::Release);
    let _ = trap_thread.join();
    assert!(
        !trap_hit.load(Ordering::Acquire),
        "WebDAV transport must never follow HTTP 302 redirects to another target"
    );
    Ok(())
}

#[test]
fn counterexample_propfind_entries_extract_etag_mtime_length_and_skip_collections() {
    let sample_xml = r#"
            <?xml version="1.0" encoding="utf-8"?>
            <D:multistatus xmlns:D="DAV:">
                <D:response>
                    <D:href>/dav/ClipboardX-Sync/nodes/</D:href>
                    <D:propstat><D:prop><D:resourcetype><D:collection/></D:resourcetype></D:prop></D:propstat>
                </D:response>
                <D:response>
                    <D:href>/dav/ClipboardX-Sync/nodes/node-a.cxs</D:href>
                    <D:propstat>
                        <D:prop>
                            <D:resourcetype/>
                            <D:getetag>&quot;abc-123&quot;</D:getetag>
                            <D:getlastmodified>Thu, 18 Dec 2026 00:10:00 GMT</D:getlastmodified>
                            <D:getcontentlength>512</D:getcontentlength>
                        </D:prop>
                    </D:propstat>
                </D:response>
                <d:response xmlns:d="DAV:">
                    <d:href>/dav/ClipboardX-Sync/nodes/node-b.cxs</d:href>
                    <d:propstat>
                        <d:prop>
                            <d:resourcetype/>
                            <d:getetag>"xyz-999"</d:getetag>
                        </d:prop>
                    </d:propstat>
                </d:response>
            </D:multistatus>
        "#;
    let entries = extract_webdav_propfind_entries(sample_xml, "nodes");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].name, "node-a.cxs");
    assert_eq!(entries[0].etag.as_deref(), Some("\"abc-123\""));
    assert_eq!(
        entries[0].last_modified.as_deref(),
        Some("Thu, 18 Dec 2026 00:10:00 GMT")
    );
    assert_eq!(entries[0].content_length, Some(512));
    assert_eq!(entries[1].name, "node-b.cxs");
    assert_eq!(entries[1].etag.as_deref(), Some("\"xyz-999\""));
    assert_eq!(entries[1].content_length, None);
}

fn propfind_against_loopback(
    response: &'static str,
) -> Result<Result<Vec<RemoteFileMeta>, SyncError>, Box<dyn std::error::Error>> {
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpListener};

    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let server = std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            // Drain full HTTP headers and Content-Length body before responding/closing so
            // Windows loopback Winsock never sends TCP RST on unread request payload bytes.
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut header_end = None;
            let mut content_len = 0usize;
            while req_buf.len() < 16 * 1024 {
                match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        req_buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none()
                            && let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&req_buf[..pos]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("content-length")
                                {
                                    content_len = v.trim().parse::<usize>().unwrap_or(0);
                                }
                            }
                        }
                        if let Some(end) = header_end
                            && req_buf.len() >= end + content_len
                        {
                            break;
                        }
                    }
                }
            }
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(Shutdown::Write);
        }
    });

    let transport = WebDavTransport::new(
        format!("http://127.0.0.1:{port}/dav"),
        "user",
        Zeroizing::new("secret".to_owned()),
        "ClipboardX-Sync",
    )?;
    let result = transport.list_dir_entries("nodes");
    let _ = server.join();
    Ok(result)
}

#[test]
fn counterexample_webdav_429_parses_retry_after_into_rate_limited_error()
-> Result<(), Box<dyn std::error::Error>> {
    assert_eq!(parse_retry_after_secs(Some("42")), 42);
    assert_eq!(parse_retry_after_secs(Some("0")), MIN_RATE_LIMIT_RETRY_SECS);
    assert_eq!(
        parse_retry_after_secs(Some("99999")),
        MAX_RATE_LIMIT_RETRY_SECS
    );
    assert_eq!(parse_retry_after_secs(None), DEFAULT_RATE_LIMIT_RETRY_SECS);
    let result = propfind_against_loopback(
        "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 75\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )?;
    assert!(matches!(
        result,
        Err(SyncError::RateLimited {
            retry_after_secs: 75,
            ..
        })
    ));
    Ok(())
}

#[test]
fn propfind_distinguishes_transport_failures_from_an_unsupported_listing()
-> Result<(), Box<dyn std::error::Error>> {
    let unavailable = propfind_against_loopback(
        "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )?;
    assert!(
        matches!(unavailable, Err(SyncError::Transport(_))),
        "{unavailable:?}"
    );
    let truncated = propfind_against_loopback(
        "HTTP/1.1 207 Multi-Status\r\nContent-Length: 100\r\nConnection: close\r\n\r\n<d:multi",
    )?;
    assert!(
        matches!(truncated, Err(SyncError::Transport(_))),
        "{truncated:?}"
    );
    let unsupported = propfind_against_loopback(
        "HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )??;
    assert!(unsupported.is_empty());
    Ok(())
}

#[test]
fn property_parse_retry_after_secs_always_clamps_to_safe_bounds() {
    use proptest::prelude::*;
    let mut runner = proptest::test_runner::TestRunner::new(proptest::test_runner::Config {
        cases: 128,
        failure_persistence: None,
        ..Default::default()
    });
    let strat = proptest::option::of(any::<String>());
    let result = runner.run(&strat, |raw| {
        let secs = parse_retry_after_secs(raw.as_deref());
        prop_assert!(secs >= MIN_RATE_LIMIT_RETRY_SECS);
        prop_assert!(secs <= MAX_RATE_LIMIT_RETRY_SECS);
        Ok(())
    });
    assert!(result.is_ok(), "proptest failed: {result:?}");
}
