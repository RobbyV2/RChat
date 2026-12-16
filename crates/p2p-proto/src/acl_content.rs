//! The rules versions of P2P servers and the content schemas of their ACL event types. Each type
//! reads only its own fields; a field it reads is either absent or of the kind given here, so a
//! malformed known field is refused (with a strike) and an unknown one is never read.

use serde_json::{Map, Value};

use crate::bytes::bytes_of;
use crate::canonical::int_of;

pub const RULES_VERSION: i64 = 6;
/// The rules version text-only channels come with.
pub const RULES_TEXT_ONLY: i64 = 4;
/// From this version channel permissions follow the hosted semantics, and bans, timeouts and
/// profiles have permissions and terms of their own.
pub const RULES_NEXT: i64 = 5;
/// From this version a room has admins, a closed room takes in nobody new, and control events
/// after the genesis carry the identity's hybrid signature.
pub const RULES_ADMINS: i64 = 6;
pub const RULES_QUANTUM: i64 = 6;

/// Every permission bit a mask may hold.
pub const ALL: i64 = 0x7fff_ffff;
pub const NONCE_LEN: usize = 16;
pub const BAN_REASON_MAX: usize = 300;
pub const BAN_PURGE_H_MAX: i64 = 168;

fn number(rules: Option<&Value>) -> Option<f64> {
    rules.and_then(Value::as_f64)
}

/// Whether a room of these rules signs its control events with the identity's hybrid key.
pub fn quantum_rules(rules: Option<&Value>) -> bool {
    number(rules).is_some_and(|r| r >= RULES_QUANTUM as f64)
}

/// Whether this version knows the rules a room was made under.
pub fn known_rules(rules: Option<&Value>) -> bool {
    rules
        .and_then(int_of)
        .is_some_and(|r| r == 2 || r == RULES_TEXT_ONLY || r == RULES_NEXT || r == RULES_VERSION)
        && rules.is_some_and(Value::is_number)
}

fn at_next(rules: Option<&Value>) -> bool {
    number(rules).is_some_and(|r| r >= RULES_NEXT as f64)
}

pub fn text_only_rules(rules: Option<&Value>) -> bool {
    number(rules).is_some_and(|r| r >= RULES_TEXT_ONLY as f64)
}

pub fn admin_rules(rules: Option<&Value>) -> bool {
    number(rules).is_some_and(|r| r >= RULES_ADMINS as f64)
}

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Int,
    Bool,
    Bit,
    Mask,
    Seen,
    Rec,
}

fn is_mask(x: &Value) -> bool {
    int_of(x).is_some_and(|n| (0..=ALL).contains(&n))
}

fn is_str_list(x: &Value) -> bool {
    x.as_array().is_some_and(|l| l.iter().all(Value::is_string))
}

fn kind_ok(kind: Kind, x: &Value) -> bool {
    match kind {
        Kind::Str => x.is_string(),
        Kind::Int => int_of(x).is_some(),
        Kind::Bool => x.is_boolean(),
        Kind::Bit => int_of(x).is_some_and(|n| n > 0 && n <= 1 << 30 && n & (n - 1) == 0),
        Kind::Mask => is_mask(x),
        Kind::Seen => x
            .as_object()
            .is_some_and(|m| m.values().all(|v| int_of(v).is_some_and(|n| n >= -1))),
        Kind::Rec => x.is_object(),
    }
}

fn schema(t: &str) -> &'static [(&'static str, Kind)] {
    use Kind::*;
    match t {
        "add" => &[("to", Str), ("code", Str)],
        "uninvite" => &[("to", Str)],
        "kick" => &[("to", Str), ("seen", Seen)],
        "ban" => &[("to", Str), ("seen", Seen), ("wipe", Bool)],
        "unban" => &[("to", Str)],
        "join" => &[("idb", Rec)],
        "leave" => &[("seen", Seen)],
        "role_create" => &[("pos", Int), ("bits", Mask)],
        "role_move" => &[("role", Str), ("pos", Int)],
        "role_bits" => &[("role", Str), ("bit", Bit), ("on", Bool)],
        "role_del" => &[("role", Str)],
        "assign" => &[("to", Str), ("role", Str)],
        "revoke" => &[("to", Str), ("role", Str), ("seen", Seen)],
        "code_revoke" => &[("code", Str)],
        "device_add" => &[("dcert", Str)],
        "device_revoke" => &[("ik", Str), ("dk", Str)],
        "primary_rotate" => &[("ik", Str), ("seen", Seen), ("pcert", Str)],
        "upgrade" => &[("sigs", Rec)],
        "channel" => &[("id", Str)],
        "chperm" => &[("ch", Str), ("subj", Str), ("allow", Mask), ("deny", Mask)],
        "proof" => &[("x", Rec), ("y", Rec)],
        _ => &[],
    }
}

fn required(t: &str) -> &'static [&'static str] {
    match t {
        "add" | "uninvite" | "kick" | "ban" | "unban" => &["to"],
        "role_create" => &["pos", "bits"],
        "role_move" => &["role", "pos"],
        "role_bits" => &["role", "bit", "on"],
        "role_del" => &["role"],
        "assign" | "revoke" => &["to", "role"],
        "code_revoke" => &["code"],
        "device_revoke" => &["ik", "dk"],
        "primary_rotate" => &["ik"],
        "channel" => &["id"],
        "chperm" => &["ch", "subj"],
        "proof" => &["x", "y"],
        _ => &[],
    }
}

/// Read from [`RULES_NEXT`] on.
fn next_schema(t: &str) -> (&'static [&'static str], &'static [(&'static str, Kind)]) {
    match t {
        "timeout" => (
            &["to", "until"],
            &[
                ("to", Kind::Str),
                ("until", Kind::Int),
                ("reason", Kind::Str),
            ],
        ),
        _ => (&[], &[]),
    }
}

/// Read from [`RULES_ADMINS`] on.
fn admin_schema(t: &str) -> (&'static [&'static str], &'static [(&'static str, Kind)]) {
    match t {
        "admin" => (
            &["to", "on"],
            &[
                ("to", Kind::Str),
                ("on", Kind::Bool),
                ("bits", Kind::Mask),
                ("adm", Kind::Bool),
            ],
        ),
        _ => (&[], &[]),
    }
}

fn fields_ok(c: &Map<String, Value>, required: &[&str], schema: &[(&str, Kind)]) -> bool {
    required.iter().all(|f| c.contains_key(*f))
        && schema
            .iter()
            .all(|(f, k)| c.get(*f).is_none_or(|x| kind_ok(*k, x)))
}

fn reason_fits(x: Option<&Value>) -> bool {
    x.is_none_or(|r| {
        r.as_str()
            .is_some_and(|r| r.chars().count() <= BAN_REASON_MAX)
    })
}

/// The fields a ban carries from [`RULES_NEXT`] on, each with its type and range.
fn ban_fields_ok(c: &Map<String, Value>) -> bool {
    c.get("until")
        .is_none_or(|u| int_of(u).is_some_and(|u| u > 0))
        && reason_fits(c.get("reason"))
        && c.get("purge_h")
            .is_none_or(|p| int_of(p).is_some_and(|p| (0..=BAN_PURGE_H_MAX).contains(&p)))
}

/// Whether `c` is content of the ACL type `t` in a room of `rules`.
pub fn acl_content_ok(t: &str, c: &Value, rules: Option<&Value>) -> bool {
    let Some(c) = c.as_object() else {
        return false;
    };
    if t == "channel"
        && text_only_rules(rules)
        && c.get("text_only").is_some_and(|x| !x.is_boolean())
    {
        return false;
    }
    if t == "ban" && at_next(rules) && !ban_fields_ok(c) {
        return false;
    }
    if at_next(rules) {
        let (req, sch) = next_schema(t);
        if !fields_ok(c, req, sch) || (t == "timeout" && !reason_fits(c.get("reason"))) {
            return false;
        }
    }
    if admin_rules(rules) {
        let (req, sch) = admin_schema(t);
        if !fields_ok(c, req, sch) || (t == "admin" && !reason_fits(c.get("reason"))) {
            return false;
        }
    }
    if t == "genesis" {
        let Some(r) = c.get("rules").filter(|r| int_of(r).is_some()) else {
            return false;
        };
        if !known_rules(Some(r)) {
            return true;
        }
        let owners_ok = c.get("owners").and_then(Value::as_array).is_some_and(|o| {
            !o.is_empty() && o.iter().all(|o| o.get("ik").is_some_and(Value::is_string))
        });
        let from_ok = c.get("from").is_none_or(|f| {
            f.as_object()
                .is_some_and(|f| f.get("srv").is_some_and(Value::is_string))
        });
        return c
            .get("nonce")
            .and_then(Value::as_str)
            .is_some_and(|n| bytes_of::<NONCE_LEN>(n).is_some())
            && owners_ok
            && c.get("everyone_bits").is_some_and(is_mask)
            && from_ok;
    }
    if !fields_ok(c, required(t), schema(t)) {
        return false;
    }
    if t == "device_revoke" && c.get("seen").is_some_and(|s| int_of(s).is_none()) {
        return false;
    }
    if t == "primary_rotate" && c.get("keep").is_some_and(|k| !is_str_list(k)) {
        return false;
    }
    true
}
