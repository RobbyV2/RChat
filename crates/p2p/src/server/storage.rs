//! Combine the evaluator's visibility decision with this device's retention clocks.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
pub struct Cause {
    id: String,
    kind: String,
    stable: bool,
    ids: Vec<String>,
}
#[derive(Deserialize)]
pub struct Hidden {
    live: Vec<String>,
    causes: Vec<Cause>,
    other: Vec<String>,
}

#[derive(Default, Serialize)]
pub struct Purge {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub causes: Option<BTreeMap<String, f64>>,
    pub ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pressure: Option<Vec<String>>,
}

impl Hidden {
    /// A targeted scan cannot forget the ages of causes outside its read set. Pressure
    /// may evict other hidden bodies only when no stable moderator removal is available.
    pub fn plan(
        self,
        old: BTreeMap<String, f64>,
        partial: bool,
        pressure: bool,
        now: f64,
        after: f64,
    ) -> Purge {
        let mut next = if partial {
            old.clone()
        } else {
            BTreeMap::new()
        };
        for id in self.live.iter().chain(
            self.causes
                .iter()
                .filter(|c| c.kind != "self")
                .map(|c| &c.id),
        ) {
            next.insert(id.clone(), old.get(id).copied().unwrap_or(now));
        }
        let mut ids = vec![];
        let mut rest = pressure.then(Vec::new);
        for c in self.causes {
            if c.kind == "self" {
                ids.extend(c.ids);
            } else if c.stable && (pressure || now - next[&c.id] >= after) {
                ids.extend(c.ids);
                rest = None;
            } else if let Some(extra) = &mut rest {
                extra.extend(c.ids);
            }
        }
        if let Some(extra) = &mut rest {
            extra.extend(self.other);
        }
        Purge {
            causes: (next != old).then_some(next),
            ids,
            pressure: rest,
        }
    }
}

#[derive(Deserialize)]
pub struct Restore {
    viewed: Vec<String>,
    still: Vec<bool>,
    wanted: Vec<String>,
    bare: BTreeSet<String>,
}
impl Restore {
    pub fn plan(self) -> (Vec<String>, Vec<String>) {
        let viewed: Vec<_> = self
            .viewed
            .into_iter()
            .zip(self.still)
            .filter_map(|(id, keep)| keep.then_some(id))
            .collect();
        let mut bare = self.bare;
        let wanted = self
            .wanted
            .into_iter()
            .chain(viewed.iter().cloned())
            .filter(|id| bare.remove(id))
            .collect();
        (viewed, wanted)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tick {
    dirty: bool,
    causes: bool,
    store_ms: f64,
    causes_ms: f64,
    wanted: bool,
    ack_due: Option<f64>,
}
#[derive(Serialize)]
pub struct Tasks {
    pub store: bool,
    pub want: bool,
    pub ack: bool,
}
impl Tick {
    pub fn due(&self, now: f64, store_at: f64, want_at: f64) -> Tasks {
        Tasks {
            store: (self.dirty && now - store_at >= self.store_ms)
                || (self.causes && now - store_at >= self.causes_ms),
            want: self.wanted && now - want_at >= self.causes_ms,
            ack: self.ack_due.is_some_and(|at| at <= now),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json};
    fn hidden(stable: bool) -> Hidden {
        from_value(json!({"live":["ban"],"causes":[
            {"id":"mine","kind":"self","ids":["a"],"stable":false},
            {"id":"ban","kind":"wipe","ids":["b"],"stable":stable},
            {"id":"other","kind":"redact","ids":["c"],"stable":false}],
            "other":["d"]}))
        .unwrap()
    }
    #[test]
    fn partial_scans_preserve_ages_and_self_removals_never_wait() {
        let old = BTreeMap::from([("unscanned".into(), 1.), ("ban".into(), 10.)]);
        let p = hidden(true).plan(old.clone(), true, false, 19., 10.);
        assert_eq!(p.ids, ["a"]);
        let clocks = p.causes.unwrap();
        assert_eq!(clocks["unscanned"], 1.);
        assert_eq!(clocks["ban"], 10.);
        assert_eq!(clocks["other"], 19.);
        assert!(!clocks.contains_key("mine"));
        let p = hidden(true).plan(clocks, false, false, 20., 10.);
        assert_eq!(p.ids, ["a", "b"]);
        assert!(!p.causes.unwrap().contains_key("unscanned"));
    }
    #[test]
    fn pressure_spares_other_bodies_when_a_stable_cause_can_free_space() {
        let p = hidden(true).plan(BTreeMap::new(), false, true, 0., 100.);
        assert_eq!(p.ids, ["a", "b"]);
        assert!(p.pressure.is_none());
        let p = hidden(false).plan(BTreeMap::new(), false, true, 0., 100.);
        assert_eq!(p.ids, ["a"]);
        assert_eq!(p.pressure.unwrap(), ["b", "c", "d"]);
    }
    #[test]
    fn restored_requests_stay_in_evaluator_then_view_order() {
        let r:Restore=from_value(json!({"viewed":["a","b","c"],"still":[true,false,true],"wanted":["c","d","e"],"bare":["a","c","e"]})).unwrap();
        let (viewed, wanted) = r.plan();
        assert_eq!(viewed, ["a", "c"]);
        assert_eq!(wanted, ["c", "e", "a"]);
    }
}
