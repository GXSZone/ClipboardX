//! Regression coverage for signed-manifest OCR plugin id binding during ZIP extraction.

use super::*;

#[test]
fn counterexample_signed_manifest_plugin_id_mismatch_is_rejected_before_overwriting_other_plugin() {
    let dir = make_test_dir("cbx_signed_id_binding");
    let mgr = OcrPluginManager::new(dir.join("plugins"));

    // Pre-install a legitimate plugin "legit.ocr" with a known payload.
    let legit_zip = dir.join("legit.zip");
    assert!(
        build_custom_plugin_zip(
            &legit_zip,
            "legit.ocr",
            "runner.bin",
            false,
            0,
            b"legit-payload"
        )
        .is_ok()
    );
    let legit = mgr.install_from_local_zip(&legit_zip, None);
    assert!(legit.is_ok(), "legitimate plugin must install");
    let legit_exe = dir.join("plugins").join("legit.ocr").join("runner.bin");
    assert_eq!(
        fs::read(&legit_exe).ok().as_deref(),
        Some(&b"legit-payload"[..])
    );

    // A package whose embedded plugin.json.id is "legit.ocr" but which is claimed by a manifest
    // signed for a different plugin id must be rejected and must not touch legit.ocr.
    let attacker_zip = dir.join("attacker.zip");
    assert!(
        build_custom_plugin_zip(
            &attacker_zip,
            "legit.ocr",
            "runner.bin",
            false,
            0,
            b"evil-payload"
        )
        .is_ok()
    );
    let err = mgr.extract_verified_zip_with_limits(
        &attacker_zip,
        Some("signed.ocr"),
        1024 * 1024,
        16,
        1024 * 1024,
    );
    assert!(
        err.is_err(),
        "archive id mismatching the signed manifest plugin id must fail closed"
    );
    assert_eq!(
        fs::read(&legit_exe).ok().as_deref(),
        Some(&b"legit-payload"[..]),
        "mismatched signed package must not overwrite another installed plugin"
    );

    // Control: matching expected id installs normally.
    let good_zip = dir.join("good.zip");
    assert!(
        build_custom_plugin_zip(
            &good_zip,
            "signed.ocr",
            "runner.bin",
            false,
            0,
            b"signed-payload"
        )
        .is_ok()
    );
    let installed = mgr.extract_verified_zip_with_limits(
        &good_zip,
        Some("signed.ocr"),
        1024 * 1024,
        16,
        1024 * 1024,
    );
    assert!(installed.is_ok(), "matching id must install");

    let _ = fs::remove_dir_all(&dir);
}
