//! Streaming file SHA-256 used for plugin integrity checks matches the RFC 6234 test vectors.
use cbx_ocr::compute_file_sha256_hex;

#[test]
fn file_sha256_matches_rfc6234_test_vectors() {
    let dir = std::env::temp_dir().join(format!("cbx_ocr_sha256_vec_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    let vectors: &[(&str, &[u8], &str)] = &[
        (
            "empty.bin",
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "abc.bin",
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            "multi.bin",
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
        ),
    ];
    for (name, bytes, expected) in vectors {
        let p = dir.join(name);
        assert!(std::fs::write(&p, bytes).is_ok());
        assert_eq!(compute_file_sha256_hex(&p).ok().as_deref(), Some(*expected));
    }
    let _ = std::fs::remove_dir_all(&dir);
}
