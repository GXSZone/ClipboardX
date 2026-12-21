//! OCR plugin path/identifier validation and archive extraction boundary regressions.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use cbx_ocr::OcrPluginManager;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn plugin_temp_dir(tag: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!(
        "cbx_ocr_plugin_{tag}_{}_{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    assert!(fs::create_dir_all(&dir).is_ok());
    dir
}

fn manifest_bytes(id: &str) -> Vec<u8> {
    serde_json::json!({
        "id": id,
        "name": "Test Plugin",
        "version": "1.0.0",
        "description": "test",
        "executable": "runner.bin",
        "args": [],
        "languages": ["en"]
    })
    .to_string()
    .into_bytes()
}

fn write_zip(path: &Path, entries: &[(&str, Vec<u8>)]) -> Result<(), String> {
    let file = File::create(path).map_err(|e| e.to_string())?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();
    for (name, bytes) in entries {
        zip.start_file(*name, opts).map_err(|e| e.to_string())?;
        zip.write_all(bytes).map_err(|e| e.to_string())?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
fn counterexample_uninstall_rejects_dotdot_without_touching_parent() {
    let root = plugin_temp_dir("uninstall");
    let plugins = root.join("plugins");
    assert!(fs::create_dir_all(&plugins).is_ok());
    assert!(fs::write(root.join("sentinel.txt"), b"keep").is_ok());

    let manager = OcrPluginManager::new(plugins);
    let result = manager.uninstall("..");
    assert!(result.is_err(), "uninstall(\"..\") must be rejected");
    assert!(
        root.join("sentinel.txt").exists(),
        "parent directory content must survive rejected uninstall"
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn counterexample_zip_rejects_trailing_space_dotdot_segment() {
    let dir = plugin_temp_dir("zip_trailing");
    let zip_path = dir.join("evil.zip");
    assert!(
        write_zip(
            &zip_path,
            &[
                ("plugin.json", manifest_bytes("evil.ocr")),
                ("runner.bin", b"binary".to_vec()),
                (".. \\escape.txt", b"bad".to_vec()),
            ]
        )
        .is_ok()
    );
    let plugins_dir = dir.join("plugins");
    let mgr = OcrPluginManager::new(plugins_dir.clone());
    let result = mgr.install_from_local_zip(&zip_path, None);
    let message = result.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(
        message.contains("forbidden archive path"),
        "zip entry '.. \\escape.txt' must be rejected by path validation, got: {message}"
    );
    assert!(!plugins_dir.join("escape.txt").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn counterexample_zip_rejects_duplicate_normalized_manifest_entry() {
    for duplicate_name in ["./plugin.json", "Plugin.json"] {
        let dir = plugin_temp_dir("zip_duplicate");
        let zip_path = dir.join("dup.zip");
        assert!(
            write_zip(
                &zip_path,
                &[
                    ("plugin.json", manifest_bytes("good.ocr")),
                    ("runner.bin", b"binary".to_vec()),
                    (duplicate_name, manifest_bytes("evil.ocr")),
                ]
            )
            .is_ok()
        );
        let mgr = OcrPluginManager::new(dir.join("plugins"));
        let result = mgr.install_from_local_zip(&zip_path, None);
        assert!(
            result.is_err(),
            "duplicate normalized entry {duplicate_name:?} must be rejected"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
