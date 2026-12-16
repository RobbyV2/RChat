//! Canonical JSON, the RFC 8785 (JCS) subset every signed record is hashed and signed over: keys
//! sorted by UTF-16 code units, no whitespace, the string escaping of `JSON.stringify`, integers
//! only (within +-(2^53 - 1)). Fractions, -0, numbers out of range and strings that are not NFC
//! are refused, so two clients can never disagree about the bytes of a record.

use serde_json::{Number, Value};
use unicode_normalization::is_nfc;

/// The largest integer every client holds exactly.
pub const MAX_SAFE: i64 = 9_007_199_254_740_991;

/// The integer a JSON number is, when it is one every client holds exactly. A number written
/// with a fraction or an exponent counts by its value, as a client that reads numbers as
/// doubles sees it.
pub fn safe_int(n: &Number) -> Option<i64> {
    if let Some(i) = n.as_i64() {
        return (-MAX_SAFE..=MAX_SAFE).contains(&i).then_some(i);
    }
    if n.is_u64() {
        return None;
    }
    let f = n.as_f64()?;
    let whole = f.fract() == 0.0 && f.abs() <= MAX_SAFE as f64;
    let minus_zero = f == 0.0 && f.is_sign_negative();
    (whole && !minus_zero).then_some(f as i64)
}

fn write_text(s: &str, out: &mut String) -> Option<()> {
    if !is_nfc(s) {
        return None;
    }
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    Some(())
}

fn write(value: &Value, out: &mut String) -> Option<()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => out.push_str(&safe_int(n)?.to_string()),
        Value::String(s) => write_text(s, out)?,
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write(item, out)?;
            }
            out.push(']');
        }
        Value::Object(fields) => {
            let mut keys: Vec<&String> = fields.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_text(key, out)?;
                out.push(':');
                write(&fields[key], out)?;
            }
            out.push('}');
        }
    }
    Some(())
}

/// The canonical text of a value, or nothing when it has none.
pub fn canonical(value: &Value) -> Option<String> {
    let mut out = String::new();
    write(value, &mut out)?;
    Some(out)
}

pub fn canonical_bytes(value: &Value) -> Option<Vec<u8>> {
    canonical(value).map(String::into_bytes)
}

/// The value of text that is already canonical: whitespace, unsorted or duplicate keys,
/// fractions and strings that are not NFC all fail, because writing the value again would not
/// give the same text back.
pub fn parse_canonical(text: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(text).ok()?;
    (canonical(&value)? == text).then_some(value)
}

pub fn parse_canonical_bytes(bytes: &[u8]) -> Option<Value> {
    parse_canonical(std::str::from_utf8(bytes).ok()?)
}

/// The canonical size of a value in bytes, or nothing when it has no canonical form.
pub fn size_of(value: &Value) -> Option<usize> {
    canonical(value).map(|text| text.len())
}

/// The whole number a JSON value is, as a client that reads numbers as doubles sees it: `1.0`
/// and `1e0` are 1.
pub fn int_of(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => safe_int(n),
        _ => None,
    }
}

/// Whether a JSON value is the whole number `n`.
pub fn is_int(value: &Value, n: i64) -> bool {
    int_of(value) == Some(n)
}

/// A whole number of at least `min` that every client holds exactly.
pub fn int_at_least(value: &Value, min: i64) -> Option<i64> {
    match value {
        Value::Number(n) => safe_int(n).filter(|i| *i >= min),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VECTORS: &str = include_str!("../../../assets/p2p/canonical.json");

    #[test]
    fn every_text_has_the_canonical_form_the_vectors_say() {
        let v: Value = serde_json::from_str(VECTORS).unwrap();
        let texts = v["texts"].as_array().unwrap();
        assert!(texts.len() >= 45);
        for case in texts {
            let name = case["name"].as_str().unwrap();
            let json = case["json"].as_str().unwrap();
            let got = serde_json::from_str::<Value>(json)
                .ok()
                .and_then(|value| canonical(&value));
            assert_eq!(got.as_deref(), case["canonical"].as_str(), "{name}");
            if let Some(text) = &got {
                let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
                assert_eq!(hex, case["utf8"].as_str().unwrap(), "{name}");
            }
            assert_eq!(
                parse_canonical(json).is_some(),
                case["is"].as_bool().unwrap(),
                "{name}"
            );
        }
    }

    #[test]
    fn whole_numbers_are_told_from_the_rest() {
        let v: Value = serde_json::from_str(VECTORS).unwrap();
        for case in v["ints"].as_array().unwrap() {
            let n: Value = serde_json::from_str(case["json"].as_str().unwrap()).unwrap();
            assert_eq!(
                int_at_least(&n, 0).is_some(),
                case["min0"].as_bool().unwrap(),
                "{case}"
            );
            assert_eq!(
                int_at_least(&n, 1).is_some(),
                case["min1"].as_bool().unwrap(),
                "{case}"
            );
        }
        assert_eq!(int_at_least(&Value::String("1".into()), 0), None);
    }

    #[test]
    fn not_utf8_is_not_canonical() {
        assert_eq!(parse_canonical_bytes(&[0xff, b'1']), None);
        assert_eq!(
            parse_canonical_bytes(b"[1,2]"),
            Some(serde_json::json!([1, 2]))
        );
        assert_eq!(
            size_of(&serde_json::json!({"b": 1, "a": "\u{e9}"})),
            Some(16)
        );
    }
}
