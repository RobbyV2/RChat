//! Bytes as text: base64url without padding, in its one encoding; and text as a client trims it.

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64url without padding.
pub fn b64u(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..=chunk.len() {
            out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
        }
    }
    out
}

fn value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

/// The bytes of base64url text. Strict: only the URL alphabet, no padding, and the text must be
/// the one encoding of its bytes (no stray bits in the last character).
pub fn from_b64u(text: &str) -> Option<Vec<u8>> {
    let text = text.as_bytes();
    if text.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3 + 2);
    for chunk in text.chunks(4) {
        let mut n = 0u32;
        for (i, c) in chunk.iter().enumerate() {
            n |= value(*c)? << (18 - 6 * i);
        }
        let bytes = chunk.len() - 1;
        if n & ((1 << (24 - 8 * bytes)) - 1) != 0 {
            return None;
        }
        out.extend((0..bytes).map(|i| (n >> (16 - 8 * i)) as u8));
    }
    Some(out)
}

/// Base64url text of exactly `N` bytes.
pub fn bytes_of<const N: usize>(text: &str) -> Option<[u8; N]> {
    from_b64u(text)?.try_into().ok()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// What `String.prototype.trim` takes off both ends.
fn space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// Text without what `String.prototype.trim` takes off both ends.
pub fn trim(text: &str) -> &str {
    text.trim_matches(space)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../assets/p2p/canonical.json");

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn text_reads_as_the_vectors_say() {
        let v: Value = serde_json::from_str(VECTORS).unwrap();
        for case in v["b64u"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let want = case["bytes"].as_str().map(unhex);
            assert_eq!(from_b64u(text), want, "{text:?}");
            assert_eq!(
                bytes_of::<32>(text).is_some(),
                case["is32"].as_bool().unwrap(),
                "{text:?}"
            );
        }
    }

    #[test]
    fn bytes_write_as_the_vectors_say() {
        let v: Value = serde_json::from_str(VECTORS).unwrap();
        for case in v["encode"].as_array().unwrap() {
            let bytes = unhex(case["bytes"].as_str().unwrap());
            let text = case["text"].as_str().unwrap();
            assert_eq!(b64u(&bytes), text);
            assert_eq!(from_b64u(text), Some(bytes.clone()));
            assert_eq!(hex(&bytes), case["bytes"].as_str().unwrap());
        }
    }
}
