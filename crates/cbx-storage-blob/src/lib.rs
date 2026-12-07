#![forbid(unsafe_code)]

//! Content-addressed encrypted blob persistence, HKDF subkey derivation,
//! transparent LZ77 block compression, and lossless image optimization.

pub mod compress;
pub mod crypto;

pub use compress::{compress_lz77, decompress_lz77, is_likely_precompressed};
pub use crypto::{BlobStore, CryptoKeys, generate_strong_password, sha256_hex};
