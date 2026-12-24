//! Pure-safe, dependency-free RFC 4648 Base64 and Base64URL encoding and decoding utilities
//! shared across `cbx-engine`, `cbx-ocr`, and `cbx-sync`.

const STANDARD_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const fn decode_sextet(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

/// Encodes arbitrary bytes into padded standard RFC 4648 Base64 (`+`, `/`, `=`).
pub fn encode_base64_standard(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;

        out.push(STANDARD_ALPHABET[((triple >> 18) & 0x3F) as usize] as char);
        out.push(STANDARD_ALPHABET[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(STANDARD_ALPHABET[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(STANDARD_ALPHABET[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Decodes Base64 or Base64URL text (ignoring ASCII whitespace and optional `=` padding) into
/// raw bytes, returning `None` if any non-alphabet byte is encountered.
pub fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits: u8 = 0;

    for b in input.bytes() {
        if b == b'=' || b.is_ascii_whitespace() {
            continue;
        }
        let val = decode_sextet(b)?;
        acc = (acc << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            buf.push(((acc >> bits) & 0xFF) as u8);
        }
    }

    Some(buf)
}

/// Decodes a Base64 or Base64URL string into valid UTF-8 text.
pub fn decode_base64_utf8(input: &str) -> Option<String> {
    let bytes = decode_base64_bytes(input)?;
    String::from_utf8(bytes).ok()
}

/// Strictly decodes padded 4-character-aligned Base64/Base64URL payloads (ignoring ASCII
/// whitespace) as required for untrusted HTTP data-URI image uploads.
pub fn decode_base64_strict(input: &str) -> Option<Vec<u8>> {
    let filtered: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if filtered.is_empty() || !filtered.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((filtered.len() / 4) * 3);
    let (quads, _) = filtered.as_chunks::<4>();
    for &[c0, c1, c2, c3] in quads {
        let v0 = decode_sextet(c0)?;
        let v1 = decode_sextet(c1)?;
        out.push((v0 << 2) | (v1 >> 4));
        if c2 != b'=' {
            let v2 = decode_sextet(c2)?;
            out.push(((v1 & 0x0F) << 4) | (v2 >> 2));
            if c3 != b'=' {
                let v3 = decode_sextet(c3)?;
                out.push(((v2 & 0x03) << 6) | v3);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc4648_vectors_and_url_safe_variants_roundtrip() {
        assert_eq!(encode_base64_standard(b""), "");
        assert_eq!(encode_base64_standard(b"f"), "Zg==");
        assert_eq!(encode_base64_standard(b"fo"), "Zm8=");
        assert_eq!(encode_base64_standard(b"foo"), "Zm9v");
        assert_eq!(encode_base64_standard(b"user:pass123"), "dXNlcjpwYXNzMTIz");
        assert_eq!(
            decode_base64_utf8("SGVsbG8sIENsaXBib2FyZFgh\n"),
            Some("Hello, ClipboardX!".to_owned())
        );
        assert_eq!(decode_base64_bytes("_-_w"), Some(vec![0xFF, 0xEF, 0xF0]));
        assert_eq!(decode_base64_utf8("_-_w"), None);
        assert_eq!(decode_base64_bytes("abc$def"), None);
        assert_eq!(decode_base64_strict("Zm9v"), Some(b"foo".to_vec()));
        assert!(decode_base64_strict("").is_none());
        assert!(decode_base64_strict("abc").is_none());
    }

    #[test]
    fn property_standard_base64_roundtrips_all_lengths_0_to_257() {
        for len in 0..=257usize {
            let data: Vec<u8> = (0..len).map(|i| ((i * 37 + 13) & 0xFF) as u8).collect();
            let encoded = encode_base64_standard(&data);
            assert_eq!(decode_base64_bytes(&encoded), Some(data.clone()));
            if !data.is_empty() {
                assert_eq!(decode_base64_strict(&encoded), Some(data));
            }
        }
    }
}
