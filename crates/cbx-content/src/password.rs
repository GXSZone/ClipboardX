//! Random strong password generation for new vault entries.
use rand::RngExt;

/// Generates a random password containing uppercase, lowercase, digit, and symbol characters.
pub fn generate_strong_password(length: usize) -> String {
    const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
    const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
    const DIGIT: &[u8] = b"23456789";
    const SYMBOL: &[u8] = b"!@#$%^&*-_+=?";
    const ALL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789!@#$%^&*-_+=?";

    let target_len = length.max(12);
    let mut rng = rand::rng();
    let mut chars = Vec::with_capacity(target_len);
    chars.push(UPPER[rng.random_range(0..UPPER.len())] as char);
    chars.push(LOWER[rng.random_range(0..LOWER.len())] as char);
    chars.push(DIGIT[rng.random_range(0..DIGIT.len())] as char);
    chars.push(SYMBOL[rng.random_range(0..SYMBOL.len())] as char);
    while chars.len() < target_len {
        chars.push(ALL[rng.random_range(0..ALL.len())] as char);
    }
    for i in (1..chars.len()).rev() {
        let j = rng.random_range(0..=i);
        chars.swap(i, j);
    }
    chars.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strong_password_has_requested_length_and_every_character_class() {
        for length in [12, 16, 40] {
            let pwd = generate_strong_password(length);
            assert_eq!(pwd.len(), length);
            assert!(pwd.chars().any(|c| c.is_ascii_uppercase()));
            assert!(pwd.chars().any(|c| c.is_ascii_lowercase()));
            assert!(pwd.chars().any(|c| c.is_ascii_digit()));
            assert!(pwd.chars().any(|c| !c.is_ascii_alphanumeric()));
        }
        assert_eq!(generate_strong_password(4).len(), 12);
    }
}
