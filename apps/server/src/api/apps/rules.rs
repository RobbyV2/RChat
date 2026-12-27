//! The gate supplies an authenticated, non-guest member. Definitions are checked
//! at install and upgrade. Every row is still checked against its own rules,
//! including on the paths that only return a subset of its fields.
use super::{Actor, ApiError};
use crate::api::access::not_found;
use axum::http::StatusCode;
use serde_json::Value;
use std::collections::HashSet;

mod definition;
mod documents;
mod expression;
mod fields;
mod operations;
mod plugin;
#[cfg(test)]
mod tests;
mod views;

use expression::{GrantScope, Scope};

type Result<T> = std::result::Result<T, ApiError>;

pub(super) fn validate(def: &Value) -> Result<()> {
    definition::validate(def)
}

pub(super) fn privilege(def: &Value, name: &str) -> bool {
    named(&def["privileges"], name).is_some_and(definition::direct_privilege)
}

pub(super) fn upgrade(old: &Value, new: &Value) -> Result<()> {
    validate(old)?;
    validate(new)?;
    definition::upgrade(old, new)
}

fn refused() -> ApiError {
    ApiError::app(StatusCode::FORBIDDEN, "Refused by the app.")
}

fn named<'a>(items: &'a Value, name: &str) -> Option<&'a Value> {
    items.as_array()?.iter().find(|item| item["name"] == name)
}

fn collection<'a>(def: &'a Value, name: &str) -> Result<&'a Value> {
    named(&def["collections"], name).ok_or_else(not_found)
}

fn entries<'a>(value: &'a Value, key: &str, cap: usize) -> Result<&'a [Value]> {
    match value.get(key) {
        None => Ok(&[]),
        Some(Value::Array(items)) if items.len() <= cap => Ok(items),
        _ => Err(ApiError::invalid(
            "Expected a list within the size limit.",
            key,
        )),
    }
}

fn targets<'a>(group: &'a Value, coll: &'a Value, mask: bool) -> Result<Vec<&'a str>> {
    if mask && group["fields"] == "*" {
        let mut all = vec!["author"];
        for field in entries(coll, "fields", 128)? {
            all.push(field["name"].as_str().ok_or_else(refused)?);
        }
        return Ok(all);
    }
    let fields = entries(group, "fields", 129)?;
    if fields.is_empty() {
        return Err(ApiError::invalid("Select at least one field.", "fields"));
    }
    fields
        .iter()
        .map(|value| {
            value
                .as_str()
                .filter(|name| {
                    (mask && *name == "author") || named(&coll["fields"], name).is_some()
                })
                .ok_or_else(|| ApiError::invalid("Unknown field.", "fields"))
        })
        .collect()
}

impl<'a> Scope<'a> {
    fn hidden(&self) -> Result<HashSet<String>> {
        let mut hidden = HashSet::new();
        for mask in entries(self.coll, "see_fields", 128)? {
            let fields = targets(mask, self.coll, true)?;
            if !self.test(&mask["rule"], "see_fields")? {
                hidden.extend(fields.into_iter().map(str::to_owned));
            }
        }
        Ok(hidden)
    }

    fn readable(&self) -> bool {
        self.test(&self.coll["see"], "see").unwrap_or(false)
    }
}

#[cfg(test)]
pub(super) fn allowed(rule: &str, actor: &Actor, author: &str, values: &Value) -> bool {
    fields::fits(values, 1024 * 1024)
        && Scope::untyped(actor, author, values)
            .evaluate(rule)
            .unwrap_or(false)
}

pub(super) fn create(
    def: &Value,
    collection_name: &str,
    actor: &Actor,
    values: &Value,
) -> Result<Value> {
    let coll = collection(def, collection_name)?;
    let cleaned = fields::record(def, coll, values, true)?;
    let scope = Scope {
        record_grants: GrantScope::New,
        ..Scope::row(def, coll, actor, &actor.name, &cleaned)
    };
    let creation = Scope {
        record_grants: GrantScope::Disabled,
        ..scope
    };
    if !creation.test(&coll["create"], "create")? {
        return Err(refused());
    }
    let hidden = scope.hidden()?;
    if hidden.iter().any(|key| values.get(key).is_some()) {
        return Err(refused());
    }
    Ok(cleaned)
}

pub(super) fn update(
    def: &Value,
    collection_name: &str,
    actor: &Actor,
    author: &str,
    old: &Value,
    patch: &Value,
) -> Result<Value> {
    let coll = collection(def, collection_name)?;
    let stored = old;
    let old = fields::record(def, coll, old, false).map_err(|_| not_found())?;
    let before = Scope::row(def, coll, actor, author, &old);
    if !before.readable() {
        return Err(not_found());
    }
    let hidden = before.hidden()?;
    let changes = fields::changes(patch)?;
    // Check every key supplied, including nulls and guessed no-ops, before
    // returning any field-specific errors.
    if changes.keys().any(|key| hidden.contains(key.as_str())) {
        return Err(refused());
    }
    let mut merged = old.clone();
    for (key, value) in changes {
        merged[key.as_str()] = value.clone();
    }
    let mut cleaned = fields::record(def, coll, &merged, true)?;
    let after = Scope::row(def, coll, actor, author, &cleaned);
    let hidden = after.hidden()?;
    if changes.keys().any(|key| hidden.contains(key.as_str())) {
        return Err(refused());
    }
    let mut pending: HashSet<_> = changes.keys().map(String::as_str).collect();
    let scope = Scope {
        old: Some(&old),
        ..after
    };
    for group in entries(coll, "update", 128)? {
        let passes = scope.test(&group["rule"], "update")?;
        if group["fields"] == "*" {
            if passes {
                pending.clear();
            }
        } else {
            for field in targets(group, coll, false)? {
                if passes {
                    pending.remove(field);
                }
            }
        }
    }
    if !pending.is_empty() {
        return Err(refused());
    }
    // Carry through data from a newer schema on untouched keys. No field
    // supplied by this request can skip validation or enter through this path.
    let mut restored = false;
    for (key, value) in stored.as_object().into_iter().flatten() {
        if !changes.contains_key(key) && !value.is_null() && old.get(key) != Some(value) {
            cleaned[key.as_str()] = value.clone();
            restored = true;
        }
    }
    if restored {
        fields::check_size(def, coll, &cleaned)?;
    }
    Ok(cleaned)
}

pub(super) fn visible(
    def: &Value,
    collection_name: &str,
    actor: &Actor,
    author: &str,
    values: &Value,
) -> Option<Value> {
    let coll = collection(def, collection_name).ok()?;
    let mut cleaned = fields::record(def, coll, values, false).ok()?;
    let scope = Scope::row(def, coll, actor, author, &cleaned);
    if !scope.readable() {
        return None;
    }
    let hidden = scope.hidden().ok()?;
    cleaned
        .as_object_mut()?
        .retain(|key, _| !hidden.contains(key.as_str()));
    Some(cleaned)
}

pub(super) fn author_visible(
    def: &Value,
    collection_name: &str,
    actor: &Actor,
    author: &str,
    values: &Value,
) -> bool {
    let Ok(coll) = collection(def, collection_name) else {
        return false;
    };
    let Ok(cleaned) = fields::record(def, coll, values, false) else {
        return false;
    };
    let scope = Scope::row(def, coll, actor, author, &cleaned);
    scope.readable()
        && scope
            .hidden()
            .is_ok_and(|hidden| !hidden.contains("author"))
}

pub(super) fn can_delete(
    def: &Value,
    collection_name: &str,
    actor: &Actor,
    author: &str,
    values: &Value,
) -> bool {
    let Ok(coll) = collection(def, collection_name) else {
        return false;
    };
    let Ok(cleaned) = fields::record(def, coll, values, false) else {
        return false;
    };
    let scope = Scope::row(def, coll, actor, author, &cleaned);
    scope.readable()
        && scope.hidden().is_ok()
        && scope.test(&coll["delete"], "delete").unwrap_or(false)
}

// Like a signal, a pure action only sees its own explicitly declared arguments.
// User, file, document and reference fields all require a different authority.
pub(super) fn action_schema(def: &Value, action: &Value) -> Result<()> {
    let args = serde_json::json!({"fields":action["args"]});
    fields::schema(def, &args["fields"], true, 0)?;
    let scope = Scope {
        signal: true,
        ..Scope::schema(def, &args)
    };
    scope.test(&action["rule"], "actions.rule")?;
    Ok(())
}

pub(super) fn action_args(
    def: &Value,
    action: &Value,
    actor: &Actor,
    values: &Value,
) -> Result<Value> {
    let args = serde_json::json!({"fields":action["args"]});
    if !fields::fits(values, 32 * 1024) {
        return Err(ApiError::invalid(
            "Invalid or oversized action arguments.",
            "args",
        ));
    }
    let clean = fields::record(def, &args, values, true)?;
    let scope = Scope {
        signal: true,
        ..Scope::row(def, &args, actor, "", &clean)
    };
    if !scope.test(&action["rule"], "actions.rule")? {
        return Err(refused());
    }
    Ok(clean)
}

fn check_signal(
    def: &Value,
    name: &str,
    actor: &Actor,
    values: &Value,
    rule: &str,
) -> Result<Value> {
    let kind = named(&def["signals"], name).ok_or_else(not_found)?;
    let cap = kind["max_bytes"].as_u64().unwrap_or(4096).min(4096) as usize;
    if !fields::fits(values, cap) {
        return Err(ApiError::invalid("Invalid or oversized signal.", "values"));
    }
    let cleaned = fields::record(def, kind, values, true)?;
    if !fields::fits(&cleaned, cap) {
        return Err(ApiError::invalid("Signal is too large.", "values"));
    }
    let scope = Scope {
        signal: true,
        ..Scope::row(def, kind, actor, "", &cleaned)
    };
    if !scope.test(&kind[rule], rule)? {
        return Err(refused());
    }
    Ok(cleaned)
}

pub(super) fn signal(def: &Value, name: &str, actor: &Actor, values: &Value) -> Result<Value> {
    check_signal(def, name, actor, values, "send")
}

pub(super) fn receives(def: &Value, name: &str, actor: &Actor, values: &Value) -> bool {
    check_signal(def, name, actor, values, "receive").is_ok()
}
