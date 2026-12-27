//! Translate the three room registers to a common representation. A channel
//! keeps its original position until its first explicit layout update.
use super::*;
use rchat_p2p_native::core::acl::summary::{CATEGORIES_MAX, SEPARATORS_MAX};
use rchat_place::layout::{CATEGORY_STYLES, SEPARATOR_STYLES, validate_label};

type Entries = BTreeMap<String, Value>;

#[derive(Default, PartialEq)]
pub(super) struct Layout {
    pub categories: Entries,
    pub separators: Entries,
    pub channels: Entries,
}

#[derive(Debug, PartialEq)]
pub(super) struct Change {
    pub kind: &'static str,
    pub body: Value,
}

fn id(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid(kind: &str, body: &Value) -> bool {
    let Some(row) = body.as_object() else {
        return false;
    };
    let field = if kind == "chcat" { "ch" } else { "id" };
    if !body[field].as_str().is_some_and(id) {
        return false;
    }
    if body["gone"] == true {
        return kind != "chcat" && row.len() == 2;
    }
    if body["pos"].as_u64().is_none_or(|n| n > i32::MAX as u64) {
        return false;
    }
    let parent = || {
        row.get("cat")
            .is_some_and(|v| v.is_null() || v.as_str().is_some_and(id))
    };
    match kind {
        "category" => {
            row.len() == 4
                && body["style"]
                    .as_str()
                    .is_some_and(|style| CATEGORY_STYLES.contains(&style))
                && body["name"].as_str().is_some_and(|name| {
                    !name.is_empty()
                        && name.trim() == name
                        && name.chars().count() <= api::NAME_MAX
                        && !name.chars().any(api::names::hidden_char)
                })
        }
        "chsep" => {
            row.len() == 5
                && parent()
                && body["style"]
                    .as_str()
                    .is_some_and(|style| SEPARATOR_STYLES.contains(&style))
                && body["label"].as_str().is_some_and(|label| {
                    label.trim() == label
                        && validate_label(label).is_ok()
                        && !label.chars().any(api::names::hidden_char)
                })
        }
        "chcat" => {
            row.len() == 4
                && parent()
                && body["sync"]
                    .as_bool()
                    .is_some_and(|sync| !sync || body["cat"].is_string())
        }
        _ => false,
    }
}

impl Change {
    pub fn incoming(event: &Event) -> Result<Self, ApiError> {
        let kind = match event.field("t") {
            "category" => "category",
            "chsep" => "chsep",
            "chcat" => "chcat",
            _ => return Err(invalid()),
        };
        let body = &event.value["c"];
        if !valid(kind, body) {
            return Err(invalid());
        }
        Ok(Self {
            kind,
            body: body.clone(),
        })
    }
}

impl Layout {
    pub fn validate(&self) -> Result<(), ApiError> {
        if self.categories.len() > CATEGORIES_MAX || self.separators.len() > SEPARATORS_MAX {
            return Err(unsupported());
        }
        for (kind, entries) in [
            ("category", &self.categories),
            ("chcat", &self.channels),
            ("chsep", &self.separators),
        ] {
            for v in entries.values() {
                if !valid(kind, v)
                    || v["gone"] == true
                    || v["cat"]
                        .as_str()
                        .is_some_and(|cat| !self.categories.contains_key(cat))
                {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }

    fn from_summary(sum: &Value) -> Result<Self, ApiError> {
        let mut out = Self::default();
        for (key, target) in [
            ("categories", &mut out.categories),
            ("separators", &mut out.separators),
        ] {
            for (id, row) in sum[key].as_object().ok_or_else(invalid)? {
                let mut body = row.as_object().ok_or_else(invalid)?.clone();
                body.insert("id".into(), json!(id));
                target.insert(id.clone(), Value::Object(body));
            }
        }
        let placements = sum["chcats"].as_object().ok_or_else(invalid)?;
        for (id, chan) in sum["channels"].as_object().ok_or_else(invalid)? {
            if chan["gone"] == true {
                continue;
            }
            let row = if let Some(c) = placements.get(id) {
                // The room keeps extension fields in "extra". Store the
                // interleaved list position there, separate from permissions.
                if c["extra"].as_object().is_none_or(|v| v.len() != 1) {
                    return Err(invalid());
                }
                json!({"ch":id,"cat":c["cat"],"sync":c["sync"],"pos":c["extra"]["pos"]})
            } else {
                json!({"ch":id,"cat":null,"sync":false,"pos":chan["pos"]})
            };
            out.channels.insert(id.clone(), row);
        }
        out.validate()?;
        Ok(out)
    }

    pub async fn signed(tx: &mut AnyConnection, room: &Room) -> Result<Self, ApiError> {
        let replay = replica(tx, &room.id, None).await?;
        let owner = room.owner.clone();
        work(move || {
            let sum = replay.restore()?.fresh_summary();
            if sum["rules"] != engine::RULES || sum["owners"] != json!([owner]) {
                return Err(invalid());
            }
            Self::from_summary(&sum)
        })
        .await
    }

    pub fn changes(&self, before: &Self) -> Result<Vec<Change>, ApiError> {
        // Channel lifetime belongs to the channel register. This module
        // must never attach an absent channel or recreate a deleted one.
        if self.channels.keys().ne(before.channels.keys()) {
            return Err(invalid());
        }
        let mut out = Vec::new();
        for (kind, latest, old) in [
            ("category", &self.categories, &before.categories),
            ("chcat", &self.channels, &before.channels),
            ("chsep", &self.separators, &before.separators),
        ] {
            for (id, body) in latest {
                if old.get(id) != Some(body) {
                    out.push(Change {
                        kind,
                        body: body.clone(),
                    });
                }
            }
        }
        // Every moved channel and separator must point at its replacement
        // before the old category is removed, even across push boundaries.
        for (kind, latest, old) in [
            ("chsep", &self.separators, &before.separators),
            ("category", &self.categories, &before.categories),
        ] {
            for id in old.keys().filter(|id| !latest.contains_key(*id)) {
                out.push(Change {
                    kind,
                    body: json!({"id":id,"gone":true}),
                });
            }
        }
        Ok(out)
    }
}
