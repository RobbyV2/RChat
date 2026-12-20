//! Per-member counters. Hosted writes and P2P history replay use the same changes and windows.
//! Only the reader's own projection can create a counter event.

use crate::detect::{Detectors, Env, Memory};
use crate::eval::{self, Event, Member, WithCounters};
use crate::model::{ActionKind, Amount, Automation, Id, Target};
use crate::schedule::{Clock, Day};
use crate::validate::{self, Compiled};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const MAX_HITS: usize = 50;
pub const RECENT_JOBS: usize = 8;
const STRIKE_WINDOW: i64 = 86_400;

/// An award may skip over a boundary. Subtract in a wider type for the full signed range.
pub fn crossed(before: i64, after: i64, value: i64, every: Option<u32>) -> bool {
    if before >= after || after < value || every == Some(0) {
        return false;
    }
    before < value
        || every.is_some_and(|step| {
            let interval = |n: i64| (i128::from(n) - i128::from(value)) / i128::from(step);
            interval(before) < interval(after)
        })
}

pub fn target<'a>(target: &Target, event: &'a Event) -> Option<&'a str> {
    match target {
        Target::Member => event.member.as_ref().map(|m| m.name.as_str()),
        Target::Arg(name) => event.args.get(name).map(String::as_str),
    }
    .filter(|name| !name.is_empty())
}

/// The strikes preset counts hits in the preceding day. Ordinary counters keep no timestamps.
pub fn current(name: &str, value: i64, hits: &[i64], now: i64) -> i64 {
    if name == "strikes" {
        hits.iter()
            .filter(|t| **t > now.saturating_sub(STRIKE_WINDOW))
            .count() as i64
    } else {
        value
    }
}

pub fn change(name: &str, hits: &mut Vec<i64>, now: i64, next: i64, reset: bool) -> i64 {
    if name != "strikes" {
        return next;
    }
    if reset {
        hits.clear();
    }
    hits.retain(|t| *t > now.saturating_sub(STRIKE_WINDOW));
    let n = next.clamp(0, MAX_HITS as i64) as usize;
    if hits.len() > n {
        hits.drain(..hits.len() - n);
    }
    if hits.len() == MAX_HITS && !reset && next > MAX_HITS as i64 {
        hits.drain(..(next - MAX_HITS as i64).min(MAX_HITS as i64) as usize);
    }
    hits.resize(n, now);
    n as i64
}

#[derive(Clone, Debug, Deserialize)]
pub struct Doc {
    pub id: Id,
    pub body: Automation,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Fact {
    pub key: String,
    pub event: Event,
    #[serde(default)]
    pub local: BTreeMap<String, (Day, Clock)>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Value {
    pub name: String,
    pub target: String,
    pub value: i64,
}

#[derive(Debug, Serialize)]
pub struct Crossing {
    pub source: String,
    pub key: String,
    pub event: Event,
}

#[derive(Debug, Default, Serialize)]
pub struct Projection {
    pub values: Vec<Value>,
    pub changes: Vec<Crossing>,
    pub before: BTreeMap<String, Vec<Value>>,
}

struct Seeded<'a> {
    seed: u64,
    local: &'a BTreeMap<String, (Day, Clock)>,
}

// The draw is stable across devices, independent of delivery order, process and other docs.
fn sample(key: &str) -> u64 {
    key.bytes().fold(0xcbf29ce484222325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100000001b3)
    })
}

impl Env for Seeded<'_> {
    fn draw(&mut self) -> u8 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((self.seed >> 32) % 100) as u8
    }
    fn local(&self, tz: &str, _at: i64) -> Option<(Day, Clock)> {
        self.local.get(tz).copied()
    }
}

fn award(amount: Amount, key: &str) -> i64 {
    match amount {
        Amount::Fixed(value) => value,
        Amount::Random { min, max } => {
            let span = i128::from(max) - i128::from(min) + 1;
            (i128::from(min) + i128::from(sample(key)) % span) as i64
        }
    }
}

#[derive(Default)]
pub struct History {
    docs: Vec<(Doc, Compiled)>,
    memory: Memory,
    totals: BTreeMap<(String, String), i64>,
    strikes: BTreeMap<String, Vec<i64>>,
    seen: BTreeSet<String>,
}

impl History {
    pub fn new(mut docs: Vec<Doc>, rules: i64) -> Self {
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        docs.dedup_by(|a, b| a.id == b.id);
        let docs = docs
            .into_iter()
            .filter_map(|mut doc| {
                if !doc.body.enabled
                    || !doc.body.actions.iter().any(|a| {
                        matches!(
                            a.kind,
                            ActionKind::CounterAdd { .. } | ActionKind::CounterSet { .. }
                        )
                    })
                {
                    return None;
                }
                doc.body = doc.body.without_preset();
                let compiled = validate::validate_p2p(&doc.body, rules).ok()?;
                Some((doc, compiled))
            })
            .collect();
        Self {
            docs,
            ..Self::default()
        }
    }

    fn values(&self, at: i64, member: Option<&str>) -> Vec<Value> {
        self.totals
            .iter()
            .filter(|((_, target), _)| member.is_none_or(|m| m == target))
            .map(|((name, target), value)| Value {
                name: name.clone(),
                target: target.clone(),
                value: current(
                    name,
                    *value,
                    self.strikes
                        .get(target)
                        .map(Vec::as_slice)
                        .unwrap_or_default(),
                    at,
                ),
            })
            .collect()
    }
}

/// Apply a page of held events in time and id order. A late page starts a new history in the
/// caller. Only the fresh keys produce effects for runners. Rebuilding counts never replays roles.
pub fn derive(
    history: &mut History,
    mut facts: Vec<Fact>,
    fresh: &BTreeSet<String>,
    now: i64,
) -> Projection {
    let mut out = Projection::default();
    facts.sort_by(|a, b| (a.event.at, &a.key).cmp(&(b.event.at, &b.key)));
    for fact in facts {
        if fact.event.kind == "counter_reached" || !history.seen.insert(fact.key.clone()) {
            continue;
        }
        let source = fact.key;
        let emit = fresh.contains(&source);
        let mut pending = VecDeque::from([(source.clone(), fact.event)]);
        while let Some((key, ev)) = pending.pop_front() {
            if let Some(m) = &ev.member {
                if let Some(hits) = history.strikes.get(&m.name) {
                    history.totals.insert(
                        ("strikes".into(), m.name.clone()),
                        current("strikes", 0, hits, ev.at),
                    );
                }
                if emit {
                    out.before
                        .insert(key.clone(), history.values(ev.at, Some(&m.name)));
                }
                // Only admitted signed warning markers become member.warn audit facts.
                // Emit the built-in counter even in rooms without a counter_add action.
                if ev.kind == "audit_entry" && ev.action.as_deref() == Some("member.warn") {
                    let total = history
                        .totals
                        .entry(("warnings".into(), m.name.clone()))
                        .or_default();
                    let before = *total;
                    *total = total.saturating_add(1);
                    let id = format!("counter_reached\n{key}\nwarnings");
                    let event = Event {
                        kind: "counter_reached".into(),
                        at: ev.at,
                        member: Some(m.clone()),
                        counter: Some("warnings".into()),
                        counter_value: Some(*total),
                        counter_before: Some(before),
                        ..Event::default()
                    };
                    if emit {
                        out.changes.push(Crossing {
                            source: source.clone(),
                            key: id.clone(),
                            event: event.clone(),
                        });
                    }
                    pending.push_back((id, event));
                }
            }
            history.memory.observe("", &ev);
            for (doc, compiled) in &history.docs {
                let mut detectors = Detectors {
                    memory: &mut history.memory,
                    scope: "",
                    env: Seeded {
                        seed: sample(&format!("{key}\n{}", doc.id)),
                        local: &fact.local,
                    },
                };
                let mut stores = WithCounters {
                    stores: &mut detectors,
                    values: &history.totals,
                };
                if !eval::fires(&doc.id, &doc.body, compiled, &ev, &mut stores).fires {
                    continue;
                }
                for action in &doc.body.actions {
                    let (name, who, set) = match &action.kind {
                        ActionKind::CounterAdd { name, target, .. } => (name, target, None),
                        ActionKind::CounterSet {
                            name,
                            value,
                            target,
                        } => (name, target, Some(*value)),
                        _ => continue,
                    };
                    let Some(who) = target(who, &ev) else {
                        continue;
                    };
                    let id = format!("counter_reached\n{key}\n{}\n{}", doc.id, action.aid);
                    let total = history
                        .totals
                        .entry((name.clone(), who.to_owned()))
                        .or_default();
                    let mut empty = Vec::new();
                    let hits = if name == "strikes" {
                        history.strikes.entry(who.to_owned()).or_default()
                    } else {
                        &mut empty
                    };
                    let before = current(name, *total, hits, ev.at);
                    let next = match action.kind {
                        ActionKind::CounterAdd { amount, .. } => {
                            before.saturating_add(award(amount, &id))
                        }
                        _ => set.unwrap_or_default(),
                    };
                    *total = change(name, hits, ev.at, next, set.is_some());
                    if *total <= before {
                        continue;
                    }
                    let mut cause = ev.cause.clone();
                    cause.push(doc.id.clone());
                    let event = Event {
                        kind: "counter_reached".into(),
                        at: ev.at,
                        channel: ev.channel.clone(),
                        category: ev.category.clone(),
                        member: Some(
                            ev.member
                                .as_ref()
                                .filter(|m| m.name == who)
                                .cloned()
                                .unwrap_or_else(|| Member {
                                    name: who.to_owned(),
                                    ..Member::default()
                                }),
                        ),
                        counter: Some(name.clone()),
                        counter_value: Some(*total),
                        counter_before: Some(before),
                        cause,
                        ..Event::default()
                    };
                    if emit {
                        out.changes.push(Crossing {
                            source: source.clone(),
                            key: id.clone(),
                            event: event.clone(),
                        });
                    }
                    if event.cause.len() < eval::CHAIN_MAX {
                        pending.push_back((id, event));
                    }
                }
            }
        }
    }
    out.values = history.values(now, None);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fact(id: &str, at: i64) -> Fact {
        Fact {
            key: id.into(),
            event: Event {
                kind: "message_sent".into(),
                at,
                member: Some(Member {
                    name: "alice".into(),
                    ..Member::default()
                }),
                ..Event::default()
            },
            local: BTreeMap::new(),
        }
    }

    #[test]
    fn warnings_count_once_with_no_rules_and_emit_only_for_fresh_markers() {
        let mut warning = fact("a", 10);
        warning.event.kind = "audit_entry".into();
        warning.event.action = Some("member.warn".into());
        let mut next = warning.clone();
        next.key = "b".into();
        let out = derive(
            &mut History::default(),
            vec![warning, next.clone(), next],
            &["b".into()].into(),
            11,
        );
        assert_eq!(
            out.values,
            [Value {
                name: "warnings".into(),
                target: "alice".into(),
                value: 2
            }]
        );
        assert_eq!(out.changes.len(), 1);
        assert_eq!(out.changes[0].event.counter_before, Some(1));
        assert_eq!(out.changes[0].event.counter_value, Some(2));
    }

    #[test]
    fn boundaries_cross_once_even_with_jumps_and_extreme_values() {
        assert!(crossed(1, 4, 3, None));
        assert!(!crossed(4, 5, 3, None));
        assert!(!crossed(5, 1, 3, None));
        assert!(crossed(4, 12, 3, Some(5)));
        assert!(!crossed(8, 12, 3, Some(5)));
        assert!(crossed(i64::MIN, i64::MAX, i64::MIN, Some(1)));
    }

    #[test]
    fn strikes_expire_and_history_is_bounded() {
        let mut hits = Vec::new();
        assert_eq!(change("strikes", &mut hits, 1, 51, false), 50);
        assert_eq!(change("strikes", &mut hits, 10, 51, false), 50);
        assert_eq!(current("strikes", 50, &hits, 86401), 1);
        assert_eq!(current("strikes", 50, &hits, 86410), 0);
    }

    #[test]
    fn history_is_deduplicated_ordered_and_replays_cooldowns_without_replaying_effects() {
        let doc: Doc = serde_json::from_value(serde_json::json!({
            "id": "award", "body": {"name":"XP", "trigger":{"type":"message_sent"},
            "conditions":[{"type":"cooldown","seconds":60,"per":"member"}],
            "actions":[{"type":"counter_add","aid":"a","name":"xp","amount":{"random":{"min":15,"max":25}}}]}
        })).unwrap();
        let mut forged = fact("forged", 90);
        forged.event.kind = "counter_reached".into();
        let out = derive(
            &mut History::new(vec![doc.clone()], 5),
            vec![
                fact("c", 61),
                fact("b", 30),
                fact("a", 1),
                fact("c", 61),
                forged,
            ],
            &["c".into()].into(),
            100,
        );
        let rebuilt = derive(
            &mut History::new(vec![doc], 5),
            vec![fact("a", 1), fact("c", 61)],
            &BTreeSet::new(),
            100,
        );
        assert_eq!(out.values, rebuilt.values);
        assert!((30..=50).contains(&out.values[0].value));
        assert!(rebuilt.changes.is_empty());
        assert_eq!(out.changes.len(), 1);
        assert_eq!(out.changes[0].event.cause, [Id::from("award")]);
        assert_eq!(
            out.changes[0].event.counter_before,
            Some(out.before["c"][0].value)
        );
    }
}
