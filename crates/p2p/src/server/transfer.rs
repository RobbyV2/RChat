//! A successor receives the membership, bans and archive cutoffs in numbered
//! chunks. An incomplete set cannot authorize an archive cut or finish a carry.
use crate::{
    acl::{js, rules},
    proto::canonical::int_of,
};
use rchat_place::profile::RESET_FIELDS;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Keep the original encounter order of devices when a newer sequence replaces
/// a watermark. Already saved chunk boundaries must survive a resumed carry.
#[derive(Default)]
pub struct Marks {
    devices: BTreeMap<String, usize>,
    rows: Vec<Value>,
}

impl Marks {
    pub fn note(&mut self, dev: String, seq: i64) {
        if let Some(&i) = self.devices.get(&dev) {
            if self.rows[i][1].as_i64().is_some_and(|v| v < seq) {
                self.rows[i][1] = seq.into();
            }
        } else {
            self.rows.push(json!([dev, seq]));
            self.devices.insert(dev, self.rows.len() - 1);
        }
    }

    pub fn chunks(self, members: Vec<String>, bans: Vec<String>, per: usize) -> Vec<Value> {
        let mut chunks = vec![];
        let per = per.max(1);
        let mut split = |kind: &str, list: Vec<Value>| {
            let of = list.len().div_ceil(per).max(1);
            let mut entries = list.into_iter();
            for n in 0..of {
                let list = entries.by_ref().take(per).collect::<Vec<_>>();
                chunks.push(json!({"kind":kind, "n":n, "of":of, "list":list}));
            }
        };
        for (kind, mut names) in [("members", members), ("bans", bans)] {
            names.sort_unstable_by(|a, b| js::cmp(a, b));
            split(kind, names.into_iter().map(Value::String).collect());
        }
        split("marks", self.rows);
        chunks
    }
}

#[derive(Default)]
struct Parts<'a> {
    of: i64,
    rows: BTreeMap<i64, &'a [Value]>,
}

impl<'a> Parts<'a> {
    fn all(&self) -> Option<impl Iterator<Item = &'a Value> + '_> {
        (self.of > 0 && self.rows.len() as i64 == self.of)
            .then(|| self.rows.values().flat_map(|rows| rows.iter()))
    }
}

/// Owner writes arrive in event order. Another admissible write of the same
/// numbered piece replaces that piece. No allocation depends on a claimed count.
pub fn read(owners: &[String], records: &[(String, Value)]) -> Option<Value> {
    let (mut members, mut bans, mut marks) = (Parts::default(), Parts::default(), Parts::default());
    let mut done = false;
    for (sender, chunk) in records {
        if !owners.contains(sender) {
            continue;
        }
        let (Some(n), Some(of), Some(list)) = (
            int_of(&chunk["n"]),
            int_of(&chunk["of"]),
            chunk["list"].as_array(),
        ) else {
            continue;
        };
        if n < 0 || n >= of {
            continue;
        }
        let part = match chunk["kind"].as_str() {
            Some("members") if list.iter().all(Value::is_string) => &mut members,
            Some("bans") if list.iter().all(Value::is_string) => &mut bans,
            Some("marks")
                if list
                    .iter()
                    .all(|m| m[0].is_string() && int_of(&m[1]).is_some_and(|v| v >= 0)) =>
            {
                &mut marks
            }
            Some("done") if of == 1 && list.is_empty() => {
                done = true;
                continue;
            }
            _ => continue,
        };
        if part.of != of {
            part.of = of;
            part.rows.clear();
        }
        part.rows.insert(n, list);
    }
    let mut map = Map::new();
    for row in marks.all()? {
        map.insert(row[0].as_str()?.into(), row[1].clone());
    }
    Some(json!({
        "members":members.all()?.collect::<Vec<_>>(),
        "bans":bans.all()?.collect::<Vec<_>>(),
        "marks":map,
        "done":done
    }))
}

pub fn changed(expected: BTreeSet<String>, actual: BTreeSet<String>) -> Option<Value> {
    (expected != actual).then(|| {
        json!({
            "added":actual.difference(&expected).collect::<Vec<_>>(),
            "removed":expected.difference(&actual).collect::<Vec<_>>()
        })
    })
}

/// Reconcile a member's register at the upgrade with the last known value in
/// the old room. A change received during a carry cannot grant extra rights or
/// revive a restriction that was already lifted.
pub fn member(kind: &str, ik: &str, state: &Value, at_ms: f64) -> Option<Value> {
    let version = int_of(&state["rules"]);
    let before = state.get("before")?;
    let current = state.get("current")?;
    match kind {
        "profile_reset" => {
            let until = int_of(&before["lock"]["until"])
                .zip(int_of(&current["lock"]["until"]))
                .map(|(a, b)| a.min(b))
                .filter(|&until| until as f64 > (at_ms / 1000.).floor());
            let has = |list: &Value, field: &str| {
                list.as_array()
                    .is_some_and(|v| v.iter().any(|f| f == field))
            };
            let held = |field: &str| {
                until.is_some()
                    && has(&before["lock"]["fields"], field)
                    && has(&current["lock"]["fields"], field)
            };
            let fields: Vec<_> = RESET_FIELDS
                .into_iter()
                .filter(|f| held(f) || (has(&before["hide"], f) && has(&current["hide"], f)))
                .collect();
            if fields.is_empty() {
                return None;
            }
            let mut body = json!({"to":ik, "fields": fields});
            if fields.iter().any(|f| held(f)) {
                body["until"] = until?.into();
            }
            Some(body)
        }
        "timeout" if rules::timeouts(version) && before == current => {
            let until = int_of(before)?;
            if until as f64 <= at_ms {
                return None;
            }
            let mut body = json!({"to":ik, "until":until});
            if let Some(reason) = state["reason"].as_str().filter(|s| !s.is_empty()) {
                body["reason"] = reason.into();
            }
            Some(body)
        }
        "admin" if rules::admin_rules(version) => {
            let bits = int_of(&before["bits"])? & int_of(&current["bits"])?;
            let adm = before["adm"] == true && current["adm"] == true;
            if bits == 0 && !adm {
                return None;
            }
            let mut body = json!({"to":ik, "on":true, "bits":bits});
            if adm {
                body["adm"] = true.into();
            }
            Some(body)
        }
        _ => None,
    }
}

/// At most one mark per gap, for every batch of owner events. A new member
/// acknowledges immediately, including if the owner is waiting for that mark.
pub fn acknowledgement(state: &Value, now: f64) -> Option<Value> {
    let count = int_of(&state["count"])?;
    let step = int_of(&state["step"])?;
    let advanced = int_of(&state["seen"]).is_none_or(|seen| seen < count);
    let (seen, at) = if advanced {
        (count, now)
    } else {
        (int_of(&state["seen"])?, state["at"].as_f64()?)
    };
    let base = int_of(&state["base"])
        .zip(int_of(&state["n"]))
        .or_else(|| int_of(&state["saved"]["base"]).zip(int_of(&state["saved"]["n"])))
        .filter(|(_, n)| *n >= 0)
        .unwrap_or((count - step, 0));
    let due = state["done"] != true
        && base.1 < int_of(&state["max"])?
        && now - at <= state["window"].as_f64()?
        && count - base.0 >= step;
    let delay = due.then(|| {
        state["last"].as_f64().map_or(0., |last| {
            (state["gap"].as_f64().unwrap_or_default() - (now - last)).max(0.)
        })
    });
    Some(json!({"seen":seen, "at":at, "base":base.0, "n":base.1, "delay":delay}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_retained_rights_and_active_locks_cross_a_transfer() {
        let admin = json!({"rules":6, "before":{"bits":36,"adm":true},"current":{"bits":12}});
        assert_eq!(
            member("admin", "b", &admin, 0.),
            Some(json!({"to":"b","on":true,"bits":4}))
        );
        let reset = json!({
            "before":{"hide":["name"],"lock":{"until":900,"fields":["bio","avatar"]}},
            "current":{"hide":[],"lock":{"until":100,"fields":["avatar"]}}
        });
        assert_eq!(
            member("profile_reset", "b", &reset, 99_999.),
            Some(json!({"to":"b","fields":["avatar"],"until":100}))
        );
        assert!(member("profile_reset", "b", &reset, 100_000.).is_none());
        let timeout = json!({"rules":5,"before":100,"current":101});
        assert!(member("timeout", "b", &timeout, 50.).is_none());
    }
    #[test]
    fn resume_uses_the_last_owner_chunk_per_index_and_never_counts_out_of_range_parts() {
        let mut marks = Marks::default();
        marks.note("d".into(), 9);
        marks.note("d".into(), 1);
        let mut chunks = marks
            .chunks(vec!["b".into(), "a".into()], vec![], 1)
            .into_iter()
            .map(|v| ("o".into(), v))
            .collect::<Vec<_>>();
        let owners = vec!["o".to_string()];
        let all = read(&owners, &chunks).unwrap();
        assert_eq!(all["members"], json!(["a", "b"]));
        assert_eq!(all["marks"]["d"], 9);
        chunks[0].1["n"] = 2.into();
        assert!(read(&owners, &chunks).is_none());
        chunks[0].1["n"] = 0.into();
        chunks[0].0 = "other".into();
        assert!(read(&owners, &chunks).is_none());
    }

    #[test]
    fn a_progress_mark_waits_for_its_gap_and_stops_at_the_ack_limit() {
        let mut state = json!({"count":21, "step":20, "gap":100, "last":5, "max":3, "window":300});
        let result = acknowledgement(&state, 80.).unwrap();
        assert_eq!(result["delay"].as_f64(), Some(25.));
        state["saved"] = json!({"n":3, "base":0});
        assert_eq!(acknowledgement(&state, 110.).unwrap()["delay"], Value::Null);
    }
}
