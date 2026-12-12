//! Operation bodies and plugins.
//!
//! - `project`: before any handler sees an operation's body, the host keeps only what the
//!   operation's documented schema lists. A field hidden from the OpenAPI document with
//!   `#[schema(ignore)]` (`Me.is_site_admin`) is serialized but undocumented, so it never
//!   reaches a plugin. The schema language is the one utoipa writes:
//!   - `$ref` (`#/components/schemas/X`) resolves against the document; keys beside it
//!     (`description`) don't count;
//!   - `allOf` is the union of its branches' properties;
//!   - `oneOf` and `anyOf` keep the first branch the value validates against, else nothing. A
//!     branch validates when the value has its type and required keys and every property the
//!     branch pins with `enum` or `const` (the tag of a tagged enum) has a value it allows;
//!   - a type array (`["string", "null"]`, utoipa's `Option<T>`) is its non-null type, and a
//!     null passes; so does `nullable: true`;
//!   - `additionalProperties` with a schema projects every other key's value through it;
//!     `true`, an empty schema or none keeps no other key (a free-form object is never kept);
//!   - a container where the schema has a scalar, or a free-form value, gives nothing.
//! - `merge`: what an after handler hands back is projected again and goes into core's own
//!   answer leaf by documented leaf, so core's undocumented fields stay (the admin's own
//!   client still gets `is_site_admin`); array elements are matched by `id`, else `name`, else
//!   `username`, else position.
//! - `undocumented`: reports when a hookable operation serializes a
//!   field its schema doesn't list and that isn't on the allowed list.
//! - `same_or_stricter`: conformance's `widening` rule for 2xx bodies a plugin changes on
//!   purpose: the plugged answer may name no place, message or account the stock answer
//!   didn't.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// A schema after `$ref`, `allOf` and type arrays are resolved.
enum Shape<'a> {
    Object {
        props: Vec<(&'a str, &'a Value)>,
        required: Vec<&'a str>,
        extra: Option<&'a Value>,
    },
    Array(&'a Value),
    /// A string-keyed map (`"type": "map"`, `"values"`), kept for the first vectors.
    Map(&'a Value),
    Choice(Vec<&'a Value>),
    /// A scalar type (`string`, `integer`, `number`, `boolean`, `null`), or any scalar ("").
    Scalar(&'a str, Option<&'a Vec<Value>>),
}

static NULL: Value = Value::Null;

fn resolve<'a>(mut s: &'a Value, doc: &'a Value) -> &'a Value {
    for _ in 0..32 {
        match s.get("$ref").and_then(Value::as_str) {
            Some(r) => {
                let Some(name) = r
                    .strip_prefix("#/components/schemas/")
                    .filter(|key| !key.contains('/'))
                else {
                    return &NULL;
                };
                s = doc
                    .get("components")
                    .and_then(|c| c.get("schemas"))
                    .and_then(|c| c.get(name))
                    .unwrap_or(&NULL);
            }
            None => return s,
        }
    }
    &NULL
}

fn nullable(s: &Value) -> bool {
    s.get("nullable").and_then(Value::as_bool) == Some(true)
        || s.get("type")
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|x| x == "null"))
}

fn ty(s: &Value) -> &str {
    match s.get("type") {
        Some(Value::String(t)) => t,
        Some(Value::Array(ts)) => ts
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .or_else(|| ts.iter().filter_map(Value::as_str).next())
            .unwrap_or(""),
        _ => match s.get("properties").is_some() {
            true => "object",
            false => "",
        },
    }
}

fn shape<'a>(schema: &'a Value, doc: &'a Value) -> Shape<'a> {
    let s = resolve(schema, doc);
    if let Some(all) = s.get("allOf").and_then(Value::as_array) {
        let (mut props, mut required, mut extra) = (Vec::new(), Vec::new(), None);
        for b in all {
            if let Shape::Object {
                props: p,
                required: r,
                extra: e,
            } = shape(b, doc)
            {
                for (k, v) in p {
                    if !props.iter().any(|(x, _)| *x == k) {
                        props.push((k, v));
                    }
                }
                required.extend(r);
                extra = extra.or(e);
            }
        }
        return Shape::Object {
            props,
            required,
            extra,
        };
    }
    if let Some(any) = s.get("oneOf").or(s.get("anyOf")).and_then(Value::as_array) {
        return Shape::Choice(any.iter().collect());
    }
    match ty(s) {
        "object" => Shape::Object {
            props: s
                .get("properties")
                .and_then(Value::as_object)
                .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
                .unwrap_or_default(),
            required: s
                .get("required")
                .and_then(Value::as_array)
                .map(|r| r.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default(),
            extra: s
                .get("additionalProperties")
                .filter(|e| e.as_object().is_some_and(|o| !o.is_empty())),
        },
        "array" => Shape::Array(s.get("items").unwrap_or(&NULL)),
        "map" => Shape::Map(s.get("values").unwrap_or(&NULL)),
        t => Shape::Scalar(t, s.get("enum").and_then(Value::as_array)),
    }
}

/// Does `value` fit `schema` at its top level (type, required keys, enum)?
fn validates(value: &Value, schema: &Value, doc: &Value) -> bool {
    if value.is_null() && nullable(resolve(schema, doc)) {
        return true;
    }
    match (shape(schema, doc), value) {
        (
            Shape::Object {
                required, props, ..
            },
            Value::Object(m),
        ) => {
            required.iter().all(|k| m.contains_key(*k))
                && props.iter().all(|(k, s)| match m.get(*k) {
                    Some(v) => pinned(v, s, doc),
                    None => true,
                })
        }
        (Shape::Array(_), Value::Array(_)) | (Shape::Map(_), Value::Object(_)) => true,
        (Shape::Choice(bs), v) => bs.iter().any(|b| validates(v, b, doc)),
        (Shape::Scalar(t, e), v) => {
            let typed = match t {
                "string" => v.is_string(),
                "integer" => v.is_i64() || v.is_u64(),
                "number" => v.is_number(),
                "boolean" => v.is_boolean(),
                "null" => v.is_null(),
                _ => !v.is_object() && !v.is_array(),
            };
            typed && e.is_none_or(|e| e.contains(v))
        }
        _ => false,
    }
}

/// Whether `value` is allowed by what `schema` pins: its `enum` or `const`, if it has one.
fn pinned(value: &Value, schema: &Value, doc: &Value) -> bool {
    let s = resolve(schema, doc);
    let in_enum = s
        .get("enum")
        .and_then(Value::as_array)
        .is_none_or(|e| e.contains(value));
    let is_const = s.get("const").is_none_or(|c| c == value);
    in_enum && is_const
}

/// A body through a schema that names no components.
pub fn project(value: &Value, schema: &Value) -> Value {
    project_in(value, schema, &NULL)
}

/// A body through a schema of `doc` (an OpenAPI document, for `$ref`).
pub fn project_in(value: &Value, schema: &Value, doc: &Value) -> Value {
    if resolve(schema, doc).is_null() {
        return Value::Null;
    }
    match (value, shape(schema, doc)) {
        (Value::Null, _) => Value::Null,
        (Value::Object(m), Shape::Object { props, extra, .. }) => {
            let mut out = Map::new();
            for (k, s) in &props {
                if let Some(v) = m.get(*k) {
                    out.insert((*k).to_string(), project_in(v, s, doc));
                }
            }
            if let Some(e) = extra {
                for (k, v) in m {
                    if !props.iter().any(|(p, _)| p == k) {
                        out.insert(k.clone(), project_in(v, e, doc));
                    }
                }
            }
            Value::Object(out)
        }
        (Value::Object(m), Shape::Map(vs)) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), project_in(v, vs, doc)))
                .collect(),
        ),
        (Value::Array(a), Shape::Array(items)) => {
            Value::Array(a.iter().map(|v| project_in(v, items, doc)).collect())
        }
        (v, Shape::Choice(bs)) => match bs.iter().find(|b| validates(v, b, doc)) {
            Some(b) => project_in(v, b, doc),
            None => Value::Null,
        },
        // A container the schema doesn't describe as one: nothing of it is documented.
        (Value::Object(_) | Value::Array(_), _) => Value::Null,
        (v, _) => v.clone(),
    }
}

fn key_of(v: &Value) -> Option<(&'static str, &Value)> {
    ["id", "name", "username"]
        .into_iter()
        .find_map(|k| v.get(k).map(|x| (k, x)))
}

/// What an after handler handed back (already projected), into core's answer, leaf by
/// documented leaf: documented keys take the plugin's value (or go, when it left them out),
/// undocumented keys of core's answer stay.
pub fn merge(core: &Value, changed: &Value, schema: &Value) -> Value {
    merge_in(core, changed, schema, &NULL)
}

pub fn merge_in(core: &Value, changed: &Value, schema: &Value, doc: &Value) -> Value {
    match (core, changed, shape(schema, doc)) {
        (Value::Object(c), Value::Object(p), Shape::Object { props, extra, .. }) => {
            let mut out = c.clone();
            for (k, s) in &props {
                match p.get(*k) {
                    Some(pv) => {
                        let merged = merge_in(c.get(*k).unwrap_or(&NULL), pv, s, doc);
                        out.insert((*k).to_string(), merged);
                    }
                    None => {
                        out.remove(*k);
                    }
                }
            }
            if let Some(e) = extra {
                out.retain(|k, _| props.iter().any(|(x, _)| x == k) || p.contains_key(k));
                for (k, pv) in p {
                    if !props.iter().any(|(x, _)| x == k) {
                        let merged = merge_in(c.get(k).unwrap_or(&NULL), pv, e, doc);
                        out.insert(k.clone(), merged);
                    }
                }
            }
            Value::Object(out)
        }
        (Value::Array(c), Value::Array(p), Shape::Array(items)) => Value::Array(
            p.iter()
                .enumerate()
                .map(|(i, pv)| {
                    let mate = match key_of(pv) {
                        Some((k, id)) => c.iter().find(|cv| cv.get(k) == Some(id)),
                        None => c.get(i),
                    };
                    merge_in(mate.unwrap_or(&NULL), pv, items, doc)
                })
                .collect(),
        ),
        (c, p, Shape::Choice(bs)) => match bs
            .iter()
            .find(|b| validates(p, b, doc) && validates(c, b, doc))
        {
            Some(b) => merge_in(c, p, b, doc),
            None => p.clone(),
        },
        (_, p, _) => p.clone(),
    }
}

/// Paths of fields `value` carries that `schema` doesn't document (`servers[].owner`),
/// leaving out the allowed ones.
pub fn undocumented(value: &Value, schema: &Value, allowed: &[&str]) -> Vec<String> {
    undocumented_in(value, schema, &NULL, allowed)
}

pub fn undocumented_in(
    value: &Value,
    schema: &Value,
    doc: &Value,
    allowed: &[&str],
) -> Vec<String> {
    let mut out = Vec::new();
    walk(value, schema, doc, "", &mut out);
    out.retain(|p| !allowed.contains(&p.as_str()));
    out
}

fn walk(value: &Value, schema: &Value, doc: &Value, at: &str, out: &mut Vec<String>) {
    let join = |k: &str| match at.is_empty() {
        true => k.to_string(),
        false => format!("{at}.{k}"),
    };
    match (value, shape(schema, doc)) {
        (Value::Object(m), Shape::Object { props, extra, .. }) => {
            for (k, v) in m {
                match (props.iter().find(|(p, _)| p == k), extra) {
                    (Some((_, s)), _) => walk(v, s, doc, &join(k), out),
                    (None, Some(e)) => walk(v, e, doc, &format!("{at}{{}}"), out),
                    (None, None) => out.push(join(k)),
                }
            }
        }
        (Value::Object(m), Shape::Map(vs)) => {
            for v in m.values() {
                walk(v, vs, doc, &format!("{at}{{}}"), out);
            }
        }
        (Value::Array(a), Shape::Array(items)) => {
            for v in a {
                walk(v, items, doc, &format!("{at}[]"), out);
            }
        }
        (v, Shape::Choice(bs)) => {
            if let Some(b) = bs.iter().find(|b| validates(v, b, doc)) {
                walk(v, b, doc, at, out);
            }
        }
        _ => {}
    }
}

/// Keys whose values name a place, a message or an account.
const ID_KEYS: [&str; 7] = [
    "id",
    "server",
    "channel_id",
    "message_id",
    "username",
    "author",
    "dm",
];

pub fn ids(value: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    collect(value, &mut out);
    out
}

fn collect(value: &Value, out: &mut BTreeSet<String>) {
    match value {
        Value::Object(m) => {
            for (k, v) in m {
                match (ID_KEYS.contains(&k.as_str()), v) {
                    (true, Value::String(s)) => {
                        out.insert(format!("{k}:{s}"));
                    }
                    (true, Value::Number(n)) => {
                        out.insert(format!("{k}:{n}"));
                    }
                    _ => collect(v, out),
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|v| collect(v, out)),
        _ => {}
    }
}

pub fn same_or_stricter(stock: &Value, plugged: &Value) -> Result<(), Vec<String>> {
    let known = ids(stock);
    let extra: Vec<String> = ids(plugged)
        .into_iter()
        .filter(|i| !known.contains(i))
        .collect();
    match extra.is_empty() {
        true => Ok(()),
        false => Err(extra),
    }
}

use crate::{Clock, Live, chain};
use rchat_server_api::{AfterHook, Kind, OpBody, Point, points::http::Me1};
use std::sync::Arc;

/// The compiled server's own documented GET /me answer. No caller may supply
/// another schema for this point or decide what a handler sees ad hoc.
pub struct AccountResponse<'a> {
    schema: &'a Value,
    doc: &'a Value,
}

const BODY_BYTES: usize = 1024 * 1024;

// Check all references once before traversing the document for any caller.
// This rejects cycles, exponential allOf expansion, external references and
// a schema accidentally documenting a field kept for the host.
fn inspect(schema: &Value, doc: &Value, depth: usize, remaining: &mut usize) -> bool {
    if depth > 32 || *remaining == 0 {
        return false;
    }
    *remaining -= 1;
    let schema = resolve(schema, doc);
    if !schema.is_object() {
        return false;
    }
    if let Some(props) = schema.get("properties").and_then(Value::as_object) {
        for (key, value) in props {
            if private(key) || !inspect(value, doc, depth + 1, remaining) {
                return false;
            }
        }
    }
    for field in ["items", "values", "additionalProperties"] {
        if let Some(inner) = schema.get(field).filter(|v| v.is_object())
            && !inspect(inner, doc, depth + 1, remaining)
        {
            return false;
        }
    }
    for field in ["allOf", "oneOf", "anyOf"] {
        if let Some(branches) = schema.get(field).and_then(Value::as_array)
            && !branches
                .iter()
                .all(|s| inspect(s, doc, depth + 1, remaining))
        {
            return false;
        }
    }
    true
}

fn private(name: &str) -> bool {
    matches!(
        name,
        "is_site_admin" | "password_hash" | "last_ip" | "session_token" | "access_token"
    )
}

fn fits(value: &Value, schema: &Value, doc: &Value, depth: usize) -> bool {
    if depth > 32 || !validates(value, schema, doc) || !pinned(value, schema, doc) {
        return false;
    }
    if value.is_null() {
        return true;
    }
    let child = |v: &Value, s: &Value| fits(v, s, doc, depth + 1);
    match (value, shape(schema, doc)) {
        (Value::Object(m), Shape::Object { props, extra, .. }) => m.iter().all(|(k, v)| {
            let prop = props
                .iter()
                .find_map(|(name, s)| (*name == k).then_some(*s));
            !private(k) && prop.or(extra).is_some_and(|s| child(v, s))
        }),
        (Value::Object(m), Shape::Map(inner)) => {
            m.iter().all(|(name, v)| !private(name) && child(v, inner))
        }
        (Value::Array(items), Shape::Array(inner)) => items.iter().all(|v| child(v, inner)),
        (v, Shape::Choice(options)) => options.into_iter().any(|s| child(v, s)),
        (v, Shape::Scalar(_, _)) => !v.is_object() && !v.is_array(),
        _ => false,
    }
}

// After hooks may narrow a page, but cannot introduce another identity,
// transfer a hidden field to another row or invent a permission or cursor.
fn compatible(core: &Value, candidate: &Value) -> bool {
    match (core, candidate) {
        (Value::Array(rows), Value::Array(next)) => {
            if next.len() > rows.len() || next.len() > 1024 {
                return false;
            }
            let mut matched = BTreeSet::new();
            next.iter().enumerate().all(|(index, value)| {
                let at = match key_of(value) {
                    Some((key, id)) => rows.iter().position(|v| v.get(key) == Some(id)),
                    None => Some(index),
                };
                at.is_some_and(|i| matched.insert(i) && compatible(&rows[i], value))
            })
        }
        (Value::Object(a), Value::Object(b)) => {
            let protected = |name: &str| {
                ID_KEYS.contains(&name)
                    || matches!(
                        name,
                        "name"
                            | "my_perms"
                            | "is_admin"
                            | "role_ids"
                            | "roles"
                            | "permissions"
                            | "perms"
                            | "caps"
                            | "bits"
                            | "can_create_servers"
                            | "has_password"
                            | "password_kind"
                    )
                    || name.ends_with("_cursor")
                    || name.ends_with("_more")
            };
            a.keys().chain(b.keys()).all(|k| {
                if protected(k) {
                    return a.get(k) == b.get(k);
                }
                match (a.get(k), b.get(k)) {
                    (Some(previous), Some(next)) => compatible(previous, next),
                    (None, Some(next)) => !next.is_object() && !next.is_array(),
                    _ => true,
                }
            })
        }
        (Value::Array(_) | Value::Object(_), _) => candidate.is_null(),
        (_, Value::Array(_) | Value::Object(_)) => false,
        _ => true,
    }
}

impl<'a> AccountResponse<'a> {
    pub fn from_document(doc: &'a Value) -> Option<Self> {
        let schema = doc.pointer("/components/schemas/Me")?;
        let mut budget = 4096;
        if !inspect(schema, doc, 0, &mut budget) {
            return None;
        }
        let Shape::Object { props, .. } = shape(schema, doc) else {
            return None;
        };
        if !props.iter().any(|(key, _)| *key == "username") {
            return None;
        }
        Some(Self { schema, doc })
    }

    /// Only a successful core answer enters this path. Each handler receives
    /// the last accepted projection, never the underlying serialization.
    pub async fn after(&self, live: &Arc<Live>, core: &Value) -> Value {
        let mut current = project_in(core, self.schema, self.doc);
        if !fits(&current, self.schema, self.doc, 0) {
            return core.clone();
        }
        let call = live.next_call();
        let text = current.to_string();
        if text.len() > BODY_BYTES {
            return core.clone();
        }
        let mut body = OpBody::issue(live.seal, call, text);
        for h in live.handlers::<Me1, AfterHook<Me1>>(Kind::After) {
            let clock = Clock::new(Me1::DEADLINE);
            let got = live
                .call(
                    call,
                    h.plugin,
                    Me1::ID,
                    Kind::After,
                    &clock,
                    (h.f.f)(h.ctx, body.clone()),
                )
                .await;
            let Some(answer) = got else { continue };
            let accepted = (h.f.same_identity)(&body, &answer) && answer.json().len() <= BODY_BYTES;
            let candidate = accepted
                .then(|| serde_json::from_str::<Value>(answer.json()).ok())
                .flatten()
                .filter(|v| fits(v, self.schema, self.doc, 0) && compatible(&current, v));
            let Some(next) = candidate else {
                live.strike(h.plugin, Me1::ID);
                continue;
            };
            current = project_in(&next, self.schema, self.doc);
            body = OpBody::issue(live.seal, call, current.to_string());
        }
        chain::dispatch::<Me1>(live, body);
        merge_in(core, &current, self.schema, self.doc)
    }
}
