//! The hook lock classifier, with the server's own rules.
//!
//! The client plugins' lock rules suit plugins that *write* outputs: there a new required output field breaks
//! a plugin, and a field becoming nullable doesn't. A server plugin *reads* inputs and
//! outputs through getters, changes them through setters, and never builds either. So the
//! rule is structural:
//!
//! - adding is additive: a field (a getter), a setter (`changes`), a kind, a call path, an
//!   enum value (every DTO enum is `#[non_exhaustive]`);
//! - removing or changing is breaking: a field, a setter, a kind, a call path, an enum
//!   value; a type, nullability or requiredness change (the getter's type changes); a field
//!   becoming an enum or ceasing to be one; a changed phase.
//!
//! `notices` names the additive changes a check may need to cover: a new input
//! field, or a new call path, on a point that takes before or around handlers. `update`
//! prints them for each plugin that uses the point.
//!
//! `vectors/lock.json` holds the cases that mean the same here and in the client plugins' TS lock (both
//! run it); `vectors/lock_server.json` holds the server-only cases.

use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Deserialize)]
pub struct PointLock {
    pub kinds: Vec<String>,
    #[serde(alias = "lane")]
    pub phase: String,
    #[serde(alias = "perms")]
    pub changes: Vec<String>,
    /// Where the point runs (`rest`, `webhook`, `forward`, ...).
    #[serde(default)]
    pub paths: Vec<String>,
    pub input: Value,
    pub output: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Same,
    Additive,
    Breaking,
}

fn ty(s: &Value) -> &str {
    s.get("type").and_then(Value::as_str).unwrap_or("")
}

fn nullable(s: &Value) -> bool {
    s.get("nullable").and_then(Value::as_bool).unwrap_or(false)
}

fn required(s: &Value) -> Vec<String> {
    s.get("required")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn props(s: &Value) -> &serde_json::Map<String, Value> {
    static EMPTY: std::sync::LazyLock<serde_json::Map<String, Value>> =
        std::sync::LazyLock::new(serde_json::Map::new);
    s.get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&EMPTY)
}

fn shape(a: &Value, b: &Value) -> Change {
    if ty(a) != ty(b) || nullable(a) != nullable(b) {
        return Change::Breaking;
    }
    match ty(a) {
        "array" => return shape(&a["items"], &b["items"]),
        "map" => return shape(&a["values"], &b["values"]),
        "object" => {
            let (pa, pb) = (props(a), props(b));
            let (ra, rb) = (required(a), required(b));
            let mut c = Change::Same;
            for (k, va) in pa {
                let Some(vb) = pb.get(k) else {
                    return Change::Breaking;
                };
                if ra.contains(k) != rb.contains(k) {
                    return Change::Breaking;
                }
                c = c.max(shape(va, vb));
            }
            if pb.keys().any(|k| !pa.contains_key(k)) {
                c = c.max(Change::Additive);
            }
            return c;
        }
        _ => {}
    }
    let ea = a.get("enum").and_then(Value::as_array);
    let eb = b.get("enum").and_then(Value::as_array);
    match (ea, eb) {
        (None, None) => Change::Same,
        (Some(_), None) | (None, Some(_)) => Change::Breaking,
        (Some(ea), Some(eb)) if ea.iter().any(|v| !eb.contains(v)) => Change::Breaking,
        (Some(ea), Some(eb)) if eb.iter().any(|v| !ea.contains(v)) => Change::Additive,
        (Some(_), Some(_)) => Change::Same,
    }
}

fn added<'a>(a: &[String], b: &'a [String]) -> Vec<&'a String> {
    b.iter().filter(|x| !a.contains(x)).collect()
}

pub fn classify(a: &PointLock, b: &PointLock) -> Change {
    if a.phase != b.phase
        || !added(&b.kinds, &a.kinds).is_empty()
        || !added(&b.changes, &a.changes).is_empty()
        || !added(&b.paths, &a.paths).is_empty()
    {
        return Change::Breaking;
    }
    let mut c = Change::Same;
    if !added(&a.kinds, &b.kinds).is_empty()
        || !added(&a.changes, &b.changes).is_empty()
        || !added(&a.paths, &b.paths).is_empty()
    {
        c = Change::Additive;
    }
    c = c.max(shape(&a.input, &b.input));
    c.max(shape(&a.output, &b.output))
}

fn new_fields(a: &Value, b: &Value, at: &str, out: &mut Vec<String>) {
    if ty(a) != ty(b) {
        return;
    }
    match ty(a) {
        "array" => return new_fields(&a["items"], &b["items"], &format!("{at}[]"), out),
        "map" => return new_fields(&a["values"], &b["values"], &format!("{at}.*"), out),
        "object" => {}
        _ => return,
    }
    let (pa, pb) = (props(a), props(b));
    for (k, vb) in pb {
        let path = match at.is_empty() {
            true => k.clone(),
            false => format!("{at}.{k}"),
        };
        match pa.get(k) {
            Some(va) => new_fields(va, vb, &path, out),
            None => out.push(path),
        }
    }
}

/// The additive changes a check on `point` may need to cover.
pub fn notices(point: &str, a: &PointLock, b: &PointLock) -> Vec<String> {
    if !b.kinds.iter().any(|k| k == "before" || k == "around") {
        return Vec::new();
    }
    let mut fields = Vec::new();
    new_fields(&a.input, &b.input, "", &mut fields);
    let mut out: Vec<String> = fields
        .into_iter()
        .map(|f| {
            format!("{point} gained input field `{f}`: a check on this point may need to cover it")
        })
        .collect();
    out.extend(
        added(&a.paths, &b.paths)
            .into_iter()
            .map(|p| format!("{point} now also runs for {p}: a check on this point now sees it")),
    );
    out
}

#[test]
fn lock_vectors() {
    for (file, data) in [
        ("lock.json", include_str!("../vectors/lock.json")),
        (
            "lock_server.json",
            include_str!("../vectors/lock_server.json"),
        ),
    ] {
        let doc: Value = serde_json::from_str(data).unwrap();
        for group in doc["groups"].as_array().unwrap() {
            let point = group
                .get("point")
                .or(doc.get("point"))
                .and_then(Value::as_str)
                .unwrap_or("p@1");
            let base: PointLock = serde_json::from_value(group["base"].clone()).unwrap();
            for case in group["cases"].as_array().unwrap() {
                let next: PointLock = serde_json::from_value(case["next"].clone()).unwrap();
                let want: Change = serde_json::from_value(case["want"].clone()).unwrap();
                assert_eq!(classify(&base, &next), want, "{file}: {}", case["name"]);
                if let Some(n) = case.get("notices") {
                    let want: Vec<String> = serde_json::from_value(n.clone()).unwrap();
                    assert_eq!(
                        notices(point, &base, &next),
                        want,
                        "{file}: {}",
                        case["name"]
                    );
                }
            }
        }
    }
}
