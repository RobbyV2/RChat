//! Ballots held on devices. Encrypted annotations are ordered by the server ID.
//! Peer events use the signed time and ID after room permissions have been checked.
use super::{
    Ballot, OPTIONS_MAX, PollDef, PollKind, PollResults, VoteRules, WireOption, option_emoji,
    option_text, results_visible, tally, validate_def,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;

fn ids(def: &PollDef) -> Vec<i64> {
    (1..=def.options.len() as i64).collect()
}

pub fn ballot(rules: &VoteRules, keys: &[impl AsRef<str>], raw: &Value) -> Option<Ballot> {
    let choices = raw.as_array()?;
    if choices.len() > OPTIONS_MAX || keys.len() > OPTIONS_MAX {
        return None;
    }
    let values = choices
        .iter()
        .map(|v| {
            let key = v["option"].as_str()?;
            let option = if rules.kind == PollKind::Rating && key == "0" {
                0
            } else {
                keys.iter().position(|k| k.as_ref() == key)? as i64 + 1
            };
            Some((option, v["value"].as_i64()?))
        })
        .collect::<Option<Ballot>>()?;
    let ids: Vec<_> = (1..=keys.len() as i64).collect();
    rules.recorded(&ids, values)
}

fn checked(def: &PollDef, raw: &Value) -> Option<Ballot> {
    let keys: Vec<_> = def.options.iter().map(|o| o.id.as_str()).collect();
    let rules = VoteRules {
        kind: def.kind,
        min: def.min,
        max: def.max,
        scale: def.scale,
    };
    ballot(&rules, &keys, raw)
}

pub fn count(def: &PollDef, raw: &[Value]) -> Option<PollResults> {
    if def.options.len() > OPTIONS_MAX || def.scale.is_some_and(|n| !matches!(n, 5 | 10)) {
        return None;
    }
    let rows: Vec<_> = raw
        .iter()
        .filter_map(|r| checked(def, r))
        .filter(|b| !b.is_empty())
        .collect();
    Some(tally(def.kind, def.scale, &ids(def), &rows))
}

#[derive(Serialize)]
struct Voted {
    who: String,
    at: i64,
    picked: Vec<i64>,
    rows: Ballot,
}

/// Preserve the original insertion order even when a voter replaces a vote. A
/// retraction followed by a new vote goes to the end, as on older devices.
#[derive(Default)]
struct Votes {
    order: Vec<Option<Voted>>,
    by_name: HashMap<String, usize>,
}

impl Votes {
    fn cast(&mut self, kind: PollKind, who: &str, at: i64, rows: Ballot) {
        if rows.is_empty() {
            if let Some(i) = self.by_name.remove(who) {
                self.order[i] = None
            }
            return;
        }
        let picked = rows
            .iter()
            .map(|&(id, value)| if kind == PollKind::Rating { value } else { id })
            .collect();
        let vote = Some(Voted {
            who: who.into(),
            at,
            picked,
            rows,
        });
        if let Some(i) = self.by_name.get(who) {
            self.order[*i] = vote
        } else {
            self.by_name.insert(who.into(), self.order.len());
            self.order.push(vote)
        }
    }
}

struct View {
    def: PollDef,
    question: String,
    latest: i64,
    votes: Votes,
    missing: Vec<String>,
    superseded: Vec<String>,
    closed: bool,
}

impl View {
    fn new(question: String, def: PollDef, sent: i64) -> Option<Self> {
        if sent < 0 {
            return None;
        }
        let def = validate_def(&question, def, sent / 1000)?;
        Some(Self {
            question,
            def,
            latest: sent,
            votes: Votes::default(),
            missing: vec![],
            superseded: vec![],
            closed: false,
        })
    }
    fn past_deadline(&self, ms: i64) -> bool {
        self.def
            .closes_at
            .is_some_and(|s| ms >= s.saturating_mul(1000))
    }
    fn render(self, me: &str, now: i64) -> Value {
        let closed = self.closed || self.past_deadline(now);
        let def = self.def;
        let all: Vec<_> = self.votes.order.into_iter().flatten().collect();
        let mine = all.iter().find(|v| v.who == me).map(|v| &v.picked);
        let results = results_visible(def.results, closed, mine.is_some()).then(|| {
            let ballots: Vec<_> = all.iter().map(|v| v.rows.clone()).collect();
            tally(def.kind, def.scale, &ids(&def), &ballots)
        });
        let keys: Vec<_> = def.options.iter().map(|o| &o.id).collect();
        let options: Vec<_> = def
            .options
            .iter()
            .enumerate()
            .map(|(i, o)| json!({"id":i+1,"text":o.text,"emoji":o.emoji}))
            .collect();
        json!({"keys":keys,"latestMs":self.latest,"superseded":self.superseded,"missing":self.missing,"votes":all,
            "poll":{"kind":def.kind,"question":self.question,"options":options,"closed":closed,"closes_at":def.closes_at,
            "results":results,"voters":all.len(),"mine":mine,"show_results":def.results,"allow_change":def.allow_change,
            "allow_add":def.allow_add,"min_choices":def.min,"max_choices":def.max,"anonymous":def.anonymous,
            "scale":def.scale,"snapshot":false}})
    }

    fn option(&mut self, id: &str, body: &Value) -> Option<()> {
        if !self.def.allow_add
            || self.def.options.len() >= OPTIONS_MAX
            || self.def.options.iter().any(|o| o.id == id)
        {
            return None;
        }
        let text = option_text(body["text"].as_str()?).ok()?;
        let folded = text.to_lowercase();
        if self
            .def
            .options
            .iter()
            .any(|o| o.text.to_lowercase() == folded)
        {
            return None;
        }
        let emoji = match &body["emoji"] {
            Value::Null => None,
            v => Some(v.as_str()?),
        };
        let emoji = option_emoji(emoji).ok()?;
        self.def.options.push(WireOption {
            id: id.into(),
            text: text.into(),
            emoji,
        });
        Some(())
    }
}

#[derive(Deserialize)]
struct Annotation {
    id: i64,
    who: String,
    at: i64,
    #[serde(default)]
    choices: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sealed {
    question: String,
    def: PollDef,
    sent_ms: i64,
    votes: Vec<Annotation>,
    closed_by: Option<i64>,
    me: String,
    now_ms: i64,
}

pub fn sealed(input: Sealed) -> Option<Value> {
    let mut view = View::new(input.question, input.def, input.sent_ms)?;
    view.def.allow_add = false;
    view.closed = input.closed_by.is_some();
    let mut newest = Vec::<Annotation>::new();
    let mut indices = HashMap::<String, usize>::new();
    for v in input.votes {
        if v.id < 0
            || input.closed_by.is_some_and(|close| v.id >= close)
            || view.past_deadline(v.at)
        {
            continue;
        }
        if let Some(&i) = indices.get(&v.who) {
            if v.id > newest[i].id {
                newest[i] = v
            }
        } else {
            indices.insert(v.who.clone(), newest.len());
            newest.push(v)
        }
    }
    for v in newest {
        let Some(rows) = checked(&view.def, &v.choices).filter(|r| !r.is_empty()) else {
            continue;
        };
        view.latest = view.latest.max(v.at);
        view.votes.cast(view.def.kind, &v.who, v.at, rows);
    }
    Some(view.render(&input.me, input.now_ms))
}

#[derive(Deserialize)]
pub struct Event {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    sender: String,
    ts: i64,
    #[serde(default)]
    c: Value,
    target: Option<String>,
    chan: Option<String>,
    #[serde(default)]
    evicted: bool,
}

#[derive(Deserialize)]
pub struct Peer {
    id: String,
    sender: String,
    server: bool,
    sent: i64,
    question: String,
    def: PollDef,
    ch: Option<String>,
    events: Vec<Event>,
    me: String,
    now: i64,
}

pub fn peer(mut input: Peer) -> Option<Value> {
    let mut view = View::new(input.question, input.def, input.sent)?;
    if view.def.anonymous {
        return None;
    }
    input
        .events
        .sort_by(|a, b| (a.ts, &a.id).cmp(&(b.ts, &b.id)));
    let mut decisions = HashMap::<&str, usize>::new();
    let mut absent = HashMap::<&str, usize>::new();
    let mut missing = Vec::new();
    let channel = input.ch.as_deref().map(Value::from);
    for (i, e) in input.events.iter().enumerate() {
        if e.ts < input.sent {
            continue;
        }
        let closed = view.closed || view.past_deadline(e.ts);
        if e.kind == "ballot"
            && e.evicted
            && e.c.is_null()
            && e.target.as_ref() == Some(&input.id)
            && e.chan == input.ch
            && !closed
        {
            if let Some(where_at) = absent.get(e.sender.as_str()) {
                if view.def.allow_change {
                    missing[*where_at] = i
                }
            } else {
                absent.insert(&e.sender, missing.len());
                missing.push(i);
            }
            continue;
        }
        if e.c["target"] != input.id || e.c.get("ch") != channel.as_ref() {
            continue;
        }
        match e.kind.as_str() {
            "poll_state" if input.server || e.sender == input.sender => {
                let Some(open) = e.c["open"].as_bool() else {
                    continue;
                };
                view.closed = !open;
                if open && view.past_deadline(e.ts) {
                    view.def.closes_at = None
                }
            }
            "poll_opt" if !closed => {
                if view.option(&e.id, &e.c).is_none() {
                    continue;
                }
            }
            "ballot" if !closed => {
                let Some(rows) = checked(&view.def, &e.c["choices"]) else {
                    continue;
                };
                if rows.is_empty() && !view.def.allow_change {
                    continue;
                }
                if let Some(&old) = decisions.get(e.sender.as_str()) {
                    if e.sender != input.me {
                        let drop = if view.def.allow_change { old } else { i };
                        view.superseded.push(input.events[drop].id.clone())
                    }
                    if !view.def.allow_change {
                        continue;
                    }
                }
                decisions.insert(&e.sender, i);
                view.votes.cast(view.def.kind, &e.sender, e.ts, rows);
            }
            _ => continue,
        }
        view.latest = e.ts;
    }
    for i in missing {
        let e = &input.events[i];
        if decisions
            .get(e.sender.as_str())
            .is_none_or(|&j| if view.def.allow_change { i > j } else { i < j })
        {
            view.missing.push(e.id.clone())
        }
    }
    Some(view.render(&input.me, input.now))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::from_value;

    fn def() -> Value {
        json!({"kind":"single","anonymous":false,"results":"after_vote","min":1,"max":1,
            "allow_change":true,"allow_add":false,"closes_at":60,
            "options":[{"id":"x","text":"A"},{"id":"y","text":"B"}]})
    }

    #[test]
    fn peer_ballots_require_the_correct_channel_and_an_open_poll() {
        let vote = |ts, option: &str| {
            json!({"id":format!("v{ts}"), "sender":"b","type":"ballot","ts":ts,
                "c":{"target":"post","choices":[{"option":option,"value":1}]}})
        };
        let mut foreign = vote(300, "y");
        foreign["c"]["ch"] = Value::Null;
        let input = json!({"id":"post","sender":"a","sent":0,"server":false,"question":"Which?",
            "def":def(),"me":"c","now":400,"events":[vote(60000,"y"),foreign,vote(200,"unknown"),vote(100,"x")]});
        let view = peer(from_value(input).unwrap()).unwrap();
        assert_eq!(view["latestMs"], 100);
        assert_eq!(view["poll"]["voters"], 1);
        assert_eq!(view["votes"][0]["picked"], json!([1]));
        assert!(view["poll"]["results"].is_null());
    }

    #[test]
    fn encrypted_annotations_use_the_last_server_id_before_closure() {
        let vote = |id, option: &str| json!({"id":id,"at":100-id,"who":"a","choices":[{"option":option,"value":1}]});
        let input = json!({"sentMs":0,"question":"Which?","def":def(),"votes":[vote(9,"x"),vote(7,"y"),vote(1,"x")],
            "closedBy":9,"me":"a","nowMs":300});
        let view = sealed(from_value(input).unwrap()).unwrap();
        assert_eq!(view["poll"]["mine"], json!([2]));
        assert_eq!(view["poll"]["closed"], true);
        assert_eq!(view["poll"]["voters"], 1);
    }
}
