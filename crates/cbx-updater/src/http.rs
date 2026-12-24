//! HTTPS transport helper with OS root certificates and proxy-to-direct fallback.

use std::error::Error as StdError;
use std::time::Duration;

use cbx_domain::UpdaterError;
use ureq::http::Response;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Body, Error as UreqError, Proxy};

/// Builds a blocking HTTPS agent using OS root certificates, either honoring OS/environment
/// proxies or bypassing them for direct fallback.
fn build_agent(timeout: Duration, user_agent: &str, use_proxy: bool) -> Agent {
    let tls_config = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let proxy = if use_proxy {
        Proxy::try_from_env()
    } else {
        None
    };

    Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(timeout))
        .user_agent(user_agent)
        .tls_config(tls_config)
        .proxy(proxy)
        .build()
        .into()
}

/// Executes an HTTPS GET request using OS/environment proxy settings first,
/// falling back to direct (no-proxy) transport when a proxy or connection path fails.
pub fn send_get_with_fallback(
    timeout: Duration,
    user_agent: &str,
    url: &str,
    accept_header: Option<&str>,
) -> Result<Response<Body>, UpdaterError> {
    let trimmed = url.trim();
    if !trimmed.to_ascii_lowercase().starts_with("https://") {
        return Err(UpdaterError::network(
            "update endpoint must use HTTPS".to_owned(),
        ));
    }

    let first_agent = build_agent(timeout, user_agent, true);
    match send_once(&first_agent, trimmed, accept_header) {
        Ok(resp) => Ok(resp),
        Err(first_err) => {
            let should_retry_direct = is_retryable_transport_error(&first_err);
            let first_summary = format_http_error(&first_err);
            tracing::warn!(url = %trimmed, error = %first_summary, "primary update request failed");

            if should_retry_direct {
                let direct_agent = build_agent(timeout, user_agent, false);
                match send_once(&direct_agent, trimmed, accept_header) {
                    Ok(resp) => return Ok(resp),
                    Err(second_err) => {
                        let second_summary = format_http_error(&second_err);
                        tracing::warn!(
                            url = %trimmed,
                            error = %second_summary,
                            "direct fallback request failed"
                        );
                        return Err(UpdaterError::network(second_summary));
                    }
                }
            }

            Err(UpdaterError::network(first_summary))
        }
    }
}

fn send_once(
    agent: &Agent,
    url: &str,
    accept_header: Option<&str>,
) -> Result<Response<Body>, UreqError> {
    let mut req = agent.get(url);
    if let Some(accept) = accept_header {
        req = req.header("Accept", accept);
    }
    req.call()
}

fn is_retryable_transport_error(err: &UreqError) -> bool {
    matches!(
        err,
        UreqError::Timeout(_)
            | UreqError::ConnectionFailed
            | UreqError::HostNotFound
            | UreqError::ConnectProxyFailed(_)
            | UreqError::InvalidProxyUrl
            | UreqError::Io(_)
    )
}

/// Formats a concise diagnostic error description extracting root-cause details from `source()`.
pub fn format_http_error(err: &UreqError) -> String {
    match err {
        UreqError::StatusCode(code) => format!("HTTP {code}"),
        UreqError::Timeout(_) => "request timed out".to_owned(),
        UreqError::ConnectionFailed => "connection failed".to_owned(),
        _ => {
            let mut root_cause = String::new();
            let mut current: Option<&dyn StdError> = err.source();
            while let Some(cause) = current {
                root_cause = cause.to_string();
                current = cause.source();
            }
            if !root_cause.is_empty() {
                root_cause
            } else {
                err.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_https_endpoints_before_network_io() {
        let res = send_get_with_fallback(
            Duration::from_secs(5),
            "ClipboardX-Test",
            "http://example.com/manifest.json",
            None,
        );
        assert!(matches!(res, Err(UpdaterError::Network(_))));
    }

    #[test]
    fn formats_status_timeout_and_connection_errors_consistently() {
        assert_eq!(format_http_error(&UreqError::StatusCode(404)), "HTTP 404");
        assert_eq!(
            format_http_error(&UreqError::ConnectionFailed),
            "connection failed"
        );
        assert!(is_retryable_transport_error(&UreqError::ConnectionFailed));
        assert!(!is_retryable_transport_error(&UreqError::StatusCode(404)));
    }
}
