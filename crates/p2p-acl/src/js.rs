//! What every replica must agree on when it orders or names things: strings ordered by UTF-16
//! code unit, numbers written as JavaScript writes them, and reads of the JSON fields of event
//! content.

use std::cmp::Ordering;
use std::rc::Rc;

use rchat_p2p_proto::canonical::int_of;
use serde_json::{Map, Value};

/// An identity, device, event, role or channel id.
pub type Id = Rc<str>;
/// The content of an event as signed: a JSON object.
pub type Content = Map<String, Value>;
/// Content shared between the events, facts and views that hold it.
pub type C = Rc<Content>;

pub fn id(s: &str) -> Id {
    Rc::from(s)
}

thread_local! {
    static BLANK: Id = Rc::from("");
}

/// The empty id.
pub fn blank() -> Id {
    BLANK.with(Rc::clone)
}

/// Strings in the order of JavaScript's `<`: by UTF-16 code unit.
pub fn cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        a.cmp(b)
    } else {
        a.encode_utf16().cmp(b.encode_utf16())
    }
}

pub fn lt(a: &str, b: &str) -> bool {
    cmp(a, b) == Ordering::Less
}

/// A number as JavaScript's `String(n)` writes the ones ranks hold: whole numbers, infinities and
/// `Number.MAX_VALUE`.
pub fn num(n: f64) -> String {
    if n == f64::INFINITY {
        "Infinity".to_string()
    } else if n == f64::NEG_INFINITY {
        "-Infinity".to_string()
    } else if n.is_nan() {
        "NaN".to_string()
    } else if n == 0.0 {
        "0".to_string()
    } else if n.fract() == 0.0 && n.abs() < 1e21 {
        format!("{n:.0}")
    } else {
        let e = format!("{n:e}");
        match e.split_once('e') {
            Some((m, x)) if n.abs() >= 1e21 => match x.starts_with('-') {
                true => format!("{m}e{x}"),
                false => format!("{m}e+{x}"),
            },
            _ => format!("{n}"),
        }
    }
}

/// Typed reads of content fields, as the client reads them: a field of another type reads as
/// absent.
pub trait Fields {
    fn field(&self, k: &str) -> Option<&Value>;
    fn s(&self, k: &str) -> Option<&str> {
        self.field(k).and_then(Value::as_str)
    }
    /// Any JSON number.
    fn n(&self, k: &str) -> Option<f64> {
        self.field(k).and_then(Value::as_f64)
    }
    /// A whole number every client holds exactly.
    fn i(&self, k: &str) -> Option<i64> {
        self.field(k).and_then(int_of)
    }
    fn b(&self, k: &str) -> Option<bool> {
        self.field(k).and_then(Value::as_bool)
    }
    /// The field is `true`.
    fn yes(&self, k: &str) -> bool {
        self.b(k) == Some(true)
    }
    fn has(&self, k: &str) -> bool {
        self.field(k).is_some()
    }
}

impl Fields for Content {
    fn field(&self, k: &str) -> Option<&Value> {
        self.get(k)
    }
}

/// Wire permission bits from a JSON number, as `x >>> 0` reads it; absent or not a number reads
/// as 0.
/// `Number.isSafeInteger`: a whole number within ±(2^53 - 1).
pub fn safe_int(v: &Value) -> Option<i64> {
    let n = v.as_f64()?;
    (n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0).then_some(n as i64)
}

pub fn wire(v: Option<&Value>) -> u32 {
    v.and_then(Value::as_f64).map_or(0, uint32)
}

/// JavaScript's ToUint32.
pub fn uint32(n: f64) -> u32 {
    if !n.is_finite() {
        return 0;
    }
    n.trunc().rem_euclid(4_294_967_296.0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_javascript_writes_them() {
        assert_eq!(num(f64::INFINITY), "Infinity");
        assert_eq!(num(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(num(-1.0), "-1");
        assert_eq!(num(-0.0), "0");
        assert_eq!(num(42.0), "42");
        assert_eq!(num(f64::MAX), "1.7976931348623157e+308");
        assert_eq!(num(0.5), "0.5");
    }

    #[test]
    fn strings_order_by_utf16_code_unit() {
        assert!(lt("a", "b"));
        assert!(lt("\u{10000}", "\u{e000}"));
        assert!(!lt("\u{e000}", "\u{10000}"));
        assert_eq!(cmp("x", "x"), Ordering::Equal);
    }

    #[test]
    fn uint32_wraps_as_javascript_does() {
        assert_eq!(uint32(-1.0), u32::MAX);
        assert_eq!(uint32(4_294_967_296.0 + 5.0), 5);
        assert_eq!(uint32(f64::NAN), 0);
    }
}
