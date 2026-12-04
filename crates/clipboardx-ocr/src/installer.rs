use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use clipboardx_model::OcrError;
use sha2::{Digest, Sha256};
use ureq::tls::{RootCerts, TlsConfig};
use ureq::{Agent, Error as UreqError, Proxy};
use zip::ZipArchive;

use crate::plugin::{
    JsonRpcOcrProvider, OcrPluginManifest, OcrPluginProtocol, validate_plugin_executable,
};

const RAPIDOCR_PLUGIN_ID: &str = "rapidocr.onnx";
const RAPIDOCR_RELEASE_VERSION: &str = "0.2.0";
const RAPIDOCR_WIN_V020_SHA256: &str =
    "7ad9b283d03436c6cd0296723188699299cb4e5cf9140b410c59543aa5793c40";
const RAPIDOCR_UPSTREAM_WIN_URL: &str =
    "https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z";
const RAPIDOCR_MIRROR_URLS: &[&str] = &[
    RAPIDOCR_UPSTREAM_WIN_URL,
    "https://gh-proxy.org/https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z",
    "https://ghfast.top/https://github.com/hiroi-sora/RapidOCR-json/releases/download/v0.2.0/RapidOCR-json_v0.2.0.7z",
];

const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PLUGIN_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ZIP_ENTRIES: usize = 2048;
const MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static TEMP_NAME_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_temp_suffix() -> String {
    let seq = TEMP_NAME_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}_{seq}", std::process::id())
}

struct TempFileGuard {
    path: PathBuf,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct TempDirGuard {
    path: PathBuf,
    armed: bool,
}

impl TempDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RapidOcrDownloadSource {
    url: String,
    expected_sha256: String,
}

fn supports_automatic_rapidocr_download_for(is_windows: bool, manifest_url: Option<&str>) -> bool {
    is_windows || manifest_url.is_some_and(|url| !url.trim().is_empty())
}

/// Returns whether one-click RapidOCR download is supported on this platform/environment.
///
/// Mirrors [`OcrPluginManager::install_official_rapidocr_with_progress`]: Windows ships
/// official pinned mirrors out of the box, while non-Windows platforms require a non-empty
/// `CLIPBOARDX_RAPIDOCR_MANIFEST_URL` override.
pub fn supports_automatic_rapidocr_download() -> bool {
    let manifest_url = std::env::var("CLIPBOARDX_RAPIDOCR_MANIFEST_URL").ok();
    supports_automatic_rapidocr_download_for(cfg!(target_os = "windows"), manifest_url.as_deref())
}

/// Locally installed OCR plugin metadata resolved from `<plugins_dir>/<id>/plugin.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledOcrPlugin {
    pub manifest: OcrPluginManifest,
    pub install_dir: PathBuf,
}

/// Manages local ZIP import, authenticated HTTPS plugin downloads,
/// SHA-256 verification, hot loading, and clean uninstallation.
#[derive(Debug, Clone)]
pub struct OcrPluginManager {
    plugins_dir: PathBuf,
}

impl OcrPluginManager {
    pub fn new(plugins_dir: PathBuf) -> Self {
        Self { plugins_dir }
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    /// Scans `<plugins_dir>` and returns all valid installed OCR plugins.
    pub fn list_installed(&self) -> Result<Vec<InstalledOcrPlugin>, OcrError> {
        if !self.plugins_dir.exists() {
            return Ok(Vec::new());
        }

        let entries = fs::read_dir(&self.plugins_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("read plugins dir failed: {err}")))?;

        let mut list = Vec::new();
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("plugin.json");
            if !manifest_path.exists() {
                continue;
            }
            if let Ok(raw) = read_file_with_limit(&manifest_path, MAX_PLUGIN_MANIFEST_BYTES)
                && let Ok(manifest) = serde_json::from_slice::<OcrPluginManifest>(&raw)
                && validate_plugin_id(&manifest.id).is_ok()
                && validate_plugin_executable(&dir, &manifest.executable).is_ok()
            {
                list.push(InstalledOcrPlugin {
                    manifest,
                    install_dir: dir,
                });
            }
        }
        list.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
        Ok(list)
    }

    /// Instantiates a JSON-RPC worker provider for an installed plugin ID.
    pub fn load_provider(&self, plugin_id: &str) -> Result<JsonRpcOcrProvider, OcrError> {
        let installed = self
            .list_installed()?
            .into_iter()
            .find(|p| p.manifest.id == plugin_id)
            .ok_or_else(|| {
                OcrError::Unavailable(format!("OCR plugin not installed: {plugin_id}"))
            })?;
        validate_plugin_executable(&installed.install_dir, &installed.manifest.executable)?;
        Ok(JsonRpcOcrProvider::new(
            installed.manifest,
            installed.install_dir,
        ))
    }

    /// Installs a plugin from a local `.zip` or `.7z` archive with optional SHA-256 verification.
    pub fn install_from_local_zip(
        &self,
        zip_path: &Path,
        expected_sha256: Option<&str>,
    ) -> Result<InstalledOcrPlugin, OcrError> {
        if !zip_path.exists() {
            return Err(OcrError::PluginInvalid(format!(
                "plugin archive not found: {}",
                zip_path.display()
            )));
        }

        if let Some(expected) = expected_sha256.filter(|s| !s.trim().is_empty()) {
            verify_file_sha256(zip_path, expected)?;
        }

        if is_7z_archive(zip_path)? {
            return self.extract_rapidocr_7z_archive(zip_path);
        }

        self.extract_verified_zip(zip_path)
    }

    /// Downloads an OCR plugin package over HTTPS, enforces strict SHA-256 checksum
    /// verification before extraction, and installs it under `<plugins_dir>`.
    pub fn install_from_url(
        &self,
        url: &str,
        expected_sha256: &str,
    ) -> Result<InstalledOcrPlugin, OcrError> {
        self.install_from_url_with_progress(url, expected_sha256, |_, _, _| {})
    }

    /// Downloads an OCR plugin package over HTTPS while reporting streaming progress
    /// `(downloaded_bytes, total_bytes, stage)` before verifying SHA-256 and extracting.
    pub fn install_from_url_with_progress(
        &self,
        url: &str,
        expected_sha256: &str,
        mut on_progress: impl FnMut(u64, Option<u64>, &'static str),
    ) -> Result<InstalledOcrPlugin, OcrError> {
        let trimmed_url = validate_https_url(url, "remote OCR plugin download")?;
        let expected = validate_sha256_hex(expected_sha256)?;

        fs::create_dir_all(&self.plugins_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("create plugins dir failed: {err}")))?;

        let tmp_zip = TempFileGuard::new(
            self.plugins_dir
                .join(format!(".download_{}.zip.tmp", next_temp_suffix())),
        );

        on_progress(0, None, "connecting");

        let agent = build_http_agent(Duration::from_secs(15), Duration::from_secs(120), None);
        let downloaded =
            stream_download_to_file(&agent, trimmed_url, tmp_zip.path(), &mut on_progress)
                .map_err(OcrError::PluginInvalid)?;

        on_progress(downloaded, Some(downloaded), "verifying");
        verify_file_sha256(tmp_zip.path(), expected)?;

        on_progress(downloaded, Some(downloaded), "extracting");
        self.extract_verified_zip(tmp_zip.path())
    }

    /// Downloads and installs the official upstream `RapidOCR-json` offline engine,
    /// falling back across mirror URLs, verifying SHA-256 and archive format before
    /// extracting and generating `plugin.json`.
    pub fn install_official_rapidocr_with_progress(
        &self,
        mut on_progress: impl FnMut(u64, Option<u64>, &'static str),
    ) -> Result<InstalledOcrPlugin, OcrError> {
        // Optional custom manifest override for self-hosted deployments.
        if let Ok(manifest_url) = std::env::var("CLIPBOARDX_RAPIDOCR_MANIFEST_URL")
            && !manifest_url.trim().is_empty()
        {
            return self.install_from_manifest_url(manifest_url.trim(), on_progress);
        }

        if !cfg!(target_os = "windows") {
            return Err(OcrError::PluginInvalid(
                "automatic RapidOCR-json download is currently provided for Windows; use local archive import on this OS".to_owned(),
            ));
        }

        let custom_url = std::env::var("CLIPBOARDX_RAPIDOCR_URL").ok();
        let custom_sha256 = std::env::var("CLIPBOARDX_RAPIDOCR_SHA256").ok();
        let candidate_sources =
            resolve_rapidocr_download_sources(custom_url.as_deref(), custom_sha256.as_deref())?;

        fs::create_dir_all(&self.plugins_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("create plugins dir failed: {err}")))?;

        let tmp_archive = TempFileGuard::new(
            self.plugins_dir
                .join(format!(".rapidocr_download_{}.tmp", next_temp_suffix())),
        );

        let agent = build_http_agent(
            Duration::from_secs(15),
            Duration::from_secs(300),
            Some("ClipboardX-OCR-Installer/0.1"),
        );

        let mut last_err = String::new();
        let mut downloaded_ok = false;

        for source in &candidate_sources {
            on_progress(0, None, "connecting");
            match stream_download_to_file(&agent, &source.url, tmp_archive.path(), &mut on_progress)
            {
                Ok(total) => {
                    on_progress(total, Some(total), "verifying");
                    match verify_downloaded_rapidocr_archive(
                        tmp_archive.path(),
                        &source.expected_sha256,
                    ) {
                        Ok(()) => {
                            downloaded_ok = true;
                            break;
                        }
                        Err(err) => {
                            last_err = format!("{} ({err})", source.url);
                        }
                    }
                }
                Err(err) => {
                    let _ = fs::remove_file(tmp_archive.path());
                    last_err = err;
                }
            }
        }

        if !downloaded_ok {
            return Err(OcrError::PluginInvalid(format!(
                "RapidOCR download failed across all mirrors ({last_err}); you can also import a local .7z/.zip package below"
            )));
        }

        on_progress(1, Some(1), "extracting");
        if is_7z_archive(tmp_archive.path())? {
            self.extract_rapidocr_7z_archive(tmp_archive.path())
        } else {
            self.extract_verified_zip(tmp_archive.path())
        }
    }

    fn install_from_manifest_url(
        &self,
        manifest_url: &str,
        mut on_progress: impl FnMut(u64, Option<u64>, &'static str),
    ) -> Result<InstalledOcrPlugin, OcrError> {
        let trimmed_url = validate_https_url(manifest_url, "CLIPBOARDX_RAPIDOCR_MANIFEST_URL")?;
        on_progress(0, None, "connecting");
        let agent = build_http_agent(Duration::from_secs(10), Duration::from_secs(20), None);

        let mut resp = agent.get(trimmed_url).call().map_err(|err| match err {
            UreqError::StatusCode(code) => {
                OcrError::PluginInvalid(format!("rapidocr manifest unavailable (HTTP {code})"))
            }
            other => OcrError::PluginInvalid(format!("rapidocr manifest request failed: {other}")),
        })?;

        if let Some(len) = resp.body().content_length()
            && len > MAX_PLUGIN_MANIFEST_BYTES
        {
            return Err(OcrError::PluginInvalid(format!(
                "rapidocr manifest exceeds size limit ({len} > {MAX_PLUGIN_MANIFEST_BYTES} bytes)"
            )));
        }

        let mut raw = Vec::new();
        resp.body_mut()
            .as_reader()
            .take(MAX_PLUGIN_MANIFEST_BYTES.saturating_add(1))
            .read_to_end(&mut raw)
            .map_err(|err| {
                OcrError::PluginInvalid(format!("read rapidocr manifest failed: {err}"))
            })?;
        if raw.len() as u64 > MAX_PLUGIN_MANIFEST_BYTES {
            return Err(OcrError::PluginInvalid(format!(
                "rapidocr manifest exceeds size limit ({MAX_PLUGIN_MANIFEST_BYTES} bytes)"
            )));
        }

        let manifest_json: serde_json::Value = serde_json::from_slice(&raw).map_err(|err| {
            OcrError::PluginInvalid(format!("invalid rapidocr manifest JSON: {err}"))
        })?;
        let target_key = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
        let asset = manifest_json
            .get("platforms")
            .and_then(|p| p.get(&target_key))
            .ok_or_else(|| {
                OcrError::PluginInvalid(format!("no rapidocr package for platform {target_key}"))
            })?;
        let url = asset
            .get("url")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| OcrError::PluginInvalid("manifest missing asset url".to_owned()))?;
        let sha256 = asset
            .get("sha256")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| OcrError::PluginInvalid("manifest missing asset sha256".to_owned()))?;

        self.install_from_url_with_progress(url, sha256, on_progress)
    }

    /// Extracts an upstream `RapidOCR-json` `.7z` package, locates `RapidOCR-json.exe`,
    /// writes a valid `plugin.json` descriptor, and installs it atomically into `<plugins_dir>`.
    fn extract_rapidocr_7z_archive(
        &self,
        archive_path: &Path,
    ) -> Result<InstalledOcrPlugin, OcrError> {
        fs::create_dir_all(&self.plugins_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("create plugins dir failed: {err}")))?;

        let staging_root = TempDirGuard::new(
            self.plugins_dir
                .join(format!(".staging_7z_{}", next_temp_suffix())),
        );
        if staging_root.path().exists() {
            let _ = fs::remove_dir_all(staging_root.path());
        }
        fs::create_dir_all(staging_root.path())
            .map_err(|err| OcrError::PluginInvalid(format!("create staging dir failed: {err}")))?;

        extract_7z_via_system_tool(archive_path, staging_root.path())?;

        let Some(exe_path) = find_file_recursive(staging_root.path(), "RapidOCR-json.exe", 3)
        else {
            return Err(OcrError::PluginInvalid(
                "extracted archive does not contain RapidOCR-json.exe".to_owned(),
            ));
        };
        let Some(package_root) = exe_path.parent().map(Path::to_path_buf) else {
            return Err(OcrError::PluginInvalid(
                "failed to resolve RapidOCR-json directory".to_owned(),
            ));
        };

        let manifest = OcrPluginManifest {
            id: RAPIDOCR_PLUGIN_ID.to_owned(),
            name: "RapidOCR ONNX".to_owned(),
            version: RAPIDOCR_RELEASE_VERSION.to_owned(),
            description: "PP-OCRv4 offline recognition via RapidOCR-json".to_owned(),
            executable: "RapidOCR-json.exe".to_owned(),
            args: vec!["--ensureAscii=1".to_owned()],
            languages: vec!["zh".to_owned(), "en".to_owned()],
            protocol: OcrPluginProtocol::RapidOcrJson,
        };
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)
            .map_err(|err| OcrError::PluginInvalid(format!("serialize plugin.json: {err}")))?;
        fs::write(package_root.join("plugin.json"), manifest_bytes)
            .map_err(|err| OcrError::PluginInvalid(format!("write plugin.json: {err}")))?;

        let target_dir = self.plugins_dir.join(RAPIDOCR_PLUGIN_ID);
        if target_dir.exists() {
            fs::remove_dir_all(&target_dir).map_err(|err| {
                OcrError::PluginInvalid(format!("replace existing rapidocr plugin: {err}"))
            })?;
        }
        fs::rename(&package_root, &target_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("finalize rapidocr install: {err}")))?;

        Ok(InstalledOcrPlugin {
            manifest,
            install_dir: target_dir,
        })
    }

    /// Removes an installed plugin directory cleanly.
    pub fn uninstall(&self, plugin_id: &str) -> Result<(), OcrError> {
        validate_plugin_id(plugin_id)?;
        let target = self.plugins_dir.join(plugin_id);
        if target.exists() {
            fs::remove_dir_all(&target)
                .map_err(|err| OcrError::PluginInvalid(format!("remove plugin failed: {err}")))?;
        }
        Ok(())
    }

    fn extract_verified_zip(&self, zip_path: &Path) -> Result<InstalledOcrPlugin, OcrError> {
        self.extract_verified_zip_with_limits(
            zip_path,
            MAX_PLUGIN_MANIFEST_BYTES,
            MAX_ZIP_ENTRIES,
            MAX_ZIP_TOTAL_UNCOMPRESSED_BYTES,
        )
    }

    fn extract_verified_zip_with_limits(
        &self,
        zip_path: &Path,
        max_manifest_bytes: u64,
        max_entries: usize,
        max_total_bytes: u64,
    ) -> Result<InstalledOcrPlugin, OcrError> {
        fs::create_dir_all(&self.plugins_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("create plugins dir failed: {err}")))?;

        let file = File::open(zip_path)
            .map_err(|err| OcrError::PluginInvalid(format!("open plugin zip failed: {err}")))?;
        let mut zip = ZipArchive::new(file)
            .map_err(|err| OcrError::PluginInvalid(format!("invalid plugin zip: {err}")))?;

        if zip.len() > max_entries {
            return Err(OcrError::PluginInvalid(format!(
                "plugin archive entry count exceeds limit ({} > {max_entries})",
                zip.len()
            )));
        }

        let manifest: OcrPluginManifest = {
            let mf = zip.by_name("plugin.json").map_err(|_| {
                OcrError::PluginInvalid("plugin package missing root plugin.json".to_owned())
            })?;
            let mut raw = Vec::new();
            mf.take(max_manifest_bytes.saturating_add(1))
                .read_to_end(&mut raw)
                .map_err(|err| {
                    OcrError::PluginInvalid(format!("read plugin.json failed: {err}"))
                })?;
            if raw.len() as u64 > max_manifest_bytes {
                return Err(OcrError::PluginInvalid(format!(
                    "plugin.json exceeds maximum size ({max_manifest_bytes} bytes)"
                )));
            }
            serde_json::from_slice(&raw)
                .map_err(|err| OcrError::PluginInvalid(format!("invalid plugin.json: {err}")))?
        };

        validate_plugin_id(&manifest.id)?;

        let target_dir = self.plugins_dir.join(&manifest.id);
        validate_plugin_executable(&target_dir, &manifest.executable)?;

        let mut staging_dir = TempDirGuard::new(self.plugins_dir.join(format!(
            ".staging_{}_{}",
            manifest.id,
            next_temp_suffix()
        )));
        if staging_dir.path().exists() {
            let _ = fs::remove_dir_all(staging_dir.path());
        }
        fs::create_dir_all(staging_dir.path())
            .map_err(|err| OcrError::PluginInvalid(format!("create staging dir failed: {err}")))?;

        let mut total_extracted = 0u64;
        for i in 0..zip.len() {
            let entry = zip
                .by_index(i)
                .map_err(|err| OcrError::PluginInvalid(format!("read zip entry failed: {err}")))?;
            if entry.is_symlink() {
                return Err(OcrError::PluginInvalid(
                    "symbolic links are forbidden in plugin archives".to_owned(),
                ));
            }
            let Some(rel_path) = entry.enclosed_name() else {
                return Err(OcrError::PluginInvalid(
                    "unsafe path traversal in plugin archive".to_owned(),
                ));
            };
            let dest = staging_dir.path().join(&rel_path);
            if entry.is_dir() {
                fs::create_dir_all(&dest)
                    .map_err(|err| OcrError::PluginInvalid(format!("mkdir failed: {err}")))?;
            } else {
                if let Some(parent) = dest.parent() {
                    fs::create_dir_all(parent)
                        .map_err(|err| OcrError::PluginInvalid(format!("mkdir failed: {err}")))?;
                }
                let mut out = File::create(&dest)
                    .map_err(|err| OcrError::PluginInvalid(format!("create file failed: {err}")))?;
                let remaining = max_total_bytes.saturating_sub(total_extracted);
                let mut limited = entry.take(remaining.saturating_add(1));
                let written = io::copy(&mut limited, &mut out).map_err(|err| {
                    OcrError::PluginInvalid(format!("extract file failed: {err}"))
                })?;
                total_extracted = total_extracted.saturating_add(written);
                if total_extracted > max_total_bytes {
                    drop(out);
                    return Err(OcrError::PluginInvalid(format!(
                        "plugin archive uncompressed size exceeds limit ({max_total_bytes} bytes)"
                    )));
                }
            }
        }

        validate_plugin_executable(staging_dir.path(), &manifest.executable)?;

        if target_dir.exists() {
            fs::remove_dir_all(&target_dir).map_err(|err| {
                OcrError::PluginInvalid(format!("replace existing plugin: {err}"))
            })?;
        }
        fs::rename(staging_dir.path(), &target_dir)
            .map_err(|err| OcrError::PluginInvalid(format!("finalize plugin install: {err}")))?;
        staging_dir.disarm();

        Ok(InstalledOcrPlugin {
            manifest,
            install_dir: target_dir,
        })
    }
}

fn validate_https_url<'a>(url: &'a str, context: &str) -> Result<&'a str, OcrError> {
    let trimmed = url.trim();
    if !trimmed.to_ascii_lowercase().starts_with("https://") {
        return Err(OcrError::PluginInvalid(format!(
            "{context} requires https:// URL"
        )));
    }
    Ok(trimmed)
}

fn validate_sha256_hex(expected_sha256: &str) -> Result<&str, OcrError> {
    let expected = expected_sha256.trim();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(OcrError::PluginInvalid(
            "remote plugin installation requires a valid 64-char SHA-256 checksum".to_owned(),
        ));
    }
    Ok(expected)
}

fn resolve_rapidocr_download_sources(
    custom_url: Option<&str>,
    custom_sha256: Option<&str>,
) -> Result<Vec<RapidOcrDownloadSource>, OcrError> {
    let mut sources = Vec::with_capacity(RAPIDOCR_MIRROR_URLS.len() + 1);

    if let Some(url) = custom_url.map(str::trim).filter(|s| !s.is_empty()) {
        let safe_url = validate_https_url(url, "CLIPBOARDX_RAPIDOCR_URL")?;
        let expected_sha256 = match custom_sha256.map(str::trim).filter(|s| !s.is_empty()) {
            Some(sha) => validate_sha256_hex(sha)?.to_owned(),
            None => RAPIDOCR_WIN_V020_SHA256.to_owned(),
        };
        sources.push(RapidOcrDownloadSource {
            url: safe_url.to_owned(),
            expected_sha256,
        });
    }

    for url in RAPIDOCR_MIRROR_URLS {
        sources.push(RapidOcrDownloadSource {
            url: (*url).to_owned(),
            expected_sha256: RAPIDOCR_WIN_V020_SHA256.to_owned(),
        });
    }

    Ok(sources)
}

fn verify_downloaded_rapidocr_archive(
    archive_path: &Path,
    expected_sha256: &str,
) -> Result<(), OcrError> {
    if let Err(err) = verify_file_sha256(archive_path, expected_sha256) {
        let _ = fs::remove_file(archive_path);
        return Err(err);
    }
    if !(is_7z_archive(archive_path)? || is_zip_archive(archive_path)?) {
        let _ = fs::remove_file(archive_path);
        return Err(OcrError::PluginInvalid(
            "unexpected non-archive response after download".to_owned(),
        ));
    }
    Ok(())
}

fn read_file_with_limit(path: &Path, max_bytes: u64) -> Result<Vec<u8>, OcrError> {
    let file = File::open(path)
        .map_err(|err| OcrError::PluginInvalid(format!("open file failed: {err}")))?;
    let mut raw = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|err| OcrError::PluginInvalid(format!("read file failed: {err}")))?;
    if raw.len() as u64 > max_bytes {
        return Err(OcrError::PluginInvalid(format!(
            "file exceeds maximum size ({max_bytes} bytes)"
        )));
    }
    Ok(raw)
}

fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), OcrError> {
    let mut file = File::open(path)
        .map_err(|err| OcrError::PluginInvalid(format!("open file for sha256 failed: {err}")))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            OcrError::PluginInvalid(format!("read file for sha256 failed: {err}"))
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex::encode(hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        return Err(OcrError::PluginInvalid(format!(
            "SHA-256 mismatch: expected {}, got {actual}",
            expected_hex.trim()
        )));
    }
    Ok(())
}

fn validate_plugin_id(id: &str) -> Result<(), OcrError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
    if !valid {
        return Err(OcrError::PluginInvalid(format!("invalid plugin id: {id}")));
    }
    Ok(())
}

fn build_http_agent(
    connect_timeout: Duration,
    total_timeout: Duration,
    user_agent: Option<&str>,
) -> Agent {
    let tls_config = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let mut builder = Agent::config_builder()
        .https_only(true)
        .timeout_connect(Some(connect_timeout))
        .timeout_global(Some(total_timeout))
        .tls_config(tls_config)
        .proxy(Proxy::try_from_env());
    if let Some(ua) = user_agent {
        builder = builder.user_agent(ua);
    }
    builder.build().into()
}

fn copy_limited_download_stream<R: Read>(
    reader: &mut R,
    content_length: Option<u64>,
    dest: &Path,
    max_bytes: u64,
    on_progress: &mut impl FnMut(u64, Option<u64>, &'static str),
) -> Result<u64, String> {
    if let Some(total) = content_length
        && total > max_bytes
    {
        let _ = fs::remove_file(dest);
        return Err(format!(
            "download exceeds maximum size limit ({total} > {max_bytes} bytes)"
        ));
    }

    let mut out = File::create(dest).map_err(|err| format!("create temp archive: {err}"))?;
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded = 0u64;
    loop {
        let n = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(err) => {
                drop(out);
                let _ = fs::remove_file(dest);
                return Err(format!("read download stream failed: {err}"));
            }
        };
        if n == 0 {
            break;
        }
        let next_total = downloaded.saturating_add(n as u64);
        if next_total > max_bytes {
            drop(out);
            let _ = fs::remove_file(dest);
            return Err(format!(
                "download stream exceeds maximum size limit ({max_bytes} bytes)"
            ));
        }
        if let Err(err) = out.write_all(&buf[..n]) {
            drop(out);
            let _ = fs::remove_file(dest);
            return Err(format!("write temp archive: {err}"));
        }
        downloaded = next_total;
        on_progress(downloaded, content_length, "downloading");
    }
    Ok(downloaded)
}

fn stream_download_to_file(
    agent: &Agent,
    url: &str,
    dest: &Path,
    on_progress: &mut impl FnMut(u64, Option<u64>, &'static str),
) -> Result<u64, String> {
    let mut resp = agent.get(url).call().map_err(|err| match err {
        UreqError::StatusCode(code) => format!("HTTP {code} from {url}"),
        other => format!("request {url} failed: {other}"),
    })?;
    let total_bytes = resp.body().content_length();
    let mut reader = resp.body_mut().as_reader();
    copy_limited_download_stream(
        &mut reader,
        total_bytes,
        dest,
        MAX_DOWNLOAD_BYTES,
        on_progress,
    )
}

fn read_magic_header(path: &Path) -> Result<[u8; 6], OcrError> {
    let mut f = File::open(path)
        .map_err(|err| OcrError::PluginInvalid(format!("open archive header failed: {err}")))?;
    let mut header = [0u8; 6];
    let n = f
        .read(&mut header)
        .map_err(|err| OcrError::PluginInvalid(format!("read archive header failed: {err}")))?;
    if n < 4 {
        return Ok([0u8; 6]);
    }
    Ok(header)
}

fn is_7z_archive(path: &Path) -> Result<bool, OcrError> {
    Ok(read_magic_header(path)? == [0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C])
}

fn is_zip_archive(path: &Path) -> Result<bool, OcrError> {
    let h = read_magic_header(path)?;
    Ok(h[0] == b'P' && h[1] == b'K')
}

/// Extracts a `.7z` archive using Windows built-in `tar` (libarchive) or `7z` if available.
fn extract_7z_via_system_tool(archive_path: &Path, dest_dir: &Path) -> Result<(), OcrError> {
    let mut tar_cmd = Command::new("tar");
    tar_cmd
        .arg("-xf")
        .arg(archive_path)
        .arg("-C")
        .arg(dest_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        tar_cmd.creation_flags(CREATE_NO_WINDOW);
    }

    if let Ok(output) = tar_cmd.output()
        && output.status.success()
    {
        return Ok(());
    }

    let candidates: &[&str] = &[
        "7z",
        "7za",
        r"C:\Program Files\7-Zip\7z.exe",
        r"C:\Program Files (x86)\7-Zip\7z.exe",
    ];
    for bin in candidates {
        let mut cmd = Command::new(bin);
        cmd.arg("x")
            .arg("-y")
            .arg(format!("-o{}", dest_dir.display()))
            .arg(archive_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        if let Ok(status) = cmd.status()
            && status.success()
        {
            return Ok(());
        }
    }

    Err(OcrError::PluginInvalid(
        "failed to extract .7z archive: ensure Windows tar or 7-Zip is available".to_owned(),
    ))
}

fn find_file_recursive(dir: &Path, file_name: &str, max_depth: usize) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
        {
            return Some(path);
        } else if path.is_dir() && max_depth > 0 {
            subdirs.push(path);
        }
    }
    for sub in subdirs {
        if let Some(found) = find_file_recursive(&sub, file_name, max_depth - 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::ZipWriter;
    use zip::write::SimpleFileOptions;

    fn make_test_dir(prefix: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{prefix}_{}", next_temp_suffix()));
        let _ = fs::remove_dir_all(&dir);
        assert!(fs::create_dir_all(&dir).is_ok());
        dir
    }

    fn build_custom_plugin_zip(
        path: &Path,
        id: &str,
        executable: &str,
        traversal_entry: bool,
        extra_entries: usize,
        payload_bytes: &[u8],
    ) -> Result<String, String> {
        let file = File::create(path).map_err(|e| e.to_string())?;
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        let manifest = serde_json::json!({
            "id": id,
            "name": "Test RapidOCR",
            "version": "1.0.0",
            "description": "Local OCR test plugin",
            "executable": executable,
            "args": [],
            "languages": ["zh", "en"]
        });
        zip.start_file("plugin.json", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(manifest.to_string().as_bytes())
            .map_err(|e| e.to_string())?;

        zip.start_file("runner.bin", opts)
            .map_err(|e| e.to_string())?;
        zip.write_all(payload_bytes).map_err(|e| e.to_string())?;

        for idx in 0..extra_entries {
            zip.start_file(format!("extra_{idx}.txt"), opts)
                .map_err(|e| e.to_string())?;
            zip.write_all(b"x").map_err(|e| e.to_string())?;
        }

        if traversal_entry {
            zip.start_file("../escape.txt", opts)
                .map_err(|e| e.to_string())?;
            zip.write_all(b"bad").map_err(|e| e.to_string())?;
        }
        zip.finish().map_err(|e| e.to_string())?;

        let bytes = fs::read(path).map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        Ok(hex::encode(hasher.finalize()))
    }

    fn build_test_plugin_zip(
        path: &Path,
        id: &str,
        traversal_entry: bool,
    ) -> Result<String, String> {
        build_custom_plugin_zip(
            path,
            id,
            "runner.bin",
            traversal_entry,
            0,
            b"binary-content",
        )
    }

    #[test]
    fn plugin_installer_verifies_sha256_prevents_traversal_and_uninstalls() {
        let dir = make_test_dir("clipboardx_plugin_test");

        let mgr = OcrPluginManager::new(dir.join("plugins"));
        let good_zip = dir.join("good.zip");
        let sha_res = build_test_plugin_zip(&good_zip, "rapidocr.onnx", false);
        assert!(sha_res.is_ok());
        let Ok(sha) = sha_res else {
            return;
        };

        // Wrong checksum must be rejected.
        assert!(
            mgr.install_from_local_zip(&good_zip, Some(&"0".repeat(64)))
                .is_err()
        );

        // Matching checksum installs cleanly and lists plugin.
        let installed = mgr.install_from_local_zip(&good_zip, Some(&sha));
        assert!(installed.is_ok());
        assert_eq!(mgr.list_installed().map(|v| v.len()).unwrap_or(0), 1);

        // Traversal entry inside zip must be blocked.
        let evil_zip = dir.join("evil.zip");
        assert!(build_test_plugin_zip(&evil_zip, "evil.ocr", true).is_ok());
        assert!(mgr.install_from_local_zip(&evil_zip, None).is_err());

        assert!(mgr.uninstall("rapidocr.onnx").is_ok());
        assert_eq!(mgr.list_installed().map(|v| v.len()).unwrap_or(99), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_install_rejects_non_https_and_invalid_sha256_before_network() {
        let dir = make_test_dir("clipboardx_plugin_validation_test");
        let mgr = OcrPluginManager::new(dir.clone());

        let valid_sha = "a".repeat(64);
        assert!(
            mgr.install_from_url("http://example.com/plugin.zip", &valid_sha)
                .is_err()
        );
        assert!(
            mgr.install_from_url("https://example.com/plugin.zip", "not-a-sha256")
                .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rapidocr_sources_enforce_https_and_sha256_pinning() {
        // Non-HTTPS custom override must be rejected immediately.
        assert!(
            resolve_rapidocr_download_sources(Some("http://evil.example/rapidocr.7z"), None)
                .is_err()
        );

        // Invalid custom SHA-256 must be rejected immediately.
        assert!(
            resolve_rapidocr_download_sources(
                Some("https://mirror.example/rapidocr.7z"),
                Some("deadbeef"),
            )
            .is_err()
        );

        // Custom HTTPS URL without explicit SHA-256 falls back to official pinned SHA-256.
        let default_pinned =
            resolve_rapidocr_download_sources(Some("https://mirror.example/rapidocr.7z"), None);
        assert!(default_pinned.is_ok());
        if let Ok(sources) = default_pinned {
            assert_eq!(sources.len(), RAPIDOCR_MIRROR_URLS.len() + 1);
            assert_eq!(sources[0].url, "https://mirror.example/rapidocr.7z");
            assert_eq!(sources[0].expected_sha256, RAPIDOCR_WIN_V020_SHA256);
            for mirror in &sources[1..] {
                assert_eq!(mirror.expected_sha256, RAPIDOCR_WIN_V020_SHA256);
            }
        }

        // Explicit custom SHA-256 applies only to custom URL; official mirrors stay pinned.
        let custom_sha = "b".repeat(64);
        let custom_pinned = resolve_rapidocr_download_sources(
            Some("https://mirror.example/custom.7z"),
            Some(&custom_sha),
        );
        assert!(custom_pinned.is_ok());
        if let Ok(sources) = custom_pinned {
            assert_eq!(sources[0].expected_sha256, custom_sha);
            for mirror in &sources[1..] {
                assert_eq!(mirror.expected_sha256, RAPIDOCR_WIN_V020_SHA256);
            }
        }
    }

    #[test]
    fn verify_downloaded_rapidocr_archive_deletes_file_on_sha256_mismatch() {
        let dir = make_test_dir("clipboardx_rapidocr_sha_check");
        let fake_7z = dir.join("tampered.7z");
        let mut content = vec![0x37, 0x7A, 0xBC, 0xAF, 0x27, 0x1C];
        content.extend_from_slice(b"tampered-payload");
        assert!(fs::write(&fake_7z, &content).is_ok());

        let err = verify_downloaded_rapidocr_archive(&fake_7z, RAPIDOCR_WIN_V020_SHA256);
        assert!(err.is_err());
        assert!(
            !fake_7z.exists(),
            "tampered archive must be deleted immediately on SHA-256 mismatch"
        );

        // Matching SHA-256 with valid archive magic passes verification.
        let valid_7z = dir.join("valid.7z");
        assert!(fs::write(&valid_7z, &content).is_ok());
        let mut hasher = Sha256::new();
        hasher.update(&content);
        let expected = hex::encode(hasher.finalize());
        assert!(verify_downloaded_rapidocr_archive(&valid_7z, &expected).is_ok());
        assert!(valid_7z.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_stream_enforces_content_length_and_streaming_size_limits() {
        let dir = make_test_dir("clipboardx_download_limit");

        // 1. Pre-reject when Content-Length exceeds limit.
        let dest_header = dir.join("header_over.tmp");
        let mut cursor = Cursor::new(b"small".to_vec());
        let header_res = copy_limited_download_stream(
            &mut cursor,
            Some(1024),
            &dest_header,
            512,
            &mut |_, _, _| {},
        );
        assert!(header_res.is_err());
        assert!(!dest_header.exists());

        // 2. Abort mid-stream when actual bytes exceed limit without Content-Length and clean up.
        let dest_stream = dir.join("stream_over.tmp");
        let big_payload = vec![0xAB; 2048];
        let mut cursor = Cursor::new(big_payload);
        let stream_res =
            copy_limited_download_stream(&mut cursor, None, &dest_stream, 1024, &mut |_, _, _| {});
        assert!(stream_res.is_err());
        assert!(
            !dest_stream.exists(),
            "oversized download temp file must be deleted on abort"
        );

        // 3. Within limit succeeds cleanly.
        let dest_ok = dir.join("within_limit.tmp");
        let ok_payload = vec![0xCD; 512];
        let mut cursor = Cursor::new(ok_payload);
        let ok_res =
            copy_limited_download_stream(&mut cursor, Some(512), &dest_ok, 1024, &mut |_, _, _| {});
        assert_eq!(ok_res.ok(), Some(512));
        assert!(dest_ok.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extraction_enforces_manifest_entry_and_total_byte_limits_and_cleans_staging() {
        let dir = make_test_dir("clipboardx_zip_limits");
        let plugins_dir = dir.join("plugins");
        let mgr = OcrPluginManager::new(plugins_dir.clone());

        // 1. Entry count exceeded.
        let many_zip = dir.join("many_entries.zip");
        assert!(
            build_custom_plugin_zip(&many_zip, "many.ocr", "runner.bin", false, 5, b"ok").is_ok()
        );
        assert!(
            mgr.extract_verified_zip_with_limits(&many_zip, 1024 * 1024, 4, 1024 * 1024)
                .is_err()
        );

        // 2. Manifest size exceeded.
        let big_manifest_zip = dir.join("big_manifest.zip");
        assert!(
            build_custom_plugin_zip(
                &big_manifest_zip,
                "bigmf.ocr",
                "runner.bin",
                false,
                0,
                b"ok"
            )
            .is_ok()
        );
        assert!(
            mgr.extract_verified_zip_with_limits(&big_manifest_zip, 32, 16, 1024 * 1024)
                .is_err()
        );

        // 3. Total uncompressed bytes exceeded -> must fail and clean up staging directory.
        let bomb_zip = dir.join("bomb.zip");
        let payload = vec![b'A'; 4096];
        assert!(
            build_custom_plugin_zip(&bomb_zip, "bomb.ocr", "runner.bin", false, 0, &payload)
                .is_ok()
        );
        assert!(
            mgr.extract_verified_zip_with_limits(&bomb_zip, 1024 * 1024, 16, 1024)
                .is_err()
        );

        // Verify no leftover staging directories remain under plugins_dir.
        let leftover_staging = fs::read_dir(&plugins_dir)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.file_name()
                            .to_str()
                            .is_some_and(|name| name.starts_with(".staging_"))
                    })
                    .count()
            })
            .unwrap_or(99);
        assert_eq!(leftover_staging, 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_executable_traversal_blocked_in_extract_list_and_load() {
        let dir = make_test_dir("clipboardx_exe_traversal");
        let plugins_dir = dir.join("plugins");
        let mgr = OcrPluginManager::new(plugins_dir.clone());

        // 1. Blocked during ZIP extraction (absolute and parent traversal).
        for (idx, bad_exe) in [
            "/bin/sh",
            "C:\\Windows\\System32\\cmd.exe",
            "../outside.exe",
            "sub/../../escape.exe",
        ]
        .iter()
        .enumerate()
        {
            let bad_zip = dir.join(format!("bad_exe_{idx}.zip"));
            assert!(
                build_custom_plugin_zip(&bad_zip, "bad.exe.ocr", bad_exe, false, 0, b"x").is_ok()
            );
            assert!(
                mgr.install_from_local_zip(&bad_zip, None).is_err(),
                "ZIP with malicious executable {bad_exe:?} must be rejected"
            );
        }

        // 2. Pre-planted malicious plugin.json on disk must be filtered by list_installed & load_provider.
        let planted_dir = plugins_dir.join("planted.evil");
        assert!(fs::create_dir_all(&planted_dir).is_ok());
        let evil_manifest = serde_json::json!({
            "id": "planted.evil",
            "name": "Planted Evil",
            "version": "1.0.0",
            "executable": "../evil.exe",
            "args": [],
            "languages": ["en"]
        });
        assert!(
            fs::write(
                planted_dir.join("plugin.json"),
                evil_manifest.to_string().as_bytes()
            )
            .is_ok()
        );

        assert_eq!(mgr.list_installed().map(|v| v.len()).unwrap_or(99), 0);
        assert!(mgr.load_provider("planted.evil").is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn next_temp_suffix_is_unique_across_calls() {
        let a = next_temp_suffix();
        let b = next_temp_suffix();
        assert_ne!(a, b);
    }

    #[test]
    fn automatic_rapidocr_download_probe_matches_platform_and_manifest_policy() {
        // Windows supports built-in pinned RapidOCR mirrors without custom manifest override.
        assert!(supports_automatic_rapidocr_download_for(true, None));
        assert!(supports_automatic_rapidocr_download_for(true, Some("")));

        // Non-Windows requires a non-empty CLIPBOARDX_RAPIDOCR_MANIFEST_URL override.
        assert!(!supports_automatic_rapidocr_download_for(false, None));
        assert!(!supports_automatic_rapidocr_download_for(false, Some("")));
        assert!(!supports_automatic_rapidocr_download_for(
            false,
            Some("   \t\n ")
        ));
        assert!(supports_automatic_rapidocr_download_for(
            false,
            Some("https://mirror.example.com/rapidocr-manifest.json")
        ));

        #[cfg(target_os = "windows")]
        assert!(supports_automatic_rapidocr_download());
    }
}
