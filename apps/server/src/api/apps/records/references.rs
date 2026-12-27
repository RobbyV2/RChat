//! Resolve client ids before rule evaluation. Check targets after the rules
//! have accepted the fields, applied defaults and normalized the record.

use super::{Actor, AnyConnection, ApiError, App, Value, ids, load};
use std::collections::HashMap;

fn invalid(name: &str) -> ApiError {
    ApiError::invalid("Choose an existing record.", name)
}

fn accepts(target: &Value, collection: &str) -> bool {
    target == collection
        || target
            .as_array()
            .is_some_and(|list| list.iter().any(|c| c == collection))
}

fn resolve_value(
    app: &App,
    actor: &Actor,
    name: &str,
    field: &Value,
    value: &mut Value,
) -> Result<(), ApiError> {
    match field["type"].as_str() {
        Some("list") => {
            for item in value.as_array_mut().into_iter().flatten() {
                resolve_value(app, actor, name, &field["of"], item)?;
            }
        }
        Some("object") => resolve(app, actor, field, value)?,
        Some("ref") if value.is_object() => {
            let reference = value.as_object().ok_or_else(|| invalid(name))?;
            let target = &field["ref"];
            let cid = value["cid"].as_str().ok_or_else(|| invalid(name))?;
            let collection = match reference.get("coll") {
                Some(coll) => coll.as_str(),
                // A one-element list is as unambiguous as a single name.
                None => match target.as_array().map(Vec::as_slice) {
                    Some([only]) => only.as_str(),
                    _ => target.as_str(),
                },
            }
            .ok_or_else(|| invalid(name))?;
            if !accepts(target, collection)
                || reference
                    .keys()
                    .any(|k| !matches!(k.as_str(), "cid" | "coll"))
            {
                return Err(invalid(name));
            }
            *value = Value::String(
                ids::make(app, actor, collection, Some(cid)).map_err(|_| invalid(name))?,
            );
        }
        Some("ref") => {
            if let Some(id) = value.as_str().filter(|id| id.starts_with("cid:")) {
                *value = Value::String(
                    ids::resolve(app, actor, id)
                        .map_err(|_| invalid(name))?
                        .into_owned(),
                );
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn resolve(
    app: &App,
    actor: &Actor,
    schema: &Value,
    values: &mut Value,
) -> Result<(), ApiError> {
    for field in schema["fields"].as_array().into_iter().flatten() {
        if let Some(name) = field["name"].as_str()
            && let Some(value) = values.get_mut(name)
        {
            resolve_value(app, actor, name, field, value)?;
        }
    }
    Ok(())
}

struct Target<'a> {
    name: &'a str,
    value: &'a str,
    collections: &'a Value,
}

fn collect<'a>(
    targets: &mut Vec<Target<'a>>,
    actor: &Actor,
    name: &'a str,
    field: &'a Value,
    value: &'a Value,
) -> Result<(), ApiError> {
    if value.is_null() {
        return Ok(());
    }
    match field["type"].as_str() {
        Some("list") => {
            for item in value.as_array().into_iter().flatten() {
                collect(targets, actor, name, &field["of"], item)?;
            }
        }
        Some("object") => {
            for sub in field["fields"].as_array().into_iter().flatten() {
                if let Some(key) = sub["name"].as_str() {
                    collect(targets, actor, name, sub, &value[key])?;
                }
            }
        }
        // app_member_in checked this actor's effective Joined gate under the
        // server lock. The actor carries no permission to enumerate other
        // members, so never probe membership for a caller-supplied name.
        Some("user") if value != actor.name.as_str() => {
            return Err(ApiError::invalid("Choose your own account.", name));
        }
        Some("ref") => targets.push(Target {
            name,
            value: value.as_str().ok_or_else(|| invalid(name))?,
            collections: &field["ref"],
        }),
        _ => {}
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Checks {
    lookups: usize,
}

impl Checks {
    pub(super) async fn validate(
        &mut self,
        conn: &mut AnyConnection,
        app: &App,
        actor: &Actor,
        coll: &Value,
        cleaned: &Value,
        edit: Option<(&Value, &Value)>,
    ) -> Result<(), ApiError> {
        let mut targets = Vec::new();
        for field in coll["fields"].as_array().into_iter().flatten() {
            let Some(name) = field["name"].as_str() else {
                continue;
            };
            // Do not reveal a hidden, untouched field by requiring the editor to
            // see its target. Newly materialized defaults still need validation.
            if let Some((old, patch)) = edit
                && old.get(name).is_some()
                && patch.get(name).is_none()
            {
                continue;
            }
            collect(&mut targets, actor, name, field, &cleaned[name])?;
        }
        // Visibility may change between operations in this batch.
        let mut records = HashMap::<&str, String>::new();
        for Target {
            name,
            value,
            collections,
        } in targets
        {
            if let Some(target) = records.get(value) {
                if !accepts(collections, target) {
                    return Err(invalid(name));
                }
                continue;
            }
            self.charge()?;
            let row = load(conn, app, value).await?.ok_or_else(|| invalid(name))?;
            if !accepts(collections, &row.collection) || row.visible_values(app, actor).is_none() {
                return Err(invalid(name));
            }
            records.insert(value, row.collection);
        }
        Ok(())
    }

    fn charge(&mut self) -> Result<(), ApiError> {
        self.lookups += 1;
        if self.lookups > 2_000 {
            return Err(ApiError::invalid(
                "Too many references in this batch.",
                "writes",
            ));
        }
        Ok(())
    }
}
