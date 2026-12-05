use std::fs;
use std::sync::atomic::{AtomicU64, Ordering};

use cbx_storage_blob::{CasBlobStore, decompress_legacy_lz77};
use proptest::prelude::*;
use zeroize::Zeroizing;

static TEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn temp_blob_dir(tag: &str) -> std::path::PathBuf {
    let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("cbx-prop-blob-{tag}-{}-{seq}", std::process::id()))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// AEAD roundtrip + bit-flip tamper rejection across arbitrary payloads.
    #[test]
    fn cas_blob_roundtrips_and_rejects_any_bit_flip(
        payload in prop::collection::vec(any::<u8>(), 0..2048),
        flip_idx in any::<usize>(),
    ) {
        let dir = temp_blob_dir("aead");
        let store = CasBlobStore::new(dir.clone(), Zeroizing::new([0x5Au8; 32]))
            .map_err(|e| TestCaseError::fail(e.to_string()))?;

        let hash = store
            .put_bytes(&payload)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        let restored = store
            .get_bytes(&hash)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert_eq!(restored, payload);

        // Flip any byte in the on-disk `.enc` file and verify AEAD authentication rejects it.
        let blob_file = dir.join(&hash[..2]).join(format!("{hash}.enc"));
        let mut disk = fs::read(&blob_file).map_err(|e| TestCaseError::fail(e.to_string()))?;
        if !disk.is_empty() {
            let pos = flip_idx % disk.len();
            disk[pos] ^= 0x01;
            fs::write(&blob_file, &disk).map_err(|e| TestCaseError::fail(e.to_string()))?;
            prop_assert!(store.get_bytes(&hash).is_err());
        }

        let _ = fs::remove_dir_all(&dir);
    }

    /// Arbitrary invalid hashes (traversal, wrong length, non-hex) are strictly rejected.
    #[test]
    fn cas_blob_rejects_invalid_and_traversal_hashes(
        bad_hash in prop_oneof![
            "\\.\\./[a-z0-9/]{1,64}",
            "[a-f0-9]{0,63}",
            "[a-f0-9]{65,96}",
            "[g-zG-Z!/\\\\]{64}",
        ]
    ) {
        let dir = temp_blob_dir("badhash");
        let store = CasBlobStore::new(dir.clone(), Zeroizing::new([0x11u8; 32]))
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        prop_assert!(store.get_bytes(&bad_hash).is_err());
        prop_assert!(store.remove_blob(&bad_hash).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// INV-07: Arbitrary fuzz bytes never panic or OOM `decompress_legacy_lz77`.
    #[test]
    fn legacy_lz77_decompressor_is_fuzz_safe(raw in prop::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(out) = decompress_legacy_lz77(&raw) {
            prop_assert!(out.len() <= 64 * 1024 * 1024);
        }
    }
}

/// INV-07 regression counterexample: declared length `4` with repeated backreferences must fail
/// immediately without allocating beyond `expected`.
#[test]
fn legacy_lz77_rejects_expansion_bomb_exceeding_declared_length() {
    let mut bomb = Vec::with_capacity(4 + 2 + 300);
    bomb.extend_from_slice(&4u32.to_le_bytes());
    bomb.extend_from_slice(&[0x00, b'A']); // 1-byte literal 'A'
    for _ in 0..100 {
        bomb.extend_from_slice(&[0xFF, 0x01, 0x00]); // backreference expanding 130 bytes each
    }
    assert!(decompress_legacy_lz77(&bomb).is_err());
}
