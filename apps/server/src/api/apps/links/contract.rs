//! A name identifies exactly one principal per installation. Both definitions
//! bound each route. Never copy ids, member references or unexamined subtrees.
use super::{ApiError, App, AppLinkRoute, Value};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Contract {
    pub name: String,
    pub sends: Vec<SendFields>,
    pub accepts: Vec<AcceptFields>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendFields {
    pub collection: String,
    pub fields: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AcceptFields {
    pub collection: String,
    pub into: String,
    pub fields: Vec<String>,
}

pub(super) const MAX_LINKS: usize = 8;
const MAX_ROUTES: usize = 8;

fn invalid() -> ApiError {
    ApiError::invalid(
        "Check link names, collections and the allowed fields.",
        "links",
    )
}

pub(super) fn identifier(name: &str) -> bool {
    !matches!(name, "constructor" | "prototype")
        && name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(super) fn named<'a>(list: &'a Value, name: &str) -> Option<&'a Value> {
    list.as_array()?.iter().find(|v| v["name"] == name)
}

fn check_fields(def: &Value, collection: &str, fields: &[String]) -> Result<(), ApiError> {
    let coll = named(&def["collections"], collection).ok_or_else(invalid)?;
    let mut distinct = HashSet::new();
    if !(1..=32).contains(&fields.len())
        || fields.iter().any(|key| {
            !distinct.insert(key)
                || !matches!(
                    named(&coll["fields"], key).and_then(|f| f["type"].as_str()),
                    Some("text" | "markdown" | "choice" | "number" | "time" | "bool")
                )
        })
    {
        return Err(invalid());
    }
    Ok(())
}

fn events<'a>(coll: &'a Value, name: &'a str) -> impl Iterator<Item = &'a str> {
    coll["emits"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(move |e| e["link"] == name)
        .flat_map(|e| e["on"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
}

pub(super) fn emits(def: &Value, collection: &str, name: &str, event: &str) -> bool {
    named(&def["collections"], collection)
        .is_some_and(|coll| events(coll, name).any(|on| on == event))
}

pub(super) fn validate(def: &Value) -> Result<(), ApiError> {
    let contracts: Vec<Contract> = match def.get("links") {
        Some(links) => serde_json::from_value(links.clone()).map_err(|_| invalid())?,
        None => vec![],
    };
    let mut names = HashSet::new();
    for item in &contracts {
        if contracts.len() > MAX_LINKS
            || !identifier(&item.name)
            || !names.insert(&item.name)
            || !(1..=MAX_ROUTES).contains(&(item.sends.len() + item.accepts.len()))
        {
            return Err(invalid());
        }
        let mut seen = HashSet::new();
        for sent in &item.sends {
            if !seen.insert(&sent.collection) {
                return Err(invalid());
            }
            check_fields(def, &sent.collection, &sent.fields)?;
        }
        seen.clear();
        for accepted in &item.accepts {
            if !identifier(&accepted.collection) || !seen.insert(&accepted.collection) {
                return Err(invalid());
            }
            check_fields(def, &accepted.into, &accepted.fields)?;
        }
    }
    for coll in def["collections"].as_array().into_iter().flatten() {
        let mut seen = HashSet::new();
        for emit in coll["emits"].as_array().into_iter().flatten() {
            if emit.get("link").is_none() && emit.get("action").is_some() {
                continue;
            }
            let name = emit["link"].as_str().ok_or_else(invalid)?;
            let on = emit["on"].as_array().ok_or_else(invalid)?;
            if emit.as_object().is_none_or(|e| e.len() != 2)
                || !(1..=2).contains(&on.len())
                || on.iter().any(|event| {
                    !matches!(event.as_str(), Some("create" | "update"))
                        || !seen.insert((name, event.as_str()))
                })
                || !contracts
                    .iter()
                    .any(|c| c.name == name && c.sends.iter().any(|s| coll["name"] == s.collection))
            {
                return Err(ApiError::invalid(
                    "Choose a declared link and write event.",
                    "emits",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn get(app: &App, name: &str) -> Option<Contract> {
    serde_json::from_value(named(&app.definition["links"], name)?.clone()).ok()
}

pub(super) fn routes(from: &App, to: &App, name: &str) -> Vec<AppLinkRoute> {
    let (Some(sender), Some(receiver)) = (get(from, name), get(to, name)) else {
        return Vec::new();
    };
    sender
        .sends
        .into_iter()
        .filter_map(|sent| {
            let accept = receiver
                .accepts
                .iter()
                .find(|a| a.collection == sent.collection)?;
            let source = named(&from.definition["collections"], &sent.collection)?;
            let target = named(&to.definition["collections"], &accept.into)?;
            events(source, name).next()?;
            let fields: Vec<_> = sent
                .fields
                .into_iter()
                .filter(|key| {
                    accept.fields.contains(key)
                        && named(&source["fields"], key)
                            .zip(named(&target["fields"], key))
                            .is_some_and(|(a, b)| {
                                a["type"] == b["type"] && a["multiple"] == b["multiple"]
                            })
                })
                .collect();
            if fields.is_empty() {
                return None;
            }
            Some(AppLinkRoute {
                collection: sent.collection,
                fields,
                into: accept.into.clone(),
                see: source["see"].as_str()?.to_owned(),
                readers: target["see"].as_str()?.to_owned(),
                records: None,
                members: None,
            })
        })
        .collect()
}
