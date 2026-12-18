//! Pluggable synchronization transport contract ([`SyncTransport`]), deterministic in-memory
//! multi-device simulation transport ([`InMemorySyncTransport`]), and blocking HTTP/HTTPS
//! WebDAV client ([`WebDavTransport`]) built on `ureq 3.5`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ureq::Agent;
use ureq::Proxy;
use ureq::tls::{RootCerts, TlsConfig};
use zeroize::Zeroizing;

use crate::error::SyncError;
pub use crate::webdav_xml::{extract_webdav_propfind_entries, extract_webdav_propfind_filenames};

const MAX_WEBDAV_OBJECT_BYTES: u64 = 64 * 1024 * 1024;
const WEBDAV_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const WEBDAV_GLOBAL_TIMEOUT: Duration = Duration::from_secs(30);
const WEBDAV_USER_AGENT: &str = "ClipboardX-Sync/1.0";

const PROPFIND_NODE_META_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?><d:propfind xmlns:d="DAV:"><d:prop><d:resourcetype/><d:getetag/><d:getlastmodified/><d:getcontentlength/></d:prop></d:propfind>"#;
const DEFAULT_RATE_LIMIT_RETRY_SECS: u64 = 60;
const MIN_RATE_LIMIT_RETRY_SECS: u64 = 1;
const MAX_RATE_LIMIT_RETRY_SECS: u64 = 3_600;

/// Metadata extracted for a single direct child file in a WebDAV `PROPFIND Depth: 1` response.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteFileMeta {
    pub name: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub content_length: Option<u64>,
}

/// Result of a conditional `GET` carrying an optional `If-None-Match` ETag validator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionalGetResult {
    /// Server returned `304 Not Modified`; local cached state is still up to date.
    NotModified,
    /// Server returned `404 Not Found`.
    NotFound,
    /// Server returned `200 OK` with payload bytes and optional freshness headers.
    Found {
        bytes: Vec<u8>,
        etag: Option<String>,
        last_modified: Option<String>,
        content_length: Option<u64>,
    },
}

/// Parses an HTTP `Retry-After` response header into a bounded backoff duration in seconds.
pub fn parse_retry_after_secs(raw: Option<&str>) -> u64 {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_RATE_LIMIT_RETRY_SECS;
    };
    if let Ok(secs) = text.parse::<u64>() {
        return secs.clamp(MIN_RATE_LIMIT_RETRY_SECS, MAX_RATE_LIMIT_RETRY_SECS);
    }
    DEFAULT_RATE_LIMIT_RETRY_SECS
}

/// Abstract remote byte-object transport supporting E2EE incremental synchronization.
pub trait SyncTransport: Send + Sync {
    /// Ensures a relative collection directory exists on the remote endpoint.
    fn ensure_dir(&self, rel_dir: &str) -> Result<(), SyncError>;

    /// Checks whether an object exists at `rel_path` without downloading its body (`HTTP HEAD`
    /// when supported by the transport).
    fn exists(&self, rel_path: &str) -> Result<bool, SyncError> {
        Ok(self.get_optional(rel_path)?.is_some())
    }

    /// Fetches an object by relative path, returning `Ok(None)` when the object does not exist (`404`).
    fn get_optional(&self, rel_path: &str) -> Result<Option<Vec<u8>>, SyncError>;

    /// Fetches `rel_path` conditionally with an optional `If-None-Match` ETag header so unchanged
    /// peer manifests terminate immediately on `304 Not Modified`.
    fn get_conditional(
        &self,
        rel_path: &str,
        if_none_match: Option<&str>,
    ) -> Result<ConditionalGetResult, SyncError> {
        let _ = if_none_match;
        match self.get_optional(rel_path)? {
            Some(bytes) => Ok(ConditionalGetResult::Found {
                content_length: Some(bytes.len() as u64),
                bytes,
                etag: None,
                last_modified: None,
            }),
            None => Ok(ConditionalGetResult::NotFound),
        }
    }

    /// Atomically uploads or overwrites an object at `rel_path`.
    fn put_bytes(&self, rel_path: &str, bytes: &[u8]) -> Result<(), SyncError>;

    /// Uploads `rel_path` directly without issuing pre-flight `MKCOL` checks.
    ///
    /// Returns `Ok(true)` when stored, or `Ok(false)` when the server rejects the write with
    /// `404`/`409` because a parent collection does not exist yet (prompting caller `ensure_dir`).
    fn put_bytes_direct(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        self.put_bytes(rel_path, bytes)?;
        Ok(true)
    }

    /// Atomically creates `rel_path` only if it does not already exist (`If-None-Match: *`).
    ///
    /// Returns `Ok(true)` if created, or `Ok(false)` when the remote server reports a precondition
    /// conflict (`412 Precondition Failed`) because another device initialized the object first.
    fn put_bytes_if_absent(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        self.put_bytes(rel_path, bytes)?;
        Ok(true)
    }

    /// Optionally lists direct child filenames inside `rel_dir` (e.g. via WebDAV `PROPFIND Depth: 1`)
    /// as a secondary discovery channel alongside the encrypted `manifest.cxs` node registry.
    fn list_dir_files(&self, rel_dir: &str) -> Result<Vec<String>, SyncError> {
        let _ = rel_dir;
        Ok(Vec::new())
    }

    /// Lists direct child files together with optional server-supplied change fingerprints
    /// (`ETag`, `Last-Modified`, `Content-Length`) in a single `PROPFIND Depth: 1` round-trip.
    fn list_dir_entries(&self, rel_dir: &str) -> Result<Vec<RemoteFileMeta>, SyncError> {
        Ok(self
            .list_dir_files(rel_dir)?
            .into_iter()
            .map(|name| RemoteFileMeta {
                name,
                etag: None,
                last_modified: None,
                content_length: None,
            })
            .collect())
    }
}

/// Validates and normalizes a relative transport path, rejecting `..` traversal segments.
pub(crate) fn normalize_rel_path(raw: &str, allow_empty: bool) -> Result<String, SyncError> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        if allow_empty {
            return Ok(String::new());
        }
        return Err(SyncError::InvalidConfig(
            "relative transport path cannot be empty".to_owned(),
        ));
    }
    if trimmed.contains('\\') || trimmed.chars().any(char::is_control) {
        return Err(SyncError::InvalidConfig(format!(
            "invalid characters in relative transport path {raw:?}"
        )));
    }
    let mut clean_segments = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(SyncError::InvalidConfig(format!(
                "path traversal segment forbidden in {raw:?}"
            )));
        }
        clean_segments.push(seg);
    }
    if clean_segments.is_empty() && !allow_empty {
        return Err(SyncError::InvalidConfig(
            "relative transport path resolved to empty".to_owned(),
        ));
    }
    Ok(clean_segments.join("/"))
}

#[derive(Default)]
struct InMemoryRepo {
    dirs: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    etags: BTreeMap<String, String>,
    next_etag_seq: u64,
    emit_fingerprints: bool,
}

/// Thread-safe in-memory [`SyncTransport`] for deterministic multi-device E2EE sync verification.
#[derive(Clone)]
pub struct InMemorySyncTransport {
    inner: Arc<Mutex<InMemoryRepo>>,
    mkcol_calls: Arc<AtomicUsize>,
    propfind_calls: Arc<AtomicUsize>,
    get_calls: Arc<AtomicUsize>,
    exists_calls: Arc<AtomicUsize>,
    put_calls: Arc<AtomicUsize>,
}

impl Default for InMemorySyncTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemorySyncTransport {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(InMemoryRepo {
                emit_fingerprints: true,
                ..InMemoryRepo::default()
            })),
            mkcol_calls: Arc::new(AtomicUsize::new(0)),
            propfind_calls: Arc::new(AtomicUsize::new(0)),
            get_calls: Arc::new(AtomicUsize::new(0)),
            exists_calls: Arc::new(AtomicUsize::new(0)),
            put_calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Configures whether `list_dir_entries` emits ETag/Content-Length fingerprints (simulating
    /// minimal WebDAV servers that omit metadata when set to `false`).
    pub fn set_emit_fingerprints(&self, emit: bool) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.emit_fingerprints = emit;
        }
    }

    /// Number of `MKCOL` (`ensure_dir`) calls executed against this transport.
    pub fn mkcol_call_count(&self) -> usize {
        self.mkcol_calls.load(Ordering::Acquire)
    }

    /// Number of `PROPFIND` (`list_dir_*`) calls executed against this transport.
    pub fn propfind_call_count(&self) -> usize {
        self.propfind_calls.load(Ordering::Acquire)
    }

    /// Number of full `get_optional` / `get_conditional` object fetches executed against this transport.
    pub fn get_call_count(&self) -> usize {
        self.get_calls.load(Ordering::Acquire)
    }

    /// Number of zero-body `exists` checks executed against this transport.
    pub fn exists_call_count(&self) -> usize {
        self.exists_calls.load(Ordering::Acquire)
    }

    /// Number of `put_bytes` / `put_bytes_direct` / `put_bytes_if_absent` write calls executed.
    pub fn put_call_count(&self) -> usize {
        self.put_calls.load(Ordering::Acquire)
    }

    /// Total number of transport operations (`MKCOL + PROPFIND + GET + HEAD + PUT`).
    pub fn total_http_call_count(&self) -> usize {
        self.mkcol_call_count()
            + self.propfind_call_count()
            + self.get_call_count()
            + self.exists_call_count()
            + self.put_call_count()
    }

    /// Resets call counters for phase-specific bandwidth assertions in tests.
    pub fn reset_call_counts(&self) {
        self.mkcol_calls.store(0, Ordering::Release);
        self.propfind_calls.store(0, Ordering::Release);
        self.get_calls.store(0, Ordering::Release);
        self.exists_calls.store(0, Ordering::Release);
        self.put_calls.store(0, Ordering::Release);
    }

    /// Wipes all stored directories and files to simulate remote repository reset/deletion.
    pub fn clear_all(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.dirs.clear();
            guard.files.clear();
            guard.etags.clear();
        }
    }

    /// Returns a snapshot of all stored relative paths and raw bytes for zero-plaintext auditing.
    pub fn all_files(&self) -> Result<BTreeMap<String, Vec<u8>>, SyncError> {
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        Ok(guard.files.clone())
    }

    /// Reads raw stored bytes at `rel_path` without decryption.
    pub fn raw_file(&self, rel_path: &str) -> Result<Option<Vec<u8>>, SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        Ok(guard.files.get(&norm).cloned())
    }
}

impl SyncTransport for InMemorySyncTransport {
    fn ensure_dir(&self, rel_dir: &str) -> Result<(), SyncError> {
        self.mkcol_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_dir, true)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        guard.dirs.insert(norm);
        Ok(())
    }

    fn exists(&self, rel_path: &str) -> Result<bool, SyncError> {
        self.exists_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        Ok(guard.files.contains_key(&norm))
    }

    fn get_optional(&self, rel_path: &str) -> Result<Option<Vec<u8>>, SyncError> {
        self.get_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        Ok(guard.files.get(&norm).cloned())
    }

    fn get_conditional(
        &self,
        rel_path: &str,
        if_none_match: Option<&str>,
    ) -> Result<ConditionalGetResult, SyncError> {
        self.get_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        let Some(bytes) = guard.files.get(&norm) else {
            return Ok(ConditionalGetResult::NotFound);
        };
        let etag = if guard.emit_fingerprints {
            guard.etags.get(&norm).cloned()
        } else {
            None
        };
        if let (Some(want), Some(cur)) = (if_none_match, etag.as_deref())
            && want == cur
        {
            return Ok(ConditionalGetResult::NotModified);
        }
        Ok(ConditionalGetResult::Found {
            content_length: guard.emit_fingerprints.then_some(bytes.len() as u64),
            bytes: bytes.clone(),
            etag,
            last_modified: None,
        })
    }

    fn put_bytes(&self, rel_path: &str, bytes: &[u8]) -> Result<(), SyncError> {
        self.put_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        if let Some((parent, _)) = norm.rsplit_once('/') {
            guard.dirs.insert(parent.to_owned());
        }
        guard.next_etag_seq = guard.next_etag_seq.wrapping_add(1);
        let etag = format!("\"mem-{}\"", guard.next_etag_seq);
        guard.files.insert(norm.clone(), bytes.to_vec());
        guard.etags.insert(norm, etag);
        Ok(())
    }

    fn put_bytes_direct(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        self.put_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        let parent = norm.rsplit_once('/').map_or("", |(p, _)| p);
        if !parent.is_empty() && !guard.dirs.contains(parent) {
            return Ok(false);
        }
        guard.next_etag_seq = guard.next_etag_seq.wrapping_add(1);
        let etag = format!("\"mem-{}\"", guard.next_etag_seq);
        guard.files.insert(norm.clone(), bytes.to_vec());
        guard.etags.insert(norm, etag);
        Ok(true)
    }

    fn put_bytes_if_absent(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        self.put_calls.fetch_add(1, Ordering::AcqRel);
        let norm = normalize_rel_path(rel_path, false)?;
        let mut guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        if guard.files.contains_key(&norm) {
            return Ok(false);
        }
        if let Some((parent, _)) = norm.rsplit_once('/') {
            guard.dirs.insert(parent.to_owned());
        }
        guard.next_etag_seq = guard.next_etag_seq.wrapping_add(1);
        let etag = format!("\"mem-{}\"", guard.next_etag_seq);
        guard.files.insert(norm.clone(), bytes.to_vec());
        guard.etags.insert(norm, etag);
        Ok(true)
    }

    fn list_dir_files(&self, rel_dir: &str) -> Result<Vec<String>, SyncError> {
        Ok(self
            .list_dir_entries(rel_dir)?
            .into_iter()
            .map(|e| e.name)
            .collect())
    }

    fn list_dir_entries(&self, rel_dir: &str) -> Result<Vec<RemoteFileMeta>, SyncError> {
        self.propfind_calls.fetch_add(1, Ordering::AcqRel);
        let norm_dir = normalize_rel_path(rel_dir, true)?;
        let guard = self
            .inner
            .lock()
            .map_err(|_| SyncError::Transport("in-memory transport mutex poisoned".to_owned()))?;
        let mut entries = Vec::new();
        for (key, body) in &guard.files {
            let child = if norm_dir.is_empty() {
                (!key.contains('/')).then_some(key.as_str())
            } else {
                key.strip_prefix(&norm_dir)
                    .and_then(|rest| rest.strip_prefix('/'))
                    .filter(|c| !c.is_empty() && !c.contains('/'))
            };
            if let Some(name) = child {
                let (etag, content_length) = if guard.emit_fingerprints {
                    (guard.etags.get(key).cloned(), Some(body.len() as u64))
                } else {
                    (None, None)
                };
                entries.push(RemoteFileMeta {
                    name: name.to_owned(),
                    etag,
                    last_modified: None,
                    content_length,
                });
            }
        }
        Ok(entries)
    }
}

/// Blocking HTTP/HTTPS WebDAV transport compatible with Nextcloud, Jianguoyun, Alist, OpenList,
/// and self-hosted Nginx/Apache WebDAV servers.
pub struct WebDavTransport {
    base_endpoint: String,
    remote_root: String,
    auth_header: Zeroizing<String>,
    agent: Agent,
    ensured_dirs: Mutex<BTreeSet<String>>,
}

impl WebDavTransport {
    /// Constructs a [`WebDavTransport`] authenticated with HTTP Basic Auth.
    pub fn new(
        endpoint_url: impl Into<String>,
        username: impl Into<String>,
        password: Zeroizing<String>,
        remote_dir: impl Into<String>,
    ) -> Result<Self, SyncError> {
        let raw_url = endpoint_url.into();
        let trimmed_url = raw_url.trim().trim_end_matches('/');
        let lower_url = trimmed_url.to_ascii_lowercase();
        if !lower_url.starts_with("http://") && !lower_url.starts_with("https://") {
            return Err(SyncError::InvalidConfig(
                "WebDAV endpoint URL must start with https:// or http://".to_owned(),
            ));
        }
        if lower_url.starts_with("http://") && !is_private_or_loopback_endpoint(&lower_url) {
            return Err(SyncError::InvalidConfig(
                "plaintext http:// WebDAV is restricted to loopback or private LAN addresses; use https:// for public endpoints".to_owned(),
            ));
        }

        let remote_root = normalize_rel_path(&remote_dir.into(), true)?;
        let user = username.into();
        let credentials = Zeroizing::new(format!("{user}:{}", password.as_str()));
        let encoded_creds = Zeroizing::new(encode_base64_standard(credentials.as_bytes()));
        let auth_header = Zeroizing::new(format!("Basic {}", encoded_creds.as_str()));

        // Loopback endpoints connect directly; all other endpoints strictly honor configured proxy
        // policy without silent direct-connection fallback that could leak Basic credentials.
        // Redirects are disabled globally and HTTPS endpoints enforce `https_only(true)` so a
        // server cannot downgrade `https://` to plaintext `http://` or pivot into SSRF targets.
        let policy = resolve_webdav_agent_policy(&lower_url);
        let agent = build_webdav_agent(policy);

        Ok(Self {
            base_endpoint: trimmed_url.to_owned(),
            remote_root,
            auth_header,
            agent,
            ensured_dirs: Mutex::new(BTreeSet::new()),
        })
    }

    /// Verifies WebDAV reachability, authentication credentials, and collection creation permission.
    pub fn test_connection(&self) -> Result<(), SyncError> {
        self.ensure_dir("")?;
        let _ = self.exists("repo_meta.json")?;
        Ok(())
    }

    fn combined_rel_segments(&self, rel: &str) -> Result<Vec<String>, SyncError> {
        let clean_rel = normalize_rel_path(rel, true)?;
        let mut segments = Vec::new();
        for part in self.remote_root.split('/').chain(clean_rel.split('/')) {
            if !part.is_empty() {
                segments.push(part.to_owned());
            }
        }
        Ok(segments)
    }

    fn build_url(&self, segments: &[String], trailing_slash: bool) -> String {
        let mut url = self.base_endpoint.clone();
        for seg in segments {
            url.push('/');
            url.push_str(&percent_encode_path_segment(seg));
        }
        if trailing_slash && !url.ends_with('/') {
            url.push('/');
        }
        url
    }

    fn run_mkcol_url(&self, url: &str) -> Result<(), SyncError> {
        let req = ureq::http::Request::builder()
            .method("MKCOL")
            .uri(url)
            .header("Authorization", self.auth_header.as_str())
            .body(())
            .map_err(|err| SyncError::Transport(format!("build WebDAV MKCOL failed: {err}")))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|err| SyncError::Transport(format!("WebDAV MKCOL failed: {err}")))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());

        match status {
            200..=299 | 405 => Ok(()),
            401 | 403 => Err(SyncError::Unauthorized(format!("MKCOL HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after),
                message: format!("MKCOL HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!(
                "MKCOL unexpected HTTP {other}"
            ))),
        }
    }
}

impl SyncTransport for WebDavTransport {
    fn ensure_dir(&self, rel_dir: &str) -> Result<(), SyncError> {
        let segments = self.combined_rel_segments(rel_dir)?;
        if segments.is_empty() {
            return Ok(());
        }

        let mut prefix = Vec::with_capacity(segments.len());
        for seg in segments {
            prefix.push(seg);
            let cache_key = prefix.join("/");
            let already_ensured = self
                .ensured_dirs
                .lock()
                .map(|g| g.contains(&cache_key))
                .unwrap_or(false);
            if already_ensured {
                continue;
            }
            let dir_url = self.build_url(&prefix, true);
            self.run_mkcol_url(&dir_url)?;
            if let Ok(mut guard) = self.ensured_dirs.lock() {
                guard.insert(cache_key);
            }
        }
        Ok(())
    }

    fn exists(&self, rel_path: &str) -> Result<bool, SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        let segments = self.combined_rel_segments(&norm)?;
        let url = self.build_url(&segments, false);

        let resp = self
            .agent
            .head(&url)
            .header("Authorization", self.auth_header.as_str())
            .call()
            .map_err(|err| SyncError::Transport(format!("WebDAV HEAD failed: {err}")))?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());
        match status {
            200..=299 => Ok(true),
            404 => Ok(false),
            405 | 501 => Ok(self.get_optional(&norm)?.is_some()),
            401 | 403 => Err(SyncError::Unauthorized(format!("HEAD HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after),
                message: format!("HEAD HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!(
                "HEAD unexpected HTTP {other}"
            ))),
        }
    }

    fn get_optional(&self, rel_path: &str) -> Result<Option<Vec<u8>>, SyncError> {
        match self.get_conditional(rel_path, None)? {
            ConditionalGetResult::Found { bytes, .. } => Ok(Some(bytes)),
            ConditionalGetResult::NotFound | ConditionalGetResult::NotModified => Ok(None),
        }
    }

    fn get_conditional(
        &self,
        rel_path: &str,
        if_none_match: Option<&str>,
    ) -> Result<ConditionalGetResult, SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        let segments = self.combined_rel_segments(&norm)?;
        let url = self.build_url(&segments, false);

        let mut req = self
            .agent
            .get(&url)
            .header("Authorization", self.auth_header.as_str());
        if let Some(etag) = if_none_match.map(str::trim).filter(|s| !s.is_empty()) {
            req = req.header("If-None-Match", etag);
        }
        let resp = req
            .call()
            .map_err(|err| SyncError::Transport(format!("WebDAV GET failed: {err}")))?;

        let status = resp.status().as_u16();
        let etag = resp
            .headers()
            .get("ETag")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let last_modified = resp
            .headers()
            .get("Last-Modified")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        match status {
            200..=299 => {
                let bytes = resp
                    .into_body()
                    .with_config()
                    .limit(MAX_WEBDAV_OBJECT_BYTES)
                    .read_to_vec()
                    .map_err(|err| {
                        SyncError::Transport(format!("read WebDAV GET body failed: {err}"))
                    })?;
                let content_length = Some(bytes.len() as u64);
                Ok(ConditionalGetResult::Found {
                    bytes,
                    etag,
                    last_modified,
                    content_length,
                })
            }
            304 => Ok(ConditionalGetResult::NotModified),
            404 => Ok(ConditionalGetResult::NotFound),
            401 | 403 => Err(SyncError::Unauthorized(format!("GET HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after.as_deref()),
                message: format!("GET HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!("GET unexpected HTTP {other}"))),
        }
    }

    fn put_bytes(&self, rel_path: &str, bytes: &[u8]) -> Result<(), SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        if let Some((parent, _)) = norm.rsplit_once('/') {
            self.ensure_dir(parent)?;
        } else {
            self.ensure_dir("")?;
        }

        let segments = self.combined_rel_segments(&norm)?;
        let url = self.build_url(&segments, false);

        let resp = self
            .agent
            .put(&url)
            .header("Authorization", self.auth_header.as_str())
            .header("Content-Type", "application/octet-stream")
            .send(bytes)
            .map_err(|err| SyncError::Transport(format!("WebDAV PUT failed: {err}")))?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());
        match status {
            200..=299 => Ok(()),
            401 | 403 => Err(SyncError::Unauthorized(format!("PUT HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after),
                message: format!("PUT HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!("PUT unexpected HTTP {other}"))),
        }
    }

    fn put_bytes_direct(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        let segments = self.combined_rel_segments(&norm)?;
        let url = self.build_url(&segments, false);

        let resp = self
            .agent
            .put(&url)
            .header("Authorization", self.auth_header.as_str())
            .header("Content-Type", "application/octet-stream")
            .send(bytes)
            .map_err(|err| SyncError::Transport(format!("WebDAV PUT failed: {err}")))?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());
        match status {
            200..=299 => Ok(true),
            404 | 409 => Ok(false),
            401 | 403 => Err(SyncError::Unauthorized(format!("PUT HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after),
                message: format!("PUT HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!("PUT unexpected HTTP {other}"))),
        }
    }

    fn put_bytes_if_absent(&self, rel_path: &str, bytes: &[u8]) -> Result<bool, SyncError> {
        let norm = normalize_rel_path(rel_path, false)?;
        if let Some((parent, _)) = norm.rsplit_once('/') {
            self.ensure_dir(parent)?;
        } else {
            self.ensure_dir("")?;
        }

        let segments = self.combined_rel_segments(&norm)?;
        let url = self.build_url(&segments, false);

        let resp = self
            .agent
            .put(&url)
            .header("Authorization", self.auth_header.as_str())
            .header("Content-Type", "application/octet-stream")
            .header("If-None-Match", "*")
            .send(bytes)
            .map_err(|err| SyncError::Transport(format!("WebDAV conditional PUT failed: {err}")))?;

        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok());
        match status {
            200..=299 => Ok(true),
            412 => Ok(false),
            401 | 403 => Err(SyncError::Unauthorized(format!(
                "conditional PUT HTTP {status}"
            ))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after),
                message: format!("conditional PUT HTTP {status}"),
            }),
            other => Err(SyncError::Transport(format!(
                "conditional PUT unexpected HTTP {other}"
            ))),
        }
    }

    fn list_dir_files(&self, rel_dir: &str) -> Result<Vec<String>, SyncError> {
        Ok(self
            .list_dir_entries(rel_dir)?
            .into_iter()
            .map(|e| e.name)
            .collect())
    }

    fn list_dir_entries(&self, rel_dir: &str) -> Result<Vec<RemoteFileMeta>, SyncError> {
        let segments = self.combined_rel_segments(rel_dir)?;
        let dir_url = self.build_url(&segments, true);
        let dir_leaf = segments.last().map(String::as_str).unwrap_or("");

        let req = ureq::http::Request::builder()
            .method("PROPFIND")
            .uri(&dir_url)
            .header("Authorization", self.auth_header.as_str())
            .header("Depth", "1")
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(PROPFIND_NODE_META_XML.as_bytes())
            .map_err(|err| SyncError::Transport(format!("build WebDAV PROPFIND failed: {err}")))?;
        let resp = self
            .agent
            .run(req)
            .map_err(|err| SyncError::Transport(format!("WebDAV PROPFIND failed: {err}")))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);

        match status {
            200 | 207 => {
                let xml_bytes = resp
                    .into_body()
                    .with_config()
                    .limit(4 * 1024 * 1024)
                    .read_to_vec()
                    .unwrap_or_default();
                let xml = String::from_utf8_lossy(&xml_bytes);
                Ok(extract_webdav_propfind_entries(&xml, dir_leaf))
            }
            401 | 403 => Err(SyncError::Unauthorized(format!("PROPFIND HTTP {status}"))),
            429 | 503 => Err(SyncError::RateLimited {
                retry_after_secs: parse_retry_after_secs(retry_after.as_deref()),
                message: format!("PROPFIND HTTP {status}"),
            }),
            _ => Ok(Vec::new()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WebDavAgentPolicy {
    use_env_proxy: bool,
    https_only: bool,
    max_redirects: u32,
}

fn resolve_webdav_agent_policy(lower_url: &str) -> WebDavAgentPolicy {
    WebDavAgentPolicy {
        use_env_proxy: !is_loopback_endpoint(lower_url),
        https_only: lower_url.starts_with("https://"),
        max_redirects: 0,
    }
}

fn build_webdav_agent(policy: WebDavAgentPolicy) -> Agent {
    let tls_config = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let proxy = if policy.use_env_proxy {
        Proxy::try_from_env()
    } else {
        None
    };

    Agent::config_builder()
        .https_only(policy.https_only)
        .max_redirects(policy.max_redirects)
        .http_status_as_error(false)
        .allow_non_standard_methods(true)
        .timeout_connect(Some(WEBDAV_CONNECT_TIMEOUT))
        .timeout_global(Some(WEBDAV_GLOBAL_TIMEOUT))
        .user_agent(WEBDAV_USER_AGENT)
        .tls_config(tls_config)
        .proxy(proxy)
        .build()
        .into()
}

fn extract_endpoint_host(lower_url: &str) -> &str {
    let after_scheme = lower_url
        .strip_prefix("http://")
        .or_else(|| lower_url.strip_prefix("https://"))
        .unwrap_or(lower_url);
    let authority = after_scheme.split('/').next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    }
}

fn is_loopback_endpoint(lower_url: &str) -> bool {
    let host = extract_endpoint_host(lower_url);
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn is_private_or_loopback_endpoint(lower_url: &str) -> bool {
    let host = extract_endpoint_host(lower_url);
    if host.is_empty() {
        return false;
    }
    if matches!(host, "localhost")
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".lan")
        || host.ends_with(".internal")
        || (!host.contains('.') && !host.contains(':'))
    {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                let oct = v4.octets();
                v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || (oct[0] == 100 && (64..=127).contains(&oct[1]))
            }
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
            }
        };
    }
    false
}

fn percent_encode_path_segment(segment: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(segment.len());
    for &b in segment.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

/// Pure-safe Base64 encoder using `as_chunks::<3>()` for HTTP Basic Auth headers.
pub(crate) fn encode_base64_standard(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let (triples, rem) = input.as_chunks::<3>();
    for &[b0, b1, b2] in triples {
        let n = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        out.push(ALPHABET[(n & 0x3F) as usize] as char);
    }
    match *rem {
        [b0] => {
            let n = u32::from(b0) << 16;
            out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [b0, b1] => {
            let n = (u32::from(b0) << 16) | (u32::from(b1) << 8);
            out.push(ALPHABET[((n >> 18) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 12) & 0x3F) as usize] as char);
            out.push(ALPHABET[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn counterexample_webdav_429_parses_retry_after_into_rate_limited_error()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::io::{Read, Write};
        use std::net::{Shutdown, TcpListener};

        assert_eq!(parse_retry_after_secs(Some("42")), 42);
        assert_eq!(parse_retry_after_secs(Some("0")), MIN_RATE_LIMIT_RETRY_SECS);
        assert_eq!(
            parse_retry_after_secs(Some("99999")),
            MAX_RATE_LIMIT_RETRY_SECS
        );
        assert_eq!(parse_retry_after_secs(None), DEFAULT_RATE_LIMIT_RETRY_SECS);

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
                let resp = "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 75\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(resp.as_bytes());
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
        let err = transport.list_dir_entries("nodes").err();
        let _ = server.join();
        assert!(
            matches!(
                err,
                Some(SyncError::RateLimited {
                    retry_after_secs: 75,
                    ..
                })
            ),
            "expected RateLimited(75), got {err:?}"
        );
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
}
