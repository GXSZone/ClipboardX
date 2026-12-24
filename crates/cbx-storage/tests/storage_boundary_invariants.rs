//! Storage image-decode bounds and vault mutation boundary regressions.

use std::fs;

use cbx_content::{decode_image_to_bgra_for_gpu, downscale_image_for_gpu_budget};
use cbx_domain::{StorageError, VaultEntryId};
use cbx_storage::VaultStore;
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};

#[test]
fn counterexample_image_decode_rejects_dimensions_above_limit() {
    let width = 20_000u32;
    let raw = vec![0u8; (width as usize) * 4];
    let mut png = Vec::new();
    let encoder = PngEncoder::new(&mut png);
    assert!(
        encoder
            .write_image(&raw, width, 1, ExtendedColorType::Rgba8)
            .is_ok()
    );
    assert!(decode_image_to_bgra_for_gpu(&png, 256).is_none());
    assert!(downscale_image_for_gpu_budget(&png, 256).is_none());
}

#[test]
fn counterexample_vault_mutations_report_not_found_for_missing_id() {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir =
        std::env::temp_dir().join(format!("cbx_storage_vault_{}_{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    assert!(fs::create_dir_all(&dir).is_ok());
    let store = VaultStore::new(dir.join("vault.db"));
    assert!(
        store
            .init_with_passphrase(b"StrongPass#2026!", None)
            .is_ok()
    );

    let missing = VaultEntryId(424_242);
    assert!(matches!(
        store.toggle_auto_submit(missing, 1_750_000_000_000),
        Err(StorageError::NotFound(_))
    ));
    assert!(matches!(
        store.delete_entry(missing),
        Err(StorageError::NotFound(_))
    ));
    let _ = fs::remove_dir_all(&dir);
}
