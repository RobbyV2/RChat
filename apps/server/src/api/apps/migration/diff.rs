//! Report validated schema identifiers and fixed property names only. Labels,
//! literals, code, user-supplied JSON keys and rule bodies never become paths.

use super::{Value, items, name, named, policy};
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Diff {
    pub changes: BTreeSet<String>,
    pub risks: BTreeSet<String>,
    pub defaults: BTreeSet<String>,
    pub new_indexes: usize,
}

fn names<'a>(old: &'a Value, new: &'a Value, key: &str) -> BTreeSet<&'a str> {
    items(old, key)
        .iter()
        .chain(items(new, key))
        .map(name)
        .collect()
}

// An argument label changes presentation, including on a nested input.
// Defaults, bounds and other schema changes can change a rule's outcome.
fn same_inputs(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(old), Value::Object(new)) => {
            old.keys().filter(|key| *key != "label").count()
                == new.keys().filter(|key| *key != "label").count()
                && old.iter().all(|(key, value)| {
                    key == "label" || new.get(key).is_some_and(|next| same_inputs(value, next))
                })
        }
        (Value::Array(old), Value::Array(new)) => {
            old.len() == new.len() && old.iter().zip(new).all(|(a, b)| same_inputs(a, b))
        }
        _ => a == b,
    }
}

fn triggered(def: &Value, action: &Value) -> bool {
    action.get("on").is_some()
        || items(def, "collections").iter().any(|coll| {
            items(coll, "emits")
                .iter()
                .any(|emit| emit["action"] == name(action))
        })
}

impl Diff {
    fn site(&mut self, path: String, risk: bool) {
        if risk {
            self.risks.insert(path.clone());
        }
        self.changes.insert(path);
    }

    fn property(&mut self, path: &str, key: &str, old: &Value, new: &Value, risk: bool) {
        if old[key] != new[key] {
            self.site(format!("{path}.{key}"), risk);
        }
    }

    fn rule(&mut self, path: &str, key: &str, old: &Value, new: &Value) {
        let before = old[key].as_str().unwrap_or("false");
        let after = new[key].as_str().unwrap_or("false");
        if let Some(risk) = policy::compare(before, after) {
            self.site(format!("{path}.{key}"), risk);
        }
    }

    fn collection(&mut self, old: &Value, new: &Value) {
        let path = format!("collections.{}", name(new));
        if old.is_null() {
            self.site(path.clone(), false);
        } else {
            for key in ["see", "create", "delete"] {
                self.rule(&path, key, old, new);
            }
            for key in ["update", "see_fields"] {
                policy::field_changes(old, new, key, |field, wider| {
                    self.site(format!("{path}.{key}.{field}"), wider);
                });
            }
            if old["thread"].is_null() != new["thread"].is_null() {
                self.site(format!("{path}.thread.reply"), !new["thread"].is_null());
            } else {
                self.rule(
                    &format!("{path}.thread"),
                    "reply",
                    &old["thread"],
                    &new["thread"],
                );
            }
            for key in ["title", "label", "messages", "search", "limits", "retired"] {
                self.property(&path, key, old, new, false);
            }
        }
        self.property(&path, "prune", old, new, new["prune"]["keep"] != "all");
        self.property(&path, "on_create", old, new, true);
        if items(old, "emits") != items(new, "emits") {
            let automatic = items(old, "emits")
                .iter()
                .chain(items(new, "emits"))
                .any(|emit| emit.get("action").is_some() || emit.get("link").is_some());
            self.site(format!("{path}.emits"), automatic);
        }
        for field in items(new, "fields") {
            let key = name(field);
            let before = named(old, "fields", key);
            if before == Some(field) {
                continue;
            }
            self.site(format!("{path}.fields.{key}"), false);
            if before.is_none() && field.get("default").is_some() {
                self.site(format!("{path}.fields.{key}.default"), false);
                if !old.is_null() {
                    self.defaults.insert(name(new).to_owned());
                }
            }
        }
        for index in items(new, "indexes") {
            let before = named(old, "indexes", name(index));
            if before.is_none() {
                self.new_indexes += 1;
            }
            if before != Some(index) {
                self.site(format!("{path}.indexes.{}", name(index)), false);
            }
        }
    }

    fn actions(&mut self, old: &Value, new: &Value) {
        for id in names(old, new, "actions") {
            let path = format!("actions.{id}");
            let before = named(old, "actions", id);
            let after = named(new, "actions", id);
            let (Some(a), Some(b)) = (before, after) else {
                self.site(
                    path,
                    after.is_some() || before.is_some_and(|v| v.get("on").is_some()),
                );
                continue;
            };
            if a == b {
                continue;
            }
            // Narrowing a trigger's run rule can stop an automatic change.
            let automatic = triggered(old, a) || triggered(new, b);
            if let Some(wider) = policy::compare(
                a["rule"].as_str().unwrap_or_default(),
                b["rule"].as_str().unwrap_or_default(),
            ) {
                self.site(format!("{path}.rule"), automatic || wider);
            }
            self.property(&path, "args", a, b, !same_inputs(&a["args"], &b["args"]));
            for key in ["code", "scope", "collection", "authority", "calls", "on"] {
                self.property(&path, key, a, b, true);
            }
            self.property(&path, "reads", a, b, b["reads"] == "all");
            for key in ["creates", "mutate"] {
                let added = items(b, key).iter().any(|v| !items(a, key).contains(v));
                self.property(&path, key, a, b, automatic || added);
            }
            self.property(
                &path,
                "confirm",
                a,
                b,
                a["confirm"] == true && b["confirm"] != true,
            );
            for key in ["label", "fuel", "limit"] {
                self.property(&path, key, a, b, false);
            }
        }
    }

    fn signals(&mut self, old: &Value, new: &Value) {
        for id in names(old, new, "signals") {
            let path = format!("signals.{id}");
            let before = named(old, "signals", id);
            let after = named(new, "signals", id);
            let (Some(a), Some(b)) = (before, after) else {
                self.site(path, after.is_some_and(|v| v.get("log").is_some()));
                continue;
            };
            self.rule(&path, "send", a, b);
            self.rule(&path, "receive", a, b);
            self.property(
                &path,
                "fields",
                a,
                b,
                !same_inputs(&a["fields"], &b["fields"]),
            );
            for key in ["scope", "collection", "to", "log"] {
                self.property(&path, key, a, b, true);
            }
            for key in ["label", "max_bytes", "rate_per_sec"] {
                self.property(&path, key, a, b, false);
            }
        }
    }

    fn links(&mut self, old: &Value, new: &Value) {
        for id in names(old, new, "links") {
            let before = named(old, "links", id);
            let after = named(new, "links", id);
            if before != after {
                self.site(format!("links.{id}"), true);
            }
            if let Some(contract) = after {
                for rule in items(contract, "accepts") {
                    let Some(target) = rule["into"].as_str() else {
                        continue;
                    };
                    if self.risks.contains(&format!("collections.{target}.see")) {
                        self.site(format!("links.{id}.accepts.{target}.see"), true);
                    }
                }
            }
        }
    }
}

pub(super) fn between(old: &Value, new: &Value) -> Diff {
    let mut diff = Diff::default();
    for key in [
        "version",
        "name",
        "author",
        "description",
        "icon",
        "pages",
        "queries",
        "limits",
    ] {
        if old[key] != new[key] {
            diff.site(key.to_owned(), false);
        }
    }
    for coll in items(new, "collections") {
        let before = named(old, "collections", name(coll)).unwrap_or(&Value::Null);
        diff.collection(before, coll);
    }
    for role in items(new, "roles") {
        let id = name(role);
        let path = format!("roles.{id}");
        match named(old, "roles", id) {
            None => diff.site(
                path,
                role["bind"].as_str().is_some_and(|bind| bind != "none"),
            ),
            Some(before) => {
                diff.property(&path, "label", before, role, false);
                // A role can also be negated in a rule.
                if before["bind"].as_str().unwrap_or("none")
                    != role["bind"].as_str().unwrap_or("none")
                {
                    diff.site(format!("{path}.bind"), true);
                }
            }
        }
    }
    for privilege in items(new, "privileges") {
        let id = name(privilege);
        let path = format!("privileges.{id}");
        match named(old, "privileges", id) {
            None => diff.site(path, true),
            Some(before) => {
                diff.property(&path, "label", before, privilege, false);
                for key in ["implies", "may_grant"] {
                    diff.property(&path, key, before, privilege, true);
                }
            }
        }
    }
    diff.property("p2p", "history", &old["p2p"], &new["p2p"], true);
    let (a, b) = (&old["requires"], &new["requires"]);
    diff.property(
        "requires",
        "plugin",
        a,
        b,
        b["plugin"].is_object()
            && b["plugin"]["optional"] != true
            && (a["plugin"]["optional"] == true
                || ["id", "version", "repo"]
                    .iter()
                    .any(|key| a["plugin"][*key] != b["plugin"][*key])),
    );
    diff.property(
        "requires",
        "capabilities",
        a,
        b,
        items(b, "capabilities")
            .iter()
            .any(|cap| !items(a, "capabilities").contains(cap)),
    );
    diff.signals(old, new);
    diff.actions(old, new);
    diff.links(old, new);
    diff
}
