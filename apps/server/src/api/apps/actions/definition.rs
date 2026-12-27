//! Definition checks are shared by installation and dispatch. The two ways
//! to declare a trigger produce one list of unambiguous event bindings.

use super::{ApiError, Value, invalid, rules, runtime};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const ACTIONS: usize = 16;
const TOTAL_CODE: usize = 256 * 1024;

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Scope {
    App,
    Record,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Mutation {
    Update,
    Delete,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Event {
    Create,
    Update,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Action {
    pub name: String,
    label: String,
    pub scope: Scope,
    pub collection: Option<String>,
    args: Vec<Value>,
    rule: String,
    authority: String,
    reads: Option<String>,
    pub code: runtime::Code,
    pub fuel: Option<u64>,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default)]
    pub creates: Vec<String>,
    #[serde(default)]
    pub mutate: Vec<Mutation>,
    #[serde(default)]
    on: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Emit {
    action: String,
    on: Vec<Event>,
}

struct Binding {
    collection: String,
    event: Event,
    index: usize,
}

#[derive(Default)]
pub(super) struct Catalog {
    pub actions: Vec<Action>,
    bindings: Vec<Binding>,
}

impl Action {
    pub fn automatic(&self) -> bool {
        !self.on.is_empty()
    }

    fn check(&self, def: &Value) -> Result<(), ApiError> {
        let known = |name: &str| {
            def["collections"]
                .as_array()
                .is_some_and(|list| list.iter().any(|c| c["name"] == name))
        };
        if self.name.len() > 40
            || !self.name.starts_with(|c: char| c.is_ascii_lowercase())
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || matches!(self.name.as_str(), "constructor" | "prototype")
            || self.label.trim().is_empty()
            || self.label.chars().count() > 80
            || self.label.chars().any(crate::api::names::hidden_char)
            || self.authority != "invoker"
            || self.reads.as_deref().is_some_and(|v| v != "member")
            || self.rule.trim().is_empty()
            || self.args.len() > 16
            || self.fuel.is_some_and(|f| !(1..=runtime::FUEL).contains(&f))
        {
            return Err(invalid());
        }
        let needs_collection = self.scope == Scope::Record || self.automatic();
        let mut seen = HashSet::new();
        if self.collection.is_some() != needs_collection
            || self.collection.as_deref().is_some_and(|name| !known(name))
            || self.creates.len() > 64
            || self.creates.iter().any(|c| !known(c) || !seen.insert(c))
            || (self.scope == Scope::App && !self.mutate.is_empty())
            || self.mutate.len() > 2
            || self.mutate.windows(2).any(|w| w[0] == w[1])
        {
            return Err(invalid());
        }
        Ok(())
    }
}

impl Catalog {
    pub fn parse(def: &Value) -> Result<Self, ApiError> {
        let mut catalog = Self::default();
        if let Some(value) = def.get("actions") {
            let items = value
                .as_array()
                .filter(|list| list.len() <= ACTIONS)
                .ok_or_else(invalid)?;
            for raw in items {
                let action = Action::deserialize(raw).map_err(|_| invalid())?;
                action.check(def)?;
                if catalog.actions.iter().any(|a| a.name == action.name)
                    || (raw.get("on").is_some() && action.on.is_empty())
                {
                    return Err(invalid());
                }
                catalog.actions.push(action);
            }
        }
        for i in 0..catalog.actions.len() {
            let action = &catalog.actions[i];
            if action.automatic() {
                let name = action.collection.clone().ok_or_else(invalid)?;
                let events = action.on.clone();
                catalog.bind(i, &name, &events)?;
            }
        }
        for coll in def["collections"].as_array().into_iter().flatten() {
            let Some(emits) = coll.get("emits") else {
                continue;
            };
            let name = coll["name"].as_str().ok_or_else(invalid)?;
            for raw in emits.as_array().ok_or_else(invalid)? {
                // Link and signal emits have their own validators.
                if raw.get("action").is_none() {
                    continue;
                }
                let emit = Emit::deserialize(raw).map_err(|_| invalid())?;
                let index = catalog
                    .actions
                    .iter()
                    .position(|a| a.name == emit.action)
                    .ok_or_else(invalid)?;
                catalog.bind(index, name, &emit.on)?;
            }
        }
        Ok(catalog)
    }

    fn bind(&mut self, index: usize, name: &str, events: &[Event]) -> Result<(), ApiError> {
        let action = &self.actions[index];
        if !(1..=2).contains(&events.len())
            || action.collection.as_deref().is_some_and(|c| c != name)
            || !action.args.is_empty()
            || !action.mutate.is_empty()
            || action.confirm
        {
            return Err(invalid());
        }
        for &event in events {
            if self.bindings.len() >= 64
                || self.bindings.iter().any(|binding| {
                    binding.index == index && binding.collection == name && binding.event == event
                })
            {
                return Err(invalid());
            }
            self.bindings.push(Binding {
                index,
                collection: name.to_owned(),
                event,
            });
        }
        Ok(())
    }

    pub fn matching<'a>(
        &'a self,
        collection: &'a str,
        event: Event,
    ) -> impl Iterator<Item = usize> + 'a {
        self.bindings
            .iter()
            .filter(move |binding| binding.collection == collection && binding.event == event)
            .map(|binding| binding.index)
    }
}

pub(super) fn validate(def: &Value) -> Result<(), ApiError> {
    let catalog = Catalog::parse(def)?;
    let mut total = 0;
    for (i, action) in catalog.actions.iter().enumerate() {
        rules::action_schema(def, &def["actions"][i])?;
        let bytes = action.code.bytes()?;
        total += bytes.len();
        if total > TOTAL_CODE {
            return Err(invalid());
        }
        action.code.module(&bytes)?;
    }
    Ok(())
}
