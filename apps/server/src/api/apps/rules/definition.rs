use super::{ApiError, Result, Scope, entries, fields, named, targets, views};
use crate::api::names::{hidden_char, name_keys, names_clash, passes_for_staff};
use serde_json::Value;
use std::collections::HashSet;

fn identifier(s: &str) -> bool {
    !matches!(s, "constructor" | "prototype")
        && s.len() <= 40
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(super) fn field_name(s: &str) -> bool {
    identifier(s)
        && !matches!(
            s,
            "id" | "author"
                | "created"
                | "updated"
                | "version"
                | "me"
                | "now"
                | "record"
                | "old"
                | "it"
                | "args"
                | "route"
                | "true"
                | "false"
                | "null"
                | "in"
        )
}

pub(super) fn role_name(s: &str) -> bool {
    !matches!(s, "constructor" | "prototype")
        && s.len() <= 40
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn version(v: &Value) -> Result<[u64; 3]> {
    let invalid = || ApiError::invalid("Use a three-part release version.", "version");
    let mut parts = v
        .as_str()
        .filter(|s| s.len() <= 64)
        .ok_or_else(invalid)?
        .split('.');
    let mut out = [0; 3];
    for n in &mut out {
        let part = parts.next().ok_or_else(invalid)?;
        if part.starts_with(['+', '-']) || (part.len() > 1 && part.starts_with('0')) {
            return Err(invalid());
        }
        *n = part.parse().map_err(|_| invalid())?;
    }
    if parts.next().is_some() {
        return Err(invalid());
    }
    Ok(out)
}

fn display(value: &Value, path: &str) -> Result<()> {
    let name = value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.trim() == *s
                && s.chars().count() <= 40
                && !s.chars().any(|c| {
                    hidden_char(c) || matches!(c as u32, 0xfe00..=0xfe0f | 0xe0100..=0xe01ef)
                })
        })
        .ok_or_else(|| ApiError::invalid("Use 1 to 40 visible characters.", path))?;
    let keys = name_keys(name);
    if keys.iter().any(String::is_empty)
        || passes_for_staff(name)
        || ["support", "everyone", "here"]
            .iter()
            .any(|s| names_clash(&keys, &name_keys(s)))
        || [
            "rchat",
            "system",
            "official",
            "staff",
            "security",
            "admin",
            "administrator",
            "moderator",
        ]
        .iter()
        .any(|word| {
            let blocked = name_keys(word);
            keys.iter().any(|key| {
                key.split(|c: char| !c.is_alphanumeric())
                    .any(|s| blocked.iter().any(|v| v == s))
            })
        })
    {
        return Err(ApiError::invalid("That name is reserved.", path));
    }
    Ok(())
}

fn unique<'a>(def: &'a Value, key: &str, cap: usize) -> Result<&'a [Value]> {
    let list = entries(def, key, cap)?;
    let mut names = HashSet::new();
    for item in list {
        let name = item["name"]
            .as_str()
            .ok_or_else(|| ApiError::invalid("Missing name.", key))?;
        if !names.insert(name)
            || !(if key == "roles" {
                role_name(name)
            } else {
                identifier(name)
            })
        {
            return Err(ApiError::invalid("Invalid or repeated name.", key));
        }
    }
    Ok(list)
}

fn unsupported(field: &str) -> ApiError {
    ApiError::invalid("This app feature is not supported here.", field)
}

// An individual grant may pass on this exact privilege. There is no
// privilege inheritance or authority to pass on a different privilege.
pub(super) fn direct_privilege(item: &Value) -> bool {
    item["name"].as_str().is_some_and(identifier)
        && item.get("label").is_none_or(|v| {
            v.as_str().is_some_and(|s| {
                !s.trim().is_empty() && s.chars().count() <= 160 && !s.chars().any(hidden_char)
            })
        })
        && item
            .as_object()
            .is_some_and(|obj| obj.keys().all(|k| matches!(k.as_str(), "name" | "label")))
}

fn limits(value: &Value) -> Result<()> {
    if let Some(limits) = value.get("limits") {
        for (key, number) in limits.as_object().ok_or_else(|| unsupported("limits"))? {
            let max = match key.as_str() {
                "record_kib" => 1024,
                "records" => 100_000_000,
                "text_mib" => 1024,
                _ => return Err(unsupported("limits")),
            };
            if !number.as_u64().is_some_and(|n| (1..=max).contains(&n)) {
                return Err(ApiError::invalid("Limit out of range.", "limits"));
            }
        }
    }
    Ok(())
}

pub(super) fn validate(def: &Value) -> Result<()> {
    if !fields::fits(def, 2 * 1024 * 1024) || def["format"].as_u64() != Some(1) {
        return Err(ApiError::invalid(
            "Expected a format 1 definition up to 2 MiB.",
            "format",
        ));
    }
    if !def["id"].as_str().is_some_and(|s| {
        !matches!(s, "constructor" | "prototype")
            && (2..=40).contains(&s.len())
            && s.starts_with(|c: char| c.is_ascii_lowercase())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        return Err(ApiError::invalid("Invalid app id.", "id"));
    }
    display(&def["name"], "name")?;
    display(&def["author"]["name"], "author.name")?;
    version(&def["version"])?;
    if def.get("description").is_some_and(|v| !v.is_string()) {
        return Err(ApiError::invalid("Expected text.", "description"));
    }
    if def.get("icon").is_some_and(|v| {
        !v.as_str().is_some_and(|s| {
            views::asset(s)
                || (!s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        })
    }) {
        return Err(ApiError::invalid("Invalid icon.", "icon"));
    }
    // Reject features requiring an unavailable enforcement mechanism, even if
    // no currently declared rule happens to mention them.
    for key in ["grants", "share_links", "migrations", "settings"] {
        if !entries(def, key, 128)?.is_empty() {
            return Err(unsupported(key));
        }
    }
    super::plugin::validate(def)?;
    super::super::actions::validate(def)?;
    super::super::links::validate(def)?;
    limits(def)?;
    for privilege in unique(def, "privileges", 32)? {
        if !direct_privilege(privilege) {
            return Err(unsupported("privileges"));
        }
    }
    for role in unique(def, "roles", 32)? {
        if role.as_object().is_none_or(|obj| {
            obj.keys()
                .any(|key| !matches!(key.as_str(), "name" | "label" | "bind"))
        }) || role.get("label").is_some_and(|v| !v.is_string())
            || role.get("bind").is_some_and(|v| {
                !matches!(v.as_str(), Some("owner" | "admins" | "everyone" | "none"))
            })
        {
            return Err(ApiError::invalid("Invalid role or role binding.", "roles"));
        }
    }
    if !def["collections"].is_array() {
        return Err(ApiError::invalid("Expected collections.", "collections"));
    }
    for coll in unique(def, "collections", 64)? {
        collection(def, coll)?;
    }
    for signal in unique(def, "signals", 64)? {
        if signal.get("scope").is_some_and(|v| v != "app")
            || signal.get("to").is_some_and(|v| v != "watchers")
            || ["collection", "log", "rate_per_sec"]
                .iter()
                .any(|&key| signal.get(key).is_some())
            || signal
                .get("max_bytes")
                .is_some_and(|n| !n.as_u64().is_some_and(|n| (1..=65_536).contains(&n)))
        {
            return Err(unsupported("signals"));
        }
        fields::schema(def, &signal["fields"], true, 0)?;
        let scope = Scope {
            signal: true,
            ..Scope::schema(def, signal)
        };
        scope.test(&signal["send"], "signals.send")?;
        scope.test(&signal["receive"], "signals.receive")?;
    }
    for query in unique(def, "queries", 256)? {
        let index = query["collection"]
            .as_str()
            .and_then(|name| named(&def["collections"], name))
            .and_then(|coll| named(&coll["indexes"], query["index"].as_str()?))
            .ok_or_else(|| ApiError::invalid("Unknown query collection or index.", "queries"))?;
        let keys = entries(index, "keys", 3)?;
        if query
            .get("limit")
            .is_some_and(|v| !v.as_u64().is_some_and(|n| (1..=500).contains(&n)))
            || !entries(query, "eq", keys.len())?.is_empty()
        {
            return Err(unsupported("queries"));
        }
    }
    views::validate(def)
}

fn collection(def: &Value, coll: &Value) -> Result<()> {
    let name = coll["name"].as_str().unwrap_or("collections");
    super::super::records::storage::keep(coll)?;
    for key in ["on_create", "tree"] {
        if coll.get(key).is_some() {
            return Err(unsupported(key));
        }
    }
    if let Some(thread) = coll.get("thread")
        && (thread.as_object().is_none_or(|obj| obj.len() != 1)
            || !matches!(
                thread["reply"].as_str(),
                Some("true" | "author == me" | "me.admin" | "false")
            ))
    {
        return Err(unsupported("thread.reply"));
    }
    if entries(coll, "emits", 128)?
        .iter()
        .any(|e| e.get("action").is_none() && e.get("link").is_none())
    {
        return Err(unsupported("emits"));
    }
    limits(coll)?;
    fields::schema(def, &coll["fields"], false, 0)?;
    if coll.get("title").is_some_and(|v| {
        v.as_str()
            .and_then(|key| named(&coll["fields"], key))
            .is_none()
    }) {
        return Err(ApiError::invalid("Unknown title field.", name));
    }
    let scope = Scope::schema(def, coll);
    let creation = Scope {
        record_grants: super::GrantScope::Disabled,
        ..scope
    };
    creation.test(&coll["create"], &format!("{name}.create"))?;
    for key in ["see", "delete"] {
        scope.test(&coll[key], &format!("{name}.{key}"))?;
    }
    let mut masked = HashSet::new();
    for mask in entries(coll, "see_fields", 128)? {
        policy_group(mask, true)?;
        masked.extend(targets(mask, coll, true)?);
        scope.test(&mask["rule"], &format!("{name}.see_fields"))?;
    }
    if !coll["update"].is_array() {
        return Err(ApiError::invalid("Expected field update rules.", "update"));
    }
    let update = Scope {
        old: Some(&Value::Null),
        ..scope
    };
    for group in entries(coll, "update", 128)? {
        policy_group(group, false)?;
        if group["fields"] != "*" {
            targets(group, coll, false)?;
        }
        update.test(&group["rule"], &format!("{name}.update"))?;
    }
    for key in entries(coll, "search", 128)? {
        let Some((key, field)) = key
            .as_str()
            .and_then(|k| named(&coll["fields"], k).map(|f| (k, f)))
        else {
            return Err(ApiError::invalid("Unknown search field.", "search"));
        };
        if masked.contains(key)
            || !(matches!(field["type"].as_str(), Some("text" | "markdown"))
                || (field["type"] == "doc"
                    && matches!(field["doc"]["kind"].as_str(), Some("text" | "rich"))))
        {
            return Err(ApiError::invalid(
                "Search requires an unmasked text field.",
                "search",
            ));
        }
    }
    for index in unique(coll, "indexes", 16)? {
        let invalid = || ApiError::invalid("Invalid index key.", "indexes");
        let keys = entries(index, "keys", 3)?;
        if keys.is_empty() || index.get("unique").is_some_and(|v| !v.is_boolean()) {
            return Err(invalid());
        }
        let mut seen = HashSet::new();
        for key in keys {
            let raw = key.as_str().ok_or_else(invalid)?;
            let name = raw.strip_prefix('-').unwrap_or(raw);
            if !seen.insert(name) {
                return Err(invalid());
            }
            if matches!(name, "author" | "created" | "updated" | "id" | "version") {
                continue;
            }
            let field = named(&coll["fields"], name).ok_or_else(invalid)?;
            match field["type"].as_str() {
                Some("number" | "time" | "bool" | "user" | "ref" | "role") => (),
                Some("choice") if field["multiple"] != true => (),
                Some("text")
                    if index["unique"] != true
                        || field["max"].as_u64().is_some_and(|n| n <= 64) => {}
                _ => return Err(invalid()),
            }
        }
    }
    Ok(())
}

// Extra metadata can be ignored elsewhere. A new condition on a grant
// cannot be ignored: doing so could authorize a broader set of writes.
fn policy_group(group: &Value, mask: bool) -> Result<()> {
    let object = group.as_object().ok_or_else(|| unsupported("fields"))?;
    for (key, value) in object {
        match key.as_str() {
            "fields" | "rule" => (),
            "message" if !mask && value.is_string() => (),
            _ => return Err(unsupported("rule")),
        }
    }
    if let Some(fields) = group["fields"].as_array() {
        let mut seen = HashSet::new();
        if fields.iter().any(|v| !seen.insert(v.as_str())) {
            return Err(ApiError::invalid("Duplicate rule target.", "fields"));
        }
    }
    Ok(())
}

pub(super) fn upgrade(old: &Value, new: &Value) -> Result<()> {
    if old["id"] != new["id"] || version(&new["version"])? <= version(&old["version"])? {
        return Err(ApiError::invalid(
            "Use the same app id and a newer version.",
            "version",
        ));
    }
    for privilege in entries(old, "privileges", 32)? {
        if !super::privilege(new, privilege["name"].as_str().unwrap_or_default()) {
            return Err(ApiError::invalid(
                "Cannot remove an app privilege.",
                "privileges",
            ));
        }
    }
    let mut bindings_changed = false;
    for role in entries(old, "roles", 32)? {
        let next = named(&new["roles"], role["name"].as_str().unwrap_or_default())
            .ok_or_else(|| ApiError::invalid("Cannot remove an app role.", "roles"))?;
        bindings_changed |= role["bind"] != next["bind"];
    }
    for before in entries(old, "collections", 64)? {
        let name = before["name"].as_str().unwrap_or_default();
        let after = named(&new["collections"], name).ok_or_else(|| {
            ApiError::invalid("Retire the collection instead of removing it.", name)
        })?;
        fields::upgrade(&before["fields"], &after["fields"])?;
        super::super::migration::check_indexes(before, after)?;
        if before["prune"] != after["prune"] {
            return Err(ApiError::invalid(
                "Change retention in Storage after reviewing which records it would delete.",
                name,
            ));
        }
        // The previous definition is also a rollback target. Keep masks in
        // both directions until older rows can retain their historical masks.
        let masks = entries(before, "see_fields", 128)?;
        if masks != entries(after, "see_fields", 128)? || (bindings_changed && !masks.is_empty()) {
            return Err(ApiError::invalid("Keep existing field masks.", name));
        }
    }
    Ok(())
}
