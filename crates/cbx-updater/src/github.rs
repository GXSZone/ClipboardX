//! Zero-telemetry GitHub Releases polling and Ed25519 manifest evaluation client.

use std::time::Duration;

use cbx_domain::{UpdateChannel, UpdateClient, UpdateReleaseInfo, UpdaterError};
use serde::Deserialize;
use ureq::ResponseExt;

use crate::http::{format_http_error, send_get_with_fallback};
use crate::manifest::{
    DEFAULT_RELEASE_PUBLIC_KEY_HEX, RELEASE_MANIFEST_ASSET_NAME, SignedUpdateManifest,
    canonical_asset_signing_bytes, is_newer_semver, platform_key_for_strategy, verify_ed25519_hex,
};

const DEFAULT_GITHUB_RELEASES_URL: &str =
    "https://api.github.com/repos/GXSZone/ClipboardX/releases";
const DEFAULT_GITHUB_LATEST_WEB_URL: &str = "https://github.com/GXSZone/ClipboardX/releases/latest";
const DEFAULT_GITHUB_RELEASE_TAG_BASE_URL: &str =
    "https://github.com/GXSZone/ClipboardX/releases/tag";
const DEFAULT_GITHUB_DOWNLOAD_BASE_URL: &str =
    "https://github.com/GXSZone/ClipboardX/releases/download";

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    name: String,
    browser_download_url: String,
}

/// Zero-telemetry GitHub Releases updater checking Ed25519-signed `clipboardx-manifest.json`.
#[derive(Debug, Clone)]
pub struct GitHubUpdateClient {
    current_version: String,
    platform_key: String,
    public_key_hex: String,
    releases_api_url: String,
}

impl GitHubUpdateClient {
    pub fn new(current_version: impl Into<String>) -> Self {
        let strategy = crate::lifecycle::detect_self_update_strategy();
        Self {
            current_version: current_version.into(),
            platform_key: platform_key_for_strategy(strategy).to_owned(),
            public_key_hex: DEFAULT_RELEASE_PUBLIC_KEY_HEX.to_owned(),
            releases_api_url: DEFAULT_GITHUB_RELEASES_URL.to_owned(),
        }
    }

    pub fn with_public_key_hex(mut self, key_hex: impl Into<String>) -> Self {
        self.public_key_hex = key_hex.into();
        self
    }

    pub fn with_releases_api_url(mut self, url: impl Into<String>) -> Self {
        self.releases_api_url = url.into();
        self
    }

    pub fn with_platform_key(mut self, platform_key: impl Into<String>) -> Self {
        self.platform_key = platform_key.into();
        self
    }

    pub fn public_key_hex(&self) -> &str {
        &self.public_key_hex
    }

    pub fn platform_key(&self) -> &str {
        &self.platform_key
    }

    /// Evaluates a fetched signed manifest JSON against current version, channel, and public key.
    pub fn evaluate_manifest_json(
        &self,
        manifest_json: &str,
        channel: UpdateChannel,
    ) -> Result<Option<UpdateReleaseInfo>, UpdaterError> {
        let manifest: SignedUpdateManifest = serde_json::from_str(manifest_json)
            .map_err(|err| UpdaterError::network(format!("invalid release manifest: {err}")))?;

        if !matches!(manifest.schema_version, 1 | 2) {
            return Err(UpdaterError::VerificationFailed);
        }

        if !crate::manifest::version_matches_update_channel(&manifest.version, manifest.channel) {
            return Err(UpdaterError::VerificationFailed);
        }

        let Some(manifest_sig) = manifest.manifest_signature_hex.as_deref() else {
            // Schema v1 manifests without a detached top-level signature leave version, notes,
            // published_at and asset URLs unauthenticated; reject them instead of trusting only
            // the per-asset signature.
            return Err(UpdaterError::VerificationFailed);
        };
        let manifest_msg = crate::manifest::canonical_manifest_signing_bytes(&manifest);
        verify_ed25519_hex(&self.public_key_hex, &manifest_msg, manifest_sig)?;

        if channel == UpdateChannel::Stable && manifest.channel == UpdateChannel::Beta {
            return Ok(None);
        }

        if !is_newer_semver(&self.current_version, &manifest.version) {
            return Ok(None);
        }

        let Some(asset) = manifest.assets.get(&self.platform_key) else {
            return Ok(None);
        };

        if !asset
            .url
            .trim()
            .to_ascii_lowercase()
            .starts_with("https://")
        {
            return Err(UpdaterError::VerificationFailed);
        }

        let msg =
            canonical_asset_signing_bytes(&manifest.version, &self.platform_key, &asset.sha256_hex);
        verify_ed25519_hex(&self.public_key_hex, &msg, &asset.signature_hex)?;

        let release_url = format!(
            "{DEFAULT_GITHUB_RELEASE_TAG_BASE_URL}/v{}",
            manifest.version.trim_start_matches(['v', 'V'])
        );

        Ok(Some(UpdateReleaseInfo {
            version: manifest.version,
            published_at: manifest.published_at,
            release_url,
            notes: manifest.notes,
            download_url: asset.url.clone(),
            sha256_hex: asset.sha256_hex.clone(),
            signature_hex: asset.signature_hex.clone(),
        }))
    }
}

impl GitHubUpdateClient {
    fn check_latest_via_api(
        &self,
        channel: UpdateChannel,
        user_agent: &str,
    ) -> Result<Option<UpdateReleaseInfo>, UpdaterError> {
        let timeout = Duration::from_secs(12);
        let api_url = if self.releases_api_url == DEFAULT_GITHUB_RELEASES_URL {
            format!("{DEFAULT_GITHUB_RELEASES_URL}?per_page=10")
        } else {
            self.releases_api_url.clone()
        };

        let releases: Vec<GitHubReleaseDto> = send_get_with_fallback(
            timeout,
            user_agent,
            &api_url,
            Some("application/vnd.github+json"),
        )?
        .body_mut()
        .read_json()
        .map_err(|err| UpdaterError::network(format_http_error(&err)))?;

        for rel in releases {
            if rel.draft {
                continue;
            }
            if channel == UpdateChannel::Stable && rel.prerelease {
                continue;
            }
            if !is_newer_semver(&self.current_version, &rel.tag_name) {
                continue;
            }
            let Some(manifest_asset) = rel
                .assets
                .iter()
                .find(|a| a.name == RELEASE_MANIFEST_ASSET_NAME)
            else {
                continue;
            };
            if !manifest_asset.browser_download_url.starts_with("https://") {
                continue;
            }
            let manifest_json = send_get_with_fallback(
                timeout,
                user_agent,
                &manifest_asset.browser_download_url,
                None,
            )?
            .body_mut()
            .read_to_string()
            .map_err(|err| UpdaterError::network(format_http_error(&err)))?;

            if let Some(mut verified) = self.evaluate_manifest_json(&manifest_json, channel)? {
                if rel.html_url.starts_with("https://") {
                    verified.release_url = rel.html_url;
                }
                return Ok(Some(verified));
            }
        }

        Ok(None)
    }

    /// Fallback for unauthenticated API rate limits (HTTP 403/429) or blocked `api.github.com` paths:
    /// follows `github.com/.../releases/latest` redirect to discover the newest tag, then fetches and
    /// verifies `clipboardx-manifest.json` directly with Ed25519 + SHA-256.
    fn check_latest_via_web_redirect(
        &self,
        channel: UpdateChannel,
        user_agent: &str,
    ) -> Result<Option<UpdateReleaseInfo>, UpdaterError> {
        let timeout = Duration::from_secs(12);
        let resp = send_get_with_fallback(
            timeout,
            user_agent,
            DEFAULT_GITHUB_LATEST_WEB_URL,
            Some("text/html"),
        )?;
        let final_url = resp.get_uri().to_string();
        let Some(tag_name) = extract_release_tag_from_url(&final_url) else {
            return Ok(None);
        };
        if !is_newer_semver(&self.current_version, &tag_name) {
            return Ok(None);
        }

        let manifest_url =
            format!("{DEFAULT_GITHUB_DOWNLOAD_BASE_URL}/{tag_name}/{RELEASE_MANIFEST_ASSET_NAME}");
        let mut manifest_resp =
            match send_get_with_fallback(timeout, user_agent, &manifest_url, None) {
                Ok(r) => r,
                Err(UpdaterError::Network(detail)) if detail.message() == "HTTP 404" => {
                    return Ok(None);
                }
                Err(err) => return Err(err),
            };
        let manifest_json = manifest_resp
            .body_mut()
            .read_to_string()
            .map_err(|err| UpdaterError::network(format_http_error(&err)))?;

        self.evaluate_manifest_json(&manifest_json, channel)
    }
}

fn extract_release_tag_from_url(url: &str) -> Option<String> {
    let (_, tag) = url.trim().rsplit_once("/releases/tag/")?;
    let clean = tag.split(['?', '#']).next()?.trim().trim_end_matches('/');
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_owned())
    }
}

impl UpdateClient for GitHubUpdateClient {
    fn check_latest(
        &self,
        channel: UpdateChannel,
    ) -> Result<Option<UpdateReleaseInfo>, UpdaterError> {
        if !self.releases_api_url.starts_with("https://") {
            return Err(UpdaterError::network(
                "update endpoint must use HTTPS".to_owned(),
            ));
        }

        let user_agent = format!("ClipboardX/{}", self.current_version);
        match self.check_latest_via_api(channel, &user_agent) {
            Ok(res) => Ok(res),
            Err(api_err) if self.releases_api_url == DEFAULT_GITHUB_RELEASES_URL => {
                tracing::warn!(error = %api_err, "GitHub API update check failed; trying web redirect fallback");
                match self.check_latest_via_web_redirect(channel, &user_agent) {
                    Ok(res) => Ok(res),
                    Err(web_err) => {
                        tracing::warn!(error = %web_err, "GitHub web update fallback failed");
                        Err(api_err)
                    }
                }
            }
            Err(err) => Err(err),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ed25519_dalek::{Signer, SigningKey};

    use super::*;
    use crate::manifest::ManifestAsset;

    #[test]
    fn evaluates_and_verifies_signed_manifest_respecting_channel_and_https() {
        let signing_key = SigningKey::from_bytes(&[11u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let sha = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let sig_hex = hex::encode(
            signing_key
                .sign(&canonical_asset_signing_bytes(
                    "0.2.0",
                    "windows-x86_64",
                    sha,
                ))
                .to_bytes(),
        );

        let mut assets = BTreeMap::new();
        assets.insert(
            "windows-x86_64".to_owned(),
            ManifestAsset {
                url: "https://github.com/GXSZone/ClipboardX/releases/download/v0.2.0/clipboardx-windows-x86_64.zip".to_owned(),
                sha256_hex: sha.to_owned(),
                signature_hex: sig_hex.clone(),
                size_bytes: 4096,
            },
        );

        let mut manifest = SignedUpdateManifest {
            schema_version: 1,
            version: "0.2.0".to_owned(),
            channel: UpdateChannel::Beta,
            published_at: "2026-11-23T00:00:00Z".to_owned(),
            notes: "Beta fixes".to_owned(),
            assets,
            manifest_signature_hex: None,
        };
        let manifest_msg = crate::manifest::canonical_manifest_signing_bytes(&manifest);
        manifest.manifest_signature_hex =
            Some(hex::encode(signing_key.sign(&manifest_msg).to_bytes()));
        let json = serde_json::to_string(&manifest).unwrap_or_default();

        let client = GitHubUpdateClient::new("0.1.0")
            .with_platform_key("windows-x86_64")
            .with_public_key_hex(&pub_hex);

        assert!(matches!(
            client.evaluate_manifest_json(&json, UpdateChannel::Stable),
            Ok(None)
        ));

        let found = client
            .evaluate_manifest_json(&json, UpdateChannel::Beta)
            .ok()
            .flatten();
        assert_eq!(found.as_ref().map(|r| r.version.as_str()), Some("0.2.0"));

        // Tampering with release notes or channel must fail manifest_signature_hex verification.
        let mut tampered_notes = manifest.clone();
        tampered_notes.notes = "Forged phishing link".to_owned();
        let tampered_notes_json = serde_json::to_string(&tampered_notes).unwrap_or_default();
        assert!(matches!(
            client.evaluate_manifest_json(&tampered_notes_json, UpdateChannel::Beta),
            Err(UpdaterError::VerificationFailed)
        ));

        // Non-HTTPS download asset URL must fail verification even with a valid signature.
        let mut insecure_assets = BTreeMap::new();
        insecure_assets.insert(
            "windows-x86_64".to_owned(),
            ManifestAsset {
                url: "http://evil.example/clipboardx-windows-x86_64.zip".to_owned(),
                sha256_hex: sha.to_owned(),
                signature_hex: sig_hex,
                size_bytes: 4096,
            },
        );
        let insecure_manifest = SignedUpdateManifest {
            assets: insecure_assets,
            ..manifest
        };
        let insecure_json = serde_json::to_string(&insecure_manifest).unwrap_or_default();
        assert!(matches!(
            client.evaluate_manifest_json(&insecure_json, UpdateChannel::Beta),
            Err(UpdaterError::VerificationFailed)
        ));
    }

    #[test]
    fn extracts_release_tag_from_redirect_url() {
        assert_eq!(
            extract_release_tag_from_url(
                "https://github.com/GXSZone/ClipboardX/releases/tag/v0.2.0"
            ),
            Some("v0.2.0".to_owned())
        );
        assert_eq!(
            extract_release_tag_from_url(
                "https://github.com/GXSZone/ClipboardX/releases/tag/v0.2.0/?foo=1"
            ),
            Some("v0.2.0".to_owned())
        );
        assert_eq!(
            extract_release_tag_from_url("https://github.com/GXSZone/ClipboardX/releases"),
            None
        );
    }

    #[test]
    fn counterexample_signed_placeholder_notes_are_preserved_without_unsigned_override() {
        let signing_key = SigningKey::from_bytes(&[19u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let sha = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let sig_hex = hex::encode(
            signing_key
                .sign(&canonical_asset_signing_bytes(
                    "0.8.18",
                    "windows-x86_64",
                    sha,
                ))
                .to_bytes(),
        );

        let mut assets = BTreeMap::new();
        assets.insert(
            "windows-x86_64".to_owned(),
            ManifestAsset {
                url: "https://github.com/GXSZone/ClipboardX/releases/download/v0.8.18/clipboardx-windows-x86_64.zip".to_owned(),
                sha256_hex: sha.to_owned(),
                signature_hex: sig_hex,
                size_bytes: 2048,
            },
        );

        // Even when signed notes are terse or look like a generic placeholder, the client must
        // strictly return the Ed25519-authenticated notes and never pull unsigned release body text.
        for signed_notes in [
            "",
            "ClipboardX v0.8.18 release",
            "ClipboardX 0.8.18 release",
            "### Signed highlights\n- Verified fix",
        ] {
            let mut manifest = SignedUpdateManifest {
                schema_version: 2,
                version: "0.8.18".to_owned(),
                channel: UpdateChannel::Stable,
                published_at: "2026-12-18T00:00:00Z".to_owned(),
                notes: signed_notes.to_owned(),
                assets: assets.clone(),
                manifest_signature_hex: None,
            };
            let manifest_msg = crate::manifest::canonical_manifest_signing_bytes(&manifest);
            manifest.manifest_signature_hex =
                Some(hex::encode(signing_key.sign(&manifest_msg).to_bytes()));
            let json = serde_json::to_string(&manifest).unwrap_or_default();

            let client = GitHubUpdateClient::new("0.8.17")
                .with_platform_key("windows-x86_64")
                .with_public_key_hex(&pub_hex);
            let evaluated = client
                .evaluate_manifest_json(&json, UpdateChannel::Stable)
                .ok()
                .flatten();
            assert_eq!(
                evaluated.as_ref().map(|r| r.notes.as_str()),
                Some(signed_notes)
            );
        }

        // Release DTO deserialization deliberately ignores unsigned `body` payloads.
        let dto: Result<GitHubReleaseDto, _> = serde_json::from_str(
            r#"{
                "tag_name": "v0.8.18",
                "draft": false,
                "prerelease": false,
                "html_url": "https://github.com/GXSZone/ClipboardX/releases/tag/v0.8.18",
                "body": "UNTRUSTED PHISHING BODY",
                "assets": []
            }"#,
        );
        assert!(dto.is_ok());
    }
}
