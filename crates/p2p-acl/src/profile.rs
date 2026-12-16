//! A member's room profile as the `profile` register holds it, and the `profile_reset` register
//! that clears parts of it: the parts a reset lists, the lock end it carries, and what a part of
//! a profile write is.

use rchat_p2p_proto::bytes::trim;
use rchat_p2p_proto::canonical::int_of;
use rchat_p2p_proto::pictures::{Pic, parse_pic};
use rchat_place::profile::{BIO_MAX, NAME_MAX, RESET_FIELDS, clean_multiline, is_color};
use serde_json::Value;

use crate::js::{Content, Fields};

/// What a P2P member wrote into the room for themselves, next to their global name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoomExtras {
    pub nick: Option<String>,
    pub bio: Option<String>,
    /// The avatar's kind, and its color.
    pub av: Option<(String, Option<String>)>,
    pub bn: Option<String>,
    /// Their picture in this room, as its P2P files.
    pub rpic: Option<Pic>,
}

fn color(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|t| is_color(t))
        .map(str::to_lowercase)
}

fn text(v: Option<&Value>, max: usize, clean: impl Fn(&str) -> String) -> Option<String> {
    let out = clean(v?.as_str()?);
    (!out.is_empty() && out.chars().count() <= max).then_some(out)
}

/// The extras of a room `profile` write. Each field stands alone: one that is missing, of another
/// type, too long or not a color is left out and the others still count.
pub fn room_extras(c: &Content) -> RoomExtras {
    let mut out = RoomExtras {
        nick: text(c.get("nick"), NAME_MAX, |t| trim(t).to_string()),
        bio: text(c.get("bio"), BIO_MAX, clean_multiline),
        ..RoomExtras::default()
    };
    if let Some(av) = c.get("av").and_then(Value::as_object) {
        let shade = color(av.get("bg"));
        match av.get("kind").and_then(Value::as_str) {
            Some(kind @ "identicon") => out.av = Some((kind.to_string(), shade)),
            Some(kind @ "color") if shade.is_some() => out.av = Some((kind.to_string(), shade)),
            _ => {}
        }
    }
    out.bn = color(c.get("bn"));
    out.rpic = c.get("rpic").and_then(parse_pic);
    out
}

fn pic_text(p: &Pic) -> String {
    format!(
        "{} {} {}",
        p.s.h,
        p.l.h,
        p.a.as_ref().map_or("", |a| a.h.as_str())
    )
}

/// The value of one part of room extras, as text to compare; none when it is not set. The avatar
/// is its kind and the picture.
pub fn part_of(e: &RoomExtras, f: &str) -> Option<String> {
    match f {
        "name" => e.nick.clone(),
        "bio" => e.bio.clone(),
        "banner" => e.bn.clone(),
        "avatar" => {
            let kind =
                e.av.as_ref()
                    .map(|(k, bg)| format!("{k} {}", bg.as_deref().unwrap_or("")));
            match &e.rpic {
                None => kind,
                Some(p) => Some(format!("{}\n{}", kind.unwrap_or_default(), pic_text(p))),
            }
        }
        _ => None,
    }
}

/// The parts `now` sets to another value than `then`.
pub fn changed_parts(now: &RoomExtras, then: &RoomExtras) -> Vec<&'static str> {
    RESET_FIELDS
        .into_iter()
        .filter(|f| {
            let n = part_of(now, f);
            n.is_some() && n != part_of(then, f)
        })
        .collect()
}

/// The parts a `profile_reset` write lists: all of them when it has no list, the ones this
/// version knows otherwise. A list of another type is malformed: the write is not read.
pub fn reset_fields(fields: Option<&Value>) -> Option<Vec<&'static str>> {
    match fields {
        None => Some(RESET_FIELDS.to_vec()),
        Some(Value::Array(l)) => Some(
            RESET_FIELDS
                .into_iter()
                .filter(|f| l.iter().any(|x| x.as_str() == Some(f)))
                .collect(),
        ),
        Some(_) => None,
    }
}

/// The lock end a `profile_reset` write carries: `Some(None)` when it leaves the lock as it is,
/// 0 when it lifts it. Anything but a whole number of seconds from 0 up is malformed (`None`).
pub fn reset_until(until: Option<&Value>) -> Option<Option<i64>> {
    match until {
        None => Some(None),
        Some(v) => int_of(v).filter(|n| *n >= 0).map(Some),
    }
}

/// Whether the content of a `profile_reset` write is well formed.
pub fn reset_content_ok(c: &Content) -> bool {
    c.s("to").is_some()
        && reset_fields(c.get("fields")).is_some()
        && reset_until(c.get("until")).is_some()
}

/// The resets of one member that count in a room: the latest (`last`, an event id), the parts
/// they cleared, and the lock of the latest one that carries a lock end, with the parts that
/// don't show while it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct ResetFact {
    pub last: crate::js::Id,
    pub hide: Vec<&'static str>,
    pub lock: Option<(i64, Vec<&'static str>)>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn obj(v: Value) -> Content {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn each_field_stands_alone() {
        let e = room_extras(&obj(json!({
            "nick": "  Ann  ", "bio": "x\n\n\n\ny", "av": { "kind": "color" }, "bn": "#AABBCC"
        })));
        assert_eq!(e.nick.as_deref(), Some("Ann"));
        assert_eq!(e.bio.as_deref(), Some("x\n\ny"));
        assert_eq!(e.av, None);
        assert_eq!(e.bn.as_deref(), Some("#aabbcc"));
        let e = room_extras(&obj(
            json!({ "nick": "", "av": { "kind": "identicon", "bg": "red" } }),
        ));
        assert_eq!(e.nick, None);
        assert_eq!(e.av, Some(("identicon".into(), None)));
        assert_eq!(part_of(&e, "avatar").as_deref(), Some("identicon "));
        let long = "x".repeat(33);
        assert_eq!(room_extras(&obj(json!({ "nick": long }))).nick, None);
    }

    #[test]
    fn parts_compare_as_text() {
        let a = room_extras(&obj(json!({ "nick": "A", "bn": "#000000" })));
        let b = room_extras(&obj(json!({ "nick": "B", "bn": "#000000" })));
        assert_eq!(changed_parts(&a, &b), vec!["name"]);
        assert_eq!(
            changed_parts(&RoomExtras::default(), &b),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn reset_writes_are_read_or_not() {
        assert_eq!(reset_fields(None).unwrap().len(), 4);
        assert_eq!(
            reset_fields(Some(&json!(["bio", "x", "name"]))),
            Some(vec!["name", "bio"])
        );
        assert_eq!(reset_fields(Some(&json!("bio"))), None);
        assert_eq!(reset_until(None), Some(None));
        assert_eq!(reset_until(Some(&json!(0))), Some(Some(0)));
        assert_eq!(reset_until(Some(&json!(-1))), None);
        assert_eq!(reset_until(Some(&json!(1.5))), None);
        assert!(reset_content_ok(&obj(json!({ "to": "x" }))));
        assert!(!reset_content_ok(&obj(json!({ "to": "x", "until": null }))));
    }
}
