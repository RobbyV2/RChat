//! Validation of both stored and incoming values. Only the records layer can
//! resolve client ids, check membership and check the writer can open a ref.
use super::{ApiError, Result, definition, documents, entries, named};
use serde_json::{Map, Value};
use std::collections::HashSet;

pub(super) const MAX_NUMBER: f64 = 9_007_199_254_740_991.0;
const MAX_TIME: i64 = 8_640_000_000_000_000;
const MAX_DEPTH: usize = 16;
const MAX_INPUT: usize = 1024 * 1024;

pub(super) fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|n| n.abs() <= MAX_NUMBER)
}

// Count the compact JSON without allocating a second copy. Bound recursion
// before descending into arbitrary extension data or unvalidated field values.
pub(super) fn fits(value: &Value, limit: usize) -> bool {
    fn string(text: &str, left: usize) -> Option<usize> {
        let mut left = left.checked_sub(2)?.checked_sub(text.len())?;
        for b in text.bytes() {
            left = left.checked_sub(match b {
                0 => return None,
                b'"' | b'\\' | 8 | 9 | 10 | 12 | 13 => 1,
                1..=7 | 11 | 14..=31 => 5,
                _ => 0,
            })?;
        }
        Some(left)
    }
    fn count(value: &Value, left: usize, depth: usize) -> Option<usize> {
        let depth = depth.checked_sub(1)?;
        match value {
            Value::Object(map) => {
                let mut left = left.checked_sub(2 + map.len().saturating_sub(1))?;
                for (key, item) in map {
                    left = count(item, string(key, left)?.checked_sub(1)?, depth)?;
                }
                Some(left)
            }
            Value::Array(list) => {
                let mut left = left.checked_sub(2 + list.len().saturating_sub(1))?;
                for item in list {
                    left = count(item, left, depth)?;
                }
                Some(left)
            }
            Value::String(s) => string(s, left),
            Value::Number(n) => left.checked_sub(n.to_string().len()),
            Value::Null | Value::Bool(true) => left.checked_sub(4),
            Value::Bool(false) => left.checked_sub(5),
        }
    }
    count(value, limit, 96).is_some()
}

pub(super) fn changes(patch: &Value) -> Result<&Map<String, Value>> {
    patch
        .as_object()
        .filter(|map| (1..=128).contains(&map.len()) && fits(patch, MAX_INPUT))
        .ok_or_else(|| ApiError::invalid("Expected fields to change.", "values"))
}

pub(super) fn record(def: &Value, coll: &Value, values: &Value, write: bool) -> Result<Value> {
    if !fits(values, MAX_INPUT) {
        return Err(ApiError::invalid("Invalid or oversized record.", "values"));
    }
    let clean = object(def, &coll["fields"], values, 0, "values", write)?;
    if write {
        check_size(def, coll, &clean)?;
    }
    Ok(clean)
}

pub(super) fn check_size(def: &Value, coll: &Value, values: &Value) -> Result<()> {
    let kib = [def, coll]
        .into_iter()
        .filter_map(|v| v["limits"]["record_kib"].as_u64())
        .fold(64, u64::min);
    // Documents have their own declared limits. Inline storage still has
    // the shared MAX_INPUT ceiling, including when restoring masked fields.
    let document = |key: &str| named(&coll["fields"], key).is_some_and(|f| f["type"] == "doc");
    let ordinary = if values
        .as_object()
        .is_some_and(|map| map.keys().any(|k| document(k)))
    {
        if !fits(values, MAX_INPUT) {
            return Err(ApiError::invalid(
                "The combined record exceeds 1 MiB.",
                "values",
            ));
        }
        let fields = values
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(k, _)| !document(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Some(Value::Object(fields))
    } else {
        None
    };
    if !fits(ordinary.as_ref().unwrap_or(values), kib as usize * 1024) {
        return Err(ApiError::account_limit(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "This record is too large.",
            "app_record_kib",
            kib as u32,
        ));
    }
    Ok(())
}

fn object(
    def: &Value,
    fields: &Value,
    values: &Value,
    depth: usize,
    path: &str,
    write: bool,
) -> Result<Value> {
    let invalid = || ApiError::invalid("Expected a record with declared fields.", path);
    let input = values.as_object().ok_or_else(invalid)?;
    let schema = fields
        .as_array()
        .filter(|items| items.len() <= 128)
        .ok_or_else(invalid)?;
    // During rollback stored rows can have fields from the newer definition.
    // They are outside the current projection and rule scope.
    if write && (input.len() > schema.len() || input.keys().any(|key| named(fields, key).is_none()))
    {
        return Err(ApiError::invalid("Unknown field.", path));
    }
    let mut map = Map::new();
    for field in schema {
        let key = field["name"].as_str().ok_or_else(invalid)?;
        let raw = input
            .get(key)
            .filter(|v| !v.is_null())
            .or_else(|| field.get("default"));
        let Some(value) = raw else {
            if field["required"] == true {
                return Err(ApiError::invalid("This field is required.", key));
            }
            continue;
        };
        map.insert(key.to_owned(), clean(def, field, value, depth, key, write)?);
    }
    Ok(Value::Object(map))
}

fn within(field: &Value, n: f64) -> bool {
    field["min"].as_f64().is_none_or(|min| n >= min)
        && field["max"].as_f64().is_none_or(|max| n <= max)
}

fn clean(
    def: &Value,
    field: &Value,
    value: &Value,
    depth: usize,
    key: &str,
    write: bool,
) -> Result<Value> {
    let invalid = || ApiError::invalid("Invalid field value.", key);
    if depth > MAX_DEPTH || value.is_null() {
        return Err(invalid());
    }
    let valid = match field["type"].as_str() {
        Some("text" | "markdown") => value.as_str().is_some_and(|text| {
            !text.contains('\0')
                && within(field, text.chars().count() as f64)
                && (field["required"] != true || !text.is_empty())
        }),
        Some("number") => {
            let n = number(value).ok_or_else(|| {
                ApiError::invalid(
                    "Must be between -9,007,199,254,740,991 and 9,007,199,254,740,991.",
                    key,
                )
            })?;
            within(field, n)
        }
        Some("time") => value.as_i64().is_some_and(|time| {
            (-MAX_TIME..=MAX_TIME).contains(&time) && within(field, time as f64)
        }),
        Some("bool") => value.is_boolean(),
        Some("role") => value
            .as_str()
            .is_some_and(|name| named(&def["roles"], name).is_some()),
        Some("ref") => value.as_str().is_some_and(|id| {
            (1..=128).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        }),
        Some("user") => value.as_str().is_some_and(|id| {
            !id.trim().is_empty()
                && id.len() <= 255
                && !id.chars().any(crate::api::names::hidden_char)
        }),
        Some("choice") => {
            let choices = field["choices"].as_array().ok_or_else(invalid)?;
            if field["multiple"] == true {
                let list = value.as_array().ok_or_else(invalid)?;
                let mut seen = HashSet::new();
                list.len() <= choices.len()
                    && within(field, list.len() as f64)
                    && list
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| seen.insert(s)) && choices.contains(v))
            } else {
                value.is_string() && choices.contains(value)
            }
        }
        Some("object") => return object(def, &field["fields"], value, depth + 1, key, write),
        Some("list") => {
            let list = value.as_array().ok_or_else(invalid)?;
            if !within(field, list.len() as f64) {
                return Err(invalid());
            }
            return list
                .iter()
                .map(|v| clean(def, &field["of"], v, depth + 1, key, write))
                .collect::<Result<Vec<_>>>()
                .map(Value::Array);
        }
        Some("doc") => documents::valid(&field["doc"], value),
        _ => false,
    };
    if !valid {
        return Err(invalid());
    }
    Ok(value.clone())
}

pub(super) fn schema(def: &Value, fields: &Value, signal: bool, depth: usize) -> Result<()> {
    let items = fields
        .as_array()
        .filter(|items| items.len() <= 128)
        .ok_or_else(|| ApiError::invalid("Expected at most 128 fields.", "fields"))?;
    let mut names = HashSet::new();
    for field in items {
        let name = field["name"]
            .as_str()
            .filter(|s| definition::field_name(s) && names.insert(*s))
            .ok_or_else(|| {
                ApiError::invalid("Invalid, reserved or duplicate field name.", "fields")
            })?;
        check_field(def, field, name, signal, depth)?;
    }
    Ok(())
}

fn check_field(def: &Value, field: &Value, name: &str, signal: bool, depth: usize) -> Result<()> {
    let invalid = || ApiError::invalid("Invalid field definition.", name);
    if depth > MAX_DEPTH
        || field.get("required").is_some_and(|v| !v.is_boolean())
        || field.get("label").is_some_and(|v| !v.is_string())
        || [
            "see",
            "see_fields",
            "create",
            "update",
            "delete",
            "read",
            "write",
            "rule",
            "when",
        ]
        .iter()
        .any(|&key| field.get(key).is_some())
    {
        return Err(invalid());
    }
    let ty = field["type"].as_str().ok_or_else(invalid)?;
    for (key, expected) in [
        ("of", "list"),
        ("fields", "object"),
        ("ref", "ref"),
        ("doc", "doc"),
        ("choices", "choice"),
        ("multiple", "choice"),
        ("file", "file"),
    ] {
        if field.get(key).is_some() && expected != ty {
            return Err(invalid());
        }
    }
    for bound in ["min", "max"] {
        if let Some(value) = field.get(bound) {
            let ok = match ty {
                "number" => number(value).is_some(),
                "time" => value
                    .as_i64()
                    .is_some_and(|t| (-MAX_TIME..=MAX_TIME).contains(&t)),
                "text" | "markdown" | "list" => {
                    value.as_u64().is_some_and(|n| n <= MAX_INPUT as u64)
                }
                "choice" if field["multiple"] == true => value.as_u64().is_some_and(|n| n <= 1024),
                _ => false,
            };
            if !ok {
                return Err(invalid());
            }
        }
    }
    if let (Some(min), Some(max)) = (field["min"].as_f64(), field["max"].as_f64())
        && min > max
    {
        return Err(invalid());
    }
    match ty {
        "bool" | "number" | "text" | "markdown" | "time" | "role" => (),
        "user" if !signal => (),
        "ref" if !signal => {
            let valid = |v: &Value| {
                v.as_str()
                    .is_some_and(|s| named(&def["collections"], s).is_some())
            };
            if !valid(&field["ref"])
                && !field["ref"]
                    .as_array()
                    .is_some_and(|a| (1..=64).contains(&a.len()) && a.iter().all(valid))
            {
                return Err(ApiError::invalid("Unknown reference collection.", name));
            }
        }
        "choice" => {
            let choices = entries(field, "choices", 1024)?;
            let mut seen = HashSet::new();
            if choices.is_empty()
                || choices.iter().any(|v| {
                    !v.as_str().is_some_and(|s| {
                        !s.is_empty() && s.chars().count() <= 256 && seen.insert(s)
                    })
                })
                || field.get("multiple").is_some_and(|v| !v.is_boolean())
            {
                return Err(invalid());
            }
        }
        "list" => check_field(def, &field["of"], name, signal, depth + 1)?,
        "object" => schema(def, &field["fields"], signal, depth + 1)?,
        "doc" if !signal && documents::supported(&field["doc"]) => (),
        _ => return Err(ApiError::invalid("Unsupported field type.", name)),
    }
    if let Some(value) = field.get("default") {
        if depth != 0
            || !(value.is_string() || value.is_number() || value.is_boolean())
            || matches!(ty, "user" | "ref" | "doc")
        {
            return Err(ApiError::invalid(
                "Expected a top-level scalar default.",
                name,
            ));
        }
        clean(def, field, value, depth, name, true)?;
    }
    Ok(())
}

pub(super) fn upgrade(old: &Value, new: &Value) -> Result<()> {
    for before in old.as_array().into_iter().flatten() {
        let name = before["name"].as_str().unwrap_or_default();
        let after = named(new, name)
            .ok_or_else(|| ApiError::invalid("Retire the field instead of removing it.", name))?;
        compatible(before, after, name)?;
    }
    for after in new.as_array().into_iter().flatten() {
        let name = after["name"].as_str().unwrap_or_default();
        if after["required"] == true
            && after.get("default").is_none()
            && named(old, name).is_none_or(|before| before["required"] != true)
        {
            return Err(ApiError::invalid(
                "A new required field needs a default.",
                name,
            ));
        }
    }
    Ok(())
}

fn compatible(before: &Value, after: &Value, name: &str) -> Result<()> {
    let max = |field: &Value| field["max"].as_f64().unwrap_or(f64::INFINITY);
    let min = |field: &Value| field["min"].as_f64().unwrap_or(f64::NEG_INFINITY);
    let size = |field: &Value| field["doc"]["max_kib"].as_u64().unwrap_or(u64::MAX);
    if before["type"] != after["type"]
        || before["ref"] != after["ref"]
        || before["doc"]["kind"] != after["doc"]["kind"]
        || size(after) < size(before)
        || (before["multiple"] == true) != (after["multiple"] == true)
        || before.get("default") != after.get("default")
        || max(after) < max(before)
        || min(after) > min(before)
        || before["choices"].as_array().is_some_and(|old| {
            old.iter().any(|choice| {
                !after["choices"]
                    .as_array()
                    .is_some_and(|new| new.contains(choice))
            })
        })
    {
        return Err(ApiError::invalid(
            "Keep the existing field compatible with stored values.",
            name,
        ));
    }
    match before["type"].as_str() {
        Some("object") => upgrade(&before["fields"], &after["fields"]),
        Some("list") => compatible(&before["of"], &after["of"], name),
        _ => Ok(()),
    }
}
