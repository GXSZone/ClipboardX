#![forbid(unsafe_code)]

//! pure-safe CAS encrypted blob store:
//! - 100% backward-compatible with v0.x `CXB1`/`CXB2` XChaCha20-Poly1305 blobs & HKDF subkeys.
//! - Deduplicates by SHA-256 *before* attempting compression or AEAD encryption.
//! - Single-decode image ingestion producing both normalized main image and 320px thumbnail.

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cbx_model::StorageError;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::Rng;
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const BLOB_MAGIC_V1: &[u8; 4] = b"CXB1";
const BLOB_MAGIC_V2_COMPRESSED: &[u8; 4] = b"CXB2";
const NONCE_LEN: usize = 24;
const THUMB_MAX_EDGE: u32 = 320;
const COMPRESS_MIN_BYTES: usize = 512;

static BLOB_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Derived subkeys expanded from the 32-byte master key via HKDF-SHA256 (v0.x compatible).
pub struct CryptoKeys {
    pub db_key_hex: Zeroizing<String>,
    pub blob_key: Zeroizing<[u8; 32]>,
}

impl CryptoKeys {
    pub fn derive_from_master(master_key: &[u8]) -> Result<Self, StorageError> {
        let hk = Hkdf::<Sha256>::new(Some(b"clipboardx.hkdf.salt.v1"), master_key);

        let mut db_raw = Zeroizing::new([0u8; 32]);
        hk.expand(b"clipboardx.db.key.v1", db_raw.as_mut())
            .map_err(|e| StorageError::Crypto(format!("HKDF db key expand failed: {e}")))?;

        let mut blob_key = Zeroizing::new([0u8; 32]);
        hk.expand(b"clipboardx.blob.key.v1", blob_key.as_mut())
            .map_err(|e| StorageError::Crypto(format!("HKDF blob key expand failed: {e}")))?;

        Ok(Self {
            db_key_hex: Zeroizing::new(hex::encode(*db_raw)),
            blob_key,
        })
    }
}

/// Computes lowercase hex SHA-256 digest of arbitrary bytes.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Result of single-decode image ingestion (`main_hash`, `thumb_hash`, `width`, `height`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredImageRefs {
    pub blob_ref: String,
    pub thumb_ref: Option<String>,
    pub width: u32,
    pub height: u32,
    pub stored_bytes: u64,
}

/// Content-addressed XChaCha20-Poly1305 encrypted blob store (`blobs/<2-hex>/<sha256>.enc`).
#[derive(Clone)]
pub struct CasBlobStore {
    root_dir: PathBuf,
    key: Zeroizing<[u8; 32]>,
}

impl CasBlobStore {
    pub fn new(root_dir: PathBuf, blob_key: Zeroizing<[u8; 32]>) -> Result<Self, StorageError> {
        fs::create_dir_all(&root_dir)
            .map_err(|e| StorageError::BlobIo(format!("create blob root failed: {e}")))?;
        Ok(Self {
            root_dir,
            key: blob_key,
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Checks whether a content-addressed blob already exists on disk without reading it.
    pub fn exists(&self, hash: &str) -> bool {
        self.blob_path(hash).is_ok_and(|p| p.exists())
    }

    /// Encrypts and writes content by SHA-256 hash; short-circuits immediately if already stored.
    pub fn put_bytes(&self, plaintext: &[u8]) -> Result<String, StorageError> {
        let hash = sha256_hex(plaintext);
        let path = self.blob_path(&hash)?;
        // Deduplicate BEFORE compression or AEAD encryption.
        if path.exists() {
            return Ok(hash);
        }
        self.write_encrypted_atomic(&hash, &path, plaintext, BLOB_MAGIC_V1)
    }

    /// Decodes an image **at most once** to store both the primary image blob and its `<= 320px`
    /// thumbnail blob, short-circuiting with zero pixel decoding when a small PNG is already stored.
    pub fn put_image_single_decode(
        &self,
        raw_image_bytes: &[u8],
    ) -> Result<StoredImageRefs, StorageError> {
        let primary_hash = sha256_hex(raw_image_bytes);
        let primary_path = self.blob_path(&primary_hash)?;

        // Fast zero-decode path for small PNGs (`<= 320px` on both edges): reads 24-byte IHDR.
        if let Some((width, height)) = read_png_ihdr_dimensions(raw_image_bytes)
            && width <= THUMB_MAX_EDGE
            && height <= THUMB_MAX_EDGE
        {
            if !primary_path.exists() {
                self.write_encrypted_atomic(
                    &primary_hash,
                    &primary_path,
                    raw_image_bytes,
                    BLOB_MAGIC_V1,
                )?;
            }
            return Ok(StoredImageRefs {
                blob_ref: primary_hash.clone(),
                thumb_ref: Some(primary_hash),
                width,
                height,
                stored_bytes: raw_image_bytes.len() as u64,
            });
        }

        let decoded = image::load_from_memory(raw_image_bytes)
            .map_err(|e| StorageError::BlobIo(format!("decode image failed: {e}")))?;
        let width = decoded.width();
        let height = decoded.height();

        if !primary_path.exists() {
            self.write_encrypted_atomic(
                &primary_hash,
                &primary_path,
                raw_image_bytes,
                BLOB_MAGIC_V1,
            )?;
        }

        let thumb_ref = if width > THUMB_MAX_EDGE || height > THUMB_MAX_EDGE {
            let thumb = decoded.thumbnail(THUMB_MAX_EDGE, THUMB_MAX_EDGE);
            let mut png_buf = Vec::with_capacity(16 * 1024);
            let encoder = image::codecs::png::PngEncoder::new_with_quality(
                &mut png_buf,
                image::codecs::png::CompressionType::Fast,
                image::codecs::png::FilterType::NoFilter,
            );
            thumb
                .write_with_encoder(encoder)
                .map_err(|e| StorageError::BlobIo(format!("encode thumbnail failed: {e}")))?;
            Some(self.put_bytes(&png_buf)?)
        } else {
            Some(primary_hash.clone())
        };

        Ok(StoredImageRefs {
            blob_ref: primary_hash,
            thumb_ref,
            width,
            height,
            stored_bytes: raw_image_bytes.len() as u64,
        })
    }

    /// Reads, authenticates, and decrypts a blob (`CXB1` raw or legacy `CXB2` compressed).
    pub fn get_bytes(&self, hash: &str) -> Result<Vec<u8>, StorageError> {
        let path = self.blob_path(hash)?;
        let raw = fs::read(&path)
            .map_err(|e| StorageError::BlobIo(format!("read blob {hash} failed: {e}")))?;
        let header_len = BLOB_MAGIC_V1.len() + NONCE_LEN;
        if raw.len() <= header_len {
            return Err(StorageError::Crypto("invalid blob header".to_owned()));
        }
        let magic = &raw[..BLOB_MAGIC_V1.len()];
        let is_compressed = if magic == BLOB_MAGIC_V1 {
            false
        } else if magic == BLOB_MAGIC_V2_COMPRESSED {
            true
        } else {
            return Err(StorageError::Crypto("unknown blob magic".to_owned()));
        };

        let nonce = XNonce::try_from(&raw[BLOB_MAGIC_V1.len()..header_len])
            .map_err(|_| StorageError::Crypto("invalid blob nonce length".to_owned()))?;
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let decrypted = cipher
            .decrypt(
                &nonce,
                Payload {
                    msg: &raw[header_len..],
                    aad: hash.as_bytes(),
                },
            )
            .map_err(|e| StorageError::Crypto(format!("blob decrypt failed: {e}")))?;

        if is_compressed {
            decompress_legacy_lz77(&decrypted)
        } else {
            Ok(decrypted)
        }
    }

    /// Deletes a blob file if present; returns `true` if a file was actually removed.
    pub fn remove_blob(&self, hash: &str) -> Result<bool, StorageError> {
        let path = self.blob_path(hash)?;
        if !path.exists() {
            return Ok(false);
        }
        fs::remove_file(&path)
            .map_err(|e| StorageError::BlobIo(format!("remove blob {hash} failed: {e}")))?;
        Ok(true)
    }

    /// Enumerates all stored blob SHA-256 hashes on disk (for SQLite indexed orphan GC).
    pub fn list_all_hashes(&self) -> Result<Vec<String>, StorageError> {
        let mut hashes = Vec::new();
        let Ok(shards) = fs::read_dir(&self.root_dir) else {
            return Ok(hashes);
        };
        for shard in shards.flatten() {
            if !shard.path().is_dir() {
                continue;
            }
            let Ok(files) = fs::read_dir(shard.path()) else {
                continue;
            };
            for file in files.flatten() {
                if let Some(name) = file.file_name().to_str()
                    && let Some(stem) = name.strip_suffix(".enc")
                    && is_valid_sha256_hex(stem)
                {
                    hashes.push(stem.to_owned());
                }
            }
        }
        Ok(hashes)
    }

    fn write_encrypted_atomic(
        &self,
        hash: &str,
        path: &Path,
        payload: &[u8],
        magic: &[u8; 4],
    ) -> Result<String, StorageError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| StorageError::BlobIo(format!("create shard dir failed: {e}")))?;
        }
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rand::rng().fill_bytes(&mut nonce_bytes);
        let cipher = XChaCha20Poly1305::new((&*self.key).into());
        let ciphertext = cipher
            .encrypt(
                &XNonce::from(nonce_bytes),
                Payload {
                    msg: payload,
                    aad: hash.as_bytes(),
                },
            )
            .map_err(|e| StorageError::Crypto(format!("blob encrypt failed: {e}")))?;

        let mut buf = Vec::with_capacity(magic.len() + NONCE_LEN + ciphertext.len());
        buf.extend_from_slice(magic);
        buf.extend_from_slice(&nonce_bytes);
        buf.extend_from_slice(&ciphertext);

        let seq = BLOB_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!("{hash}.{}.{seq}.tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = File::create(&tmp)?;
            f.write_all(&buf)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(StorageError::BlobIo(format!(
                "write temp blob failed: {err}"
            )));
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            if !path.exists() {
                return Err(StorageError::BlobIo(format!("rename blob failed: {err}")));
            }
        }
        Ok(hash.to_owned())
    }

    fn blob_path(&self, hash: &str) -> Result<PathBuf, StorageError> {
        if !is_valid_sha256_hex(hash) {
            return Err(StorageError::BlobIo(format!("invalid blob hash: {hash}")));
        }
        Ok(self.root_dir.join(&hash[..2]).join(format!("{hash}.enc")))
    }
}

fn is_valid_sha256_hex(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

fn read_png_ihdr_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 24 || bytes[..8] != PNG_SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w > 0 && h > 0).then_some((w, h))
}

/// Decodes legacy v0.x `CXB2` LZ77-compressed payloads (4-byte LE uncompressed length + token stream).
pub fn decompress_legacy_lz77(input: &[u8]) -> Result<Vec<u8>, StorageError> {
    if input.len() < 4 {
        return Err(StorageError::Crypto("truncated CXB2 payload".to_owned()));
    }
    let expected = u32::from_le_bytes([input[0], input[1], input[2], input[3]]) as usize;
    if expected > 64 * 1024 * 1024 {
        return Err(StorageError::Crypto(
            "CXB2 size exceeds 64 MiB limit".to_owned(),
        ));
    }
    let mut out = Vec::with_capacity(expected.min(COMPRESS_MIN_BYTES * 64));
    let mut i = 4usize;
    while i < input.len() {
        let tag = input[i];
        i += 1;
        if tag & 0x80 == 0 {
            let len = usize::from(tag) + 1;
            let end = i
                .checked_add(len)
                .ok_or_else(|| StorageError::Crypto("CXB2 literal length overflow".to_owned()))?;
            if end > input.len() {
                return Err(StorageError::Crypto("corrupt CXB2 literal run".to_owned()));
            }
            if out.len().saturating_add(len) > expected {
                return Err(StorageError::Crypto(
                    "CXB2 literal run exceeds declared length".to_owned(),
                ));
            }
            out.extend_from_slice(&input[i..end]);
            i = end;
        } else {
            let end = i
                .checked_add(2)
                .ok_or_else(|| StorageError::Crypto("CXB2 offset overflow".to_owned()))?;
            if end > input.len() {
                return Err(StorageError::Crypto(
                    "corrupt CXB2 backreference".to_owned(),
                ));
            }
            let len = usize::from(tag & 0x7F) + 3;
            let dist = usize::from(u16::from_le_bytes([input[i], input[i + 1]]));
            i = end;
            if dist == 0 || dist > out.len() {
                return Err(StorageError::Crypto("invalid CXB2 offset".to_owned()));
            }
            if out.len().saturating_add(len) > expected {
                return Err(StorageError::Crypto(
                    "CXB2 backreference exceeds declared length".to_owned(),
                ));
            }
            for _ in 0..len {
                let b = out[out.len() - dist];
                out.push(b);
            }
        }
    }
    if out.len() != expected {
        return Err(StorageError::Crypto(
            "CXB2 decompressed length mismatch".to_owned(),
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_store_roundtrip_dedup_and_single_decode_image() {
        use image::ImageFormat;
        use std::io::Cursor;
        let root = std::env::temp_dir().join(format!("cbx-blob-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let keys = CryptoKeys::derive_from_master(&[0x42u8; 32]).ok();
        assert!(keys.is_some());
        let Some(keys) = keys else {
            return;
        };
        let store = CasBlobStore::new(root.clone(), keys.blob_key).ok();
        assert!(store.is_some());
        let Some(store) = store else {
            return;
        };

        let h1 = store.put_bytes(b"hello encrypted cas").ok();
        let h2 = store.put_bytes(b"hello encrypted cas").ok();
        assert_eq!(h1, h2);
        if let Some(h) = h1 {
            assert_eq!(
                store.get_bytes(&h).ok(),
                Some(b"hello encrypted cas".to_vec())
            );
        }

        // Synthesize a 400x200 PNG to verify single-decode produces both main + <=320px thumb.
        let img = image::RgbaImage::from_pixel(400, 200, image::Rgba([0, 122, 255, 255]));
        let mut png = Cursor::new(Vec::new());
        assert!(
            image::DynamicImage::ImageRgba8(img)
                .write_to(&mut png, ImageFormat::Png)
                .is_ok()
        );
        let refs = store.put_image_single_decode(png.get_ref()).ok();
        assert!(refs.is_some());
        if let Some(r) = refs {
            assert_eq!((r.width, r.height), (400, 200));
            assert!(r.thumb_ref.is_some());
            assert_ne!(r.thumb_ref.as_deref(), Some(r.blob_ref.as_str()));
        }

        let _ = fs::remove_dir_all(&root);
    }
}
