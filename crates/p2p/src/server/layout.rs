//! Changes to the channel list. Re-read the affected registers for every queued
//! change and keep fields introduced by newer readers.
use super::{
    command::{Write, known_channel},
    emit::{extra, separator},
};
use crate::{
    acl::{
        js::{self, Content},
        summary::{CATEGORIES_MAX, SEPARATORS_MAX},
    },
    proto::{
        bytes::trim,
        canonical::{MAX_SAFE, int_of},
    },
};
use rchat_place::layout::{merge, validate_label};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    name_max: usize,
    categories: Content,
    separators: Content,
    channels: Content,
    placements: Content,
    #[serde(default)]
    manager: bool,
}

#[derive(Deserialize, Copy, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Category,
    Channel,
    Separator,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Change {
    CreateCategory {
        id: String,
        name: String,
    },
    EditCategory {
        id: String,
        patch: Value,
    },
    DeleteCategory {
        id: String,
    },
    CreateSeparator {
        id: String,
        label: String,
        style: String,
        cat: Option<String>,
    },
    EditSeparator {
        id: String,
        patch: Value,
    },
    DeleteSeparator {
        id: String,
    },
    Place {
        ch: String,
        cat: Option<String>,
    },
    Move {
        kind: Kind,
        key: String,
        category: Option<String>,
        index: i64,
    },
}

#[derive(Serialize, Debug, PartialEq)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(rename_all = "camelCase")]
pub enum Refusal {
    Category,
    Separator,
    Channel,
    Item,
    TooManyCategories,
    TooManySeparators,
    Label,
    Manager,
    Position,
}

fn position(v: &Value) -> i64 {
    int_of(&v["pos"]).unwrap_or(0)
}
fn label(raw: &str) -> Result<Value, Refusal> {
    let text = trim(raw);
    validate_label(text).map_err(|_| Refusal::Label)?;
    Ok(text.into())
}
fn write(kind: &'static str, body: Value) -> Write {
    Write { kind, body }
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Row<'a> {
    kind: Kind,
    id: &'a str,
    pos: i64,
}

/// Insert without renumbering when there is room. Shift from the far end first,
/// so an interrupted set of writes keeps the neighbours in their original order.
fn insert<'a>(mut rest: Vec<Row<'a>>, mut moving: Row<'a>, index: i64) -> Vec<Row<'a>> {
    let at = index.clamp(0, rest.len() as i64) as usize;
    let above = rest[..at].last().map(|r| r.pos);
    let below = rest.get(at).map(|r| r.pos);
    if above.is_some_and(|p| moving.pos <= p) || below.is_some_and(|p| moving.pos >= p) {
        moving.pos = above.map_or_else(|| below.map_or(0, |p| p - 1), |p| p + 1);
    }
    let mut pos = moving.pos;
    let mut changes = vec![];
    for row in &rest[at..] {
        if row.pos > pos {
            break;
        }
        pos += 1;
        changes.push(Row { pos, ..*row });
    }
    if pos > MAX_SAFE || moving.pos < -MAX_SAFE {
        rest.insert(at, moving);
        for (i, row) in rest.iter_mut().enumerate() {
            row.pos = i as i64;
        }
        return rest;
    }
    changes.reverse();
    changes.push(moving);
    changes
}

impl Layout {
    fn name(&self, text: &str) -> Value {
        trim(text)
            .chars()
            .take(self.name_max)
            .collect::<String>()
            .into()
    }
    fn category(&self, id: &str) -> Result<&Value, Refusal> {
        self.categories.get(id).ok_or(Refusal::Category)
    }
    fn sep(&self, id: &str) -> Result<&Value, Refusal> {
        self.separators.get(id).ok_or(Refusal::Separator)
    }
    fn check(&self, cat: Option<&str>) -> Result<(), Refusal> {
        if let Some(id) = cat {
            self.category(id)?;
        }
        Ok(())
    }
    fn channel(&self, ch: &str) -> Result<&Content, Refusal> {
        self.channels
            .get(ch)
            .filter(|v| v["gone"] != true)
            .and_then(Value::as_object)
            .ok_or(Refusal::Channel)
    }
    fn end(&self) -> Result<i64, Refusal> {
        let last = self
            .channels
            .values()
            .chain(self.separators.values())
            .map(position)
            .fold(-1, i64::max);
        (last < MAX_SAFE)
            .then_some(last + 1)
            .ok_or(Refusal::Position)
    }
    fn placement(&self, ch: &str, cat: Option<&str>) -> Write {
        let mut body = self.placements.get(ch).map_or_else(|| json!({}), extra);
        body["ch"] = ch.into();
        body["cat"] = json!(cat);
        body["sync"] = false.into();
        write("chcat", body)
    }
    fn home<'a>(&self, cat: &'a Value) -> Option<&'a str> {
        cat.as_str().filter(|s| self.categories.contains_key(*s))
    }
    fn rows(&self, kind: Kind, cat: Option<&str>) -> Vec<Row<'_>> {
        let mut rows = match kind {
            Kind::Category => self
                .categories
                .iter()
                .map(|(id, v)| Row {
                    kind,
                    id,
                    pos: position(v),
                })
                .collect::<Vec<_>>(),
            _ => self
                .channels
                .iter()
                .filter(|(id, _)| {
                    self.placements.get(*id).and_then(|p| self.home(&p["cat"])) == cat
                })
                .map(|(id, v)| Row {
                    kind: Kind::Channel,
                    id,
                    pos: position(v),
                })
                .collect(),
        };
        let by_pos = |a: &Row<'_>, b: &Row<'_>| a.pos.cmp(&b.pos).then_with(|| js::cmp(a.id, b.id));
        rows.sort_by(by_pos);
        if kind == Kind::Category {
            return rows;
        }
        let mut lines = self
            .separators
            .iter()
            .filter(|(_, v)| self.home(&v["cat"]) == cat)
            .map(|(id, v)| Row {
                kind: Kind::Separator,
                id,
                pos: position(v),
            })
            .collect::<Vec<_>>();
        lines.sort_by(by_pos);
        let lines = lines
            .into_iter()
            .map(|s| (rows.partition_point(|c| c.pos <= s.pos) as i64, s))
            .collect::<Vec<_>>();
        merge(rows, lines)
    }
    fn move_item(
        &self,
        kind: Kind,
        key: &str,
        cat: Option<&str>,
        index: i64,
    ) -> Result<Vec<Write>, Refusal> {
        if !self.manager {
            return Err(Refusal::Manager);
        }
        self.check(cat)?;
        let source = match kind {
            Kind::Category => &self.categories,
            Kind::Channel => &self.channels,
            Kind::Separator => &self.separators,
        };
        let current = source.get(key).ok_or(Refusal::Item)?;
        let moving = Row {
            kind,
            id: key,
            pos: position(current),
        };
        let mut rest = self.rows(kind, cat);
        rest.retain(|r| r.kind != kind || r.id != key);
        let mut changes = vec![];
        for row in insert(rest, moving, index) {
            let id = row.id;
            let pos = row.pos;
            let moved = row.kind == kind && id == key;
            match row.kind {
                Kind::Category => {
                    let c = self.category(id)?;
                    if position(c) != pos {
                        let mut body = extra(c);
                        body["id"] = id.into();
                        body["name"] = c["name"].clone();
                        body["pos"] = pos.into();
                        if let Some(style) = c.get("style") {
                            body["style"] = style.clone();
                        }
                        changes.push(write("category", body));
                    }
                }
                Kind::Separator => {
                    let s = self.sep(id)?;
                    let next = if moved { cat } else { s["cat"].as_str() };
                    if position(s) != pos || s["cat"].as_str() != next {
                        let mut body = separator(id, s);
                        body["pos"] = pos.into();
                        body["cat"] = json!(next);
                        changes.push(write("chsep", body));
                    }
                }
                Kind::Channel => {
                    let ch = self.channel(id)?;
                    if ch.get("pos").and_then(int_of) != Some(pos) {
                        let mut body = known_channel(ch);
                        body.insert("id".into(), id.into());
                        body.insert("pos".into(), pos.into());
                        changes.push(write("channel", body.into()));
                    }
                    if moved && self.placements.get(id).and_then(|p| p["cat"].as_str()) != cat {
                        changes.push(self.placement(id, cat));
                    }
                }
            }
        }
        Ok(changes)
    }
    pub fn resolve(&self, change: Change) -> Result<Vec<Write>, Refusal> {
        use Change::*;
        let one = match change {
            CreateCategory { id, name } => {
                if self.categories.len() >= CATEGORIES_MAX {
                    return Err(Refusal::TooManyCategories);
                }
                let last = self.categories.values().map(position).fold(-1, i64::max);
                if last >= MAX_SAFE {
                    return Err(Refusal::Position);
                }
                write(
                    "category",
                    json!({"id":id,"name":self.name(&name),"pos":last+1}),
                )
            }
            EditCategory { id, patch } => {
                let c = self.category(&id)?;
                let mut body = extra(c);
                if patch.get("style").is_some()
                    && let Some(fields) = body.as_object_mut()
                {
                    fields.remove("style");
                }
                body["id"] = id.into();
                body["name"] = patch["name"]
                    .as_str()
                    .map_or_else(|| c["name"].clone(), |s| self.name(s));
                body["pos"] = patch.get("pos").unwrap_or(&c["pos"]).clone();
                if let Some(style) = patch
                    .get("style")
                    .or_else(|| c.get("style"))
                    .and_then(Value::as_str)
                    .filter(|s| *s != "default")
                {
                    body["style"] = style.into();
                }
                write("category", body)
            }
            DeleteCategory { id } => {
                let c = self.category(&id)?;
                let mut body = extra(c);
                body["id"] = id.into();
                body["name"] = c["name"].clone();
                body["pos"] = c["pos"].clone();
                body["gone"] = true.into();
                write("category", body)
            }
            CreateSeparator {
                id,
                label: raw,
                style,
                cat,
            } => {
                if self.separators.len() >= SEPARATORS_MAX {
                    return Err(Refusal::TooManySeparators);
                }
                self.check(cat.as_deref())?;
                write(
                    "chsep",
                    json!({"id":id,"label":label(&raw)?,"style":style,"cat":cat,"pos":self.end()?}),
                )
            }
            EditSeparator { id, patch } => {
                let mut body = separator(&id, self.sep(&id)?);
                if let Some(cat) = patch.get("cat") {
                    self.check(cat.as_str())?;
                    body["cat"] = cat.clone();
                    if patch.get("pos").is_none() {
                        body["pos"] = self.end()?.into();
                    }
                }
                if let Some(raw) = patch["label"].as_str() {
                    body["label"] = label(raw)?;
                }
                for key in ["style", "pos"] {
                    if let Some(v) = patch.get(key) {
                        body[key] = v.clone();
                    }
                }
                write("chsep", body)
            }
            DeleteSeparator { id } => {
                let mut body = separator(&id, self.sep(&id)?);
                body["gone"] = true.into();
                write("chsep", body)
            }
            Place { ch, cat } => {
                self.channel(&ch)?;
                self.check(cat.as_deref())?;
                self.placement(&ch, cat.as_deref())
            }
            Move {
                kind,
                key,
                category,
                index,
            } => return self.move_item(kind, &key, category.as_deref(), index),
        };
        Ok(vec![one])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout() -> Layout {
        serde_json::from_value(json!({"nameMax":5,"manager":true,
            "categories":{"a":{"name":"Alpha","pos":0,"extra":{"style":"new","other":1}},"b":{"name":"Beta","pos":1}},
            "separators":{"s":{"label":"Break","pos":1,"cat":"a","extra":{"style":"future"}}},
            "channels":{"x":{"name":"One","pos":1,"kind":"voice","userLimit":4},"y":{"name":"Two","pos":2,"kind":"text","disappear_seconds":300}},
            "placements":{"x":{"cat":"a","sync":true},"y":{"cat":"a","sync":true,"extra":{"new":true}}}
        })).unwrap()
    }
    fn command(layout: &Layout, v: Value) -> Result<Vec<Write>, Refusal> {
        layout.resolve(serde_json::from_value(v).unwrap())
    }
    #[test]
    fn edits_keep_unknowns_until_an_explicit_style_replaces_them() {
        let l = layout();
        let edits = command(
            &l,
            json!({"op":"editCategory","id":"a","patch":{"name":" Forest "}}),
        )
        .unwrap();
        assert_eq!(
            edits[0].body,
            json!({"name":"Fores","id":"a","pos":0,"style":"new","other":1})
        );
        let edits = command(
            &l,
            json!({"op":"editCategory","id":"a","patch":{"style":"default"}}),
        )
        .unwrap();
        assert_eq!(
            edits[0].body,
            json!({"name":"Alpha","id":"a","pos":0,"other":1})
        );
        let edits = command(
            &l,
            json!({"op":"editSeparator","id":"s","patch":{"cat":null}}),
        )
        .unwrap();
        assert_eq!(
            edits[0].body,
            json!({"label":"Break","id":"s","pos":3,"style":"future","cat":null})
        );
        let req = json!({"op":"editSeparator","id":"s","patch":{"label":"a\nb"}});
        assert_eq!(command(&l, req).unwrap_err(), Refusal::Label);
    }
    #[test]
    fn moving_preserves_sync_within_a_category_and_detaches_across_categories() {
        let l = layout();
        assert_eq!(
            l.rows(Kind::Channel, Some("a"))
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            ["x", "s", "y"]
        );
        let mut req = json!({"op":"move","kind":"channel","key":"y","category":"a","index":0});
        let edits = command(&l, req.clone()).unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].body,
            json!({"id":"y","name":"Two","pos":0,"kind":"text"})
        );
        req["category"] = "b".into();
        let edits = command(&l, req.clone()).unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0].body,
            json!({"ch":"y","cat":"b","sync":false,"new":true})
        );
        req["category"] = "gone".into();
        assert_eq!(command(&l, req).unwrap_err(), Refusal::Category);
    }
    #[test]
    fn shifts_in_reverse_and_recovers_from_the_safe_integer_boundary() {
        let row = |id, pos| Row {
            kind: Kind::Channel,
            id,
            pos,
        };
        assert_eq!(
            insert(vec![row("a", 1), row("b", 2), row("c", 3)], row("d", 4), 1),
            [row("c", 4), row("b", 3), row("d", 2)]
        );
        assert_eq!(
            insert(vec![row("a", MAX_SAFE)], row("b", 0), 1),
            [row("a", 0), row("b", 1)]
        );
    }
}
