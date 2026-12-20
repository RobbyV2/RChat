//! A P2P profile picture: its files, each a P2P file named by its hash with its size in bytes.
//! `s` and `l` are the 128 and 512 pixel stills, `a` the animation when there is one. An identity
//! profile and a room profile carry it as `pic`; a room's own picture sits in its config.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::bytes::bytes_of;
use crate::canonical::int_of;

/// The most bytes a still file takes (`assets/avatar_images.json`).
pub const STILL_MAX: i64 = 262_144;
/// The most bytes an animation takes.
pub const ANIMATED_MAX: i64 = 1_048_576;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct File {
    pub h: String,
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Pic {
    pub s: File,
    pub l: File,
    pub a: Option<File>,
}

/// A file of at most `max` bytes, as its `[hash, size]` pair.
fn file_of(x: Option<&Value>, max: i64) -> Option<File> {
    let [h, size] = x?.as_array()?.as_slice() else {
        return None;
    };
    let h = h.as_str().filter(|h| bytes_of::<32>(h).is_some())?;
    let size = int_of(size).filter(|n| (1..=max).contains(n))?;
    Some(File {
        h: h.to_string(),
        size,
    })
}

/// The picture a profile names. Anything malformed reads as no picture, and an animation that is
/// malformed or past its cap is left out while the stills count. Fields this version does not
/// know are not read.
pub fn parse_pic(x: &Value) -> Option<Pic> {
    let x = x.as_object()?;
    let field = |k: &str| x.get(k).filter(|v| !v.is_null());
    Some(Pic {
        s: file_of(field("s"), STILL_MAX)?,
        l: file_of(field("l"), STILL_MAX)?,
        a: file_of(field("a"), ANIMATED_MAX),
    })
}

impl Pic {
    /// The picture as a profile carries it and as a device keeps it.
    pub fn wire(&self) -> Value {
        let pair = |f: &File| json!([f.h, f.size]);
        let mut out = json!({ "s": pair(&self.s), "l": pair(&self.l) });
        if let Some(a) = &self.a {
            out["a"] = pair(a);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "JIWYWrg2GHFUC4uIw8s10CCw-4Je33bXK9jAHeuhmK4";

    #[test]
    fn a_picture_needs_both_stills_and_keeps_a_good_animation() {
        let good = json!({ "s": [H, 10], "l": [H, 20], "a": [H, 1_048_576], "x": 1 });
        let pic = parse_pic(&good).unwrap();
        assert_eq!(
            pic.wire(),
            json!({ "s": [H, 10], "l": [H, 20], "a": [H, 1_048_576] })
        );
        let big = json!({ "s": [H, 10], "l": [H, 20], "a": [H, 1_048_577] });
        assert_eq!(parse_pic(&big).unwrap().a, None);
        assert_eq!(parse_pic(&json!({ "s": [H, 10] })), None);
        assert_eq!(parse_pic(&json!({ "s": [H, 0], "l": [H, 1] })), None);
        assert_eq!(parse_pic(&json!({ "s": [H, 1], "l": ["x", 1] })), None);
        assert_eq!(parse_pic(&json!({ "s": [H, 1], "l": [H, 1, 2] })), None);
        assert_eq!(parse_pic(&json!([1])), None);
        assert_eq!(
            parse_pic(&json!({ "s": [H, 1.0], "l": [H, 262_144] }))
                .unwrap()
                .s
                .size,
            1
        );
    }
}
