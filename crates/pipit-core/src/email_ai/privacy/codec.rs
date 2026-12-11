use super::PrivacyCategory;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::{ops::Range, sync::LazyLock};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"⟦([A-Z]+(?:_[A-Z]+)*)_([0-9A-HJKMNP-TV-Z]{10,52})⟧")
        .expect("privacy placeholder regex")
});

pub(in crate::email_ai) fn placeholders(text: &str) -> Vec<(Range<usize>, PrivacyCategory)> {
    PLACEHOLDER
        .captures_iter(text)
        .filter_map(|capture| {
            Some((
                capture.get(0)?.range(),
                PrivacyCategory::parse(&capture[1])?,
            ))
        })
        .collect()
}

pub(in crate::email_ai) fn snap_boundary(text: &str, mut index: usize, forward: bool) -> usize {
    index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    for (range, _) in placeholders(text) {
        if range.start < index && index < range.end {
            return if forward { range.end } else { range.start };
        }
    }
    index
}

pub(in crate::email_ai) fn normalize(category: PrivacyCategory, value: &str) -> String {
    match category {
        PrivacyCategory::Phone | PrivacyCategory::BankCard => {
            let mut digits: String = value.chars().filter(char::is_ascii_digit).collect();
            if category == PrivacyCategory::Phone {
                if digits.starts_with("86") {
                    digits.drain(..2);
                }
                if digits.starts_with('0') {
                    digits.remove(0);
                }
            }
            digits
        }
        PrivacyCategory::Email => value.trim().to_ascii_lowercase(),
        PrivacyCategory::IdCard | PrivacyCategory::Passport => value.trim().to_ascii_uppercase(),
        PrivacyCategory::Ip => value
            .trim()
            .parse::<std::net::IpAddr>()
            .map_or_else(|_| value.trim().to_owned(), |ip| ip.to_string()),
        _ => value.trim().to_owned(),
    }
}

pub(in crate::email_ai) fn id(
    secret: &[u8; 32],
    category: PrivacyCategory,
    value: &str,
    random: bool,
) -> String {
    let bytes: [u8; 32] = if random {
        rand::random()
    } else {
        // HMAC-SHA256, RFC 2104. The local key is exactly 32 bytes (one SHA-256 block is 64).
        let mut inner_pad = [0x36; 64];
        let mut outer_pad = [0x5c; 64];
        for (index, byte) in secret.iter().enumerate() {
            inner_pad[index] ^= byte;
            outer_pad[index] ^= byte;
        }
        let mut inner = Sha256::new();
        inner.update(inner_pad);
        inner.update(category.as_str().as_bytes());
        inner.update([0]);
        inner.update(normalize(category, value).as_bytes());
        let mut outer = Sha256::new();
        outer.update(outer_pad);
        outer.update(inner.finalize());
        outer.finalize().into()
    };
    let mut output = String::with_capacity(52);
    let mut buffer = 0u16;
    let mut bits = 0;
    for byte in bytes {
        buffer = (buffer << 8) | u16::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            output.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        output.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    output
}
