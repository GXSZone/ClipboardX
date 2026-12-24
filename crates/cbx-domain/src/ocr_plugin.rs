//! Installed OCR plugin descriptors shared by the OCR scheduler, the host and the settings UI.
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Wire protocol used to communicate with an external OCR child process over stdio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OcrPluginProtocol {
    #[default]
    JsonRpc,
    RapidOcrJson,
}
/// Metadata descriptor (`plugin.json`) placed at the root of each installed OCR plugin folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OcrPluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    pub executable: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub languages: Vec<String>,
    #[serde(default)]
    pub protocol: OcrPluginProtocol,
}
/// Locally installed OCR plugin metadata resolved from `<plugins_dir>/<id>/plugin.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledOcrPlugin {
    pub manifest: OcrPluginManifest,
    pub install_dir: PathBuf,
}
