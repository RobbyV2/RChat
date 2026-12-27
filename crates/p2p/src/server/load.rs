//! A restart scans room records once. Only the metadata needed by the evaluator crosses
//! to it. Imported records still need the normal signature and admission checks.
use super::seals::{Seals, Stored};
use crate::{
    acl::{reach::Set, rules, wire},
    proto::event2::header_ok,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

#[derive(Default, Serialize)]
pub struct Repairs {
    pub bodiless: Vec<String>,
    pub evicted: Vec<String>,
    /// Clear the imported flag after admission. Mark current rules only on content.
    pub imported: Vec<(String, bool)>,
    pub stale: Vec<String>,
    pub checked: Vec<String>,
}

#[derive(Default, Deserialize)]
pub struct Metadata {
    chan: Option<String>,
    thread: Option<String>,
    target: Option<String>,
    #[serde(default)]
    vouched: bool,
    #[serde(default)]
    evicted: bool,
}

pub struct Load {
    room: String,
    rules: i64,
    held: Set<String>,
    pub seals: Seals,
    pub repairs: Repairs,
}

impl Load {
    pub fn new(room: String, rules: i64) -> Self {
        Self {
            room,
            rules,
            held: Set::default(),
            seals: Seals::default(),
            repairs: Repairs::default(),
        }
    }

    /// Does this stored event require a fresh validation before use? Even if the signed
    /// layer and the index disagree, the wire's layer determines which admission it needs.
    pub fn record(
        &mut self,
        id: String,
        imported: bool,
        content: bool,
        under: Option<f64>,
        admitted: bool,
    ) -> bool {
        self.held.insert(id.clone());
        let text_only = rules::text_only_rules(Some(self.rules));
        let recheck = imported
            || (text_only
                && if content {
                    under != Some(self.rules as f64)
                } else {
                    !admitted
                });
        if recheck {
            self.repairs.imported.push((id, content && text_only));
        }
        recheck
    }

    /// An imported header is evidence only after its signature checks. Where a whole
    /// event is present, remove the obsolete header even when imports arrived separately.
    pub fn header(&mut self, id: String, imported: bool, header: Option<&Value>) -> bool {
        if self.held.contains(&id)
            || (imported
                && header.is_some_and(|h| !header_ok(&id, h, &self.room, Some(&json!(self.rules)))))
        {
            self.repairs.stale.push(id);
            return false;
        }
        if imported {
            self.repairs.checked.push(id);
        }
        true
    }

    /// The caller has already validated imported rows separately. Keep channel and target
    /// information from storage when a purged body's header is all we have.
    pub fn compact(&mut self, id: String, wire: &Value, info: Metadata) -> Value {
        let mut m = wire::content_ev(&id, wire);
        if m.c.is_none() {
            self.repairs.bodiless.push(id.clone());
            if info.evicted {
                self.repairs.evicted.push(id.clone());
            }
            if info.chan.is_some() || info.target.is_some() {
                let mut c = Map::new();
                for (key, value) in [
                    ("ch", info.chan),
                    ("target", info.target),
                    ("thread", info.thread),
                ] {
                    if let Some(v) = value {
                        c.insert(key.into(), v.into());
                    }
                }
                m.c = Some(c);
            }
        }
        self.seals.observe(Stored {
            dev: m.dev.to_string(),
            id,
            seq: m.seq,
            kind: m.t.to_string(),
            previous: m.cprev.as_deref().map(str::to_owned),
            held: m.cprev.as_deref().is_some_and(|id| self.held.contains(id)),
            vouched: info.vouched,
            quantum: rules::quantum_rules(Some(self.rules)),
        });
        wire::content_json(&wire::trim_content(m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_depends_on_the_signed_layer_and_recorded_rules() {
        let mut load = Load::new("r".into(), 6);
        for (id, imported, content, under, admitted, verify) in [
            ("acl", false, false, None, true, false),
            ("absent", false, false, Some(6.), false, true),
            ("older", false, true, Some(5.), true, true),
            ("current", false, true, Some(6.), false, false),
            ("incoming", true, true, Some(6.), true, true),
        ] {
            assert_eq!(
                load.record(id.into(), imported, content, under, admitted),
                verify
            );
        }
        assert_eq!(
            load.repairs.imported,
            [
                ("absent".into(), false),
                ("older".into(), true),
                ("incoming".into(), true)
            ]
        );
        let mut earlier = Load::new("old".into(), 2);
        assert!(!earlier.record("x".into(), false, true, None, false));
        assert!(earlier.record("y".into(), true, true, None, false));
        assert_eq!(earlier.repairs.imported, [("y".into(), false)]);
    }

    #[test]
    fn stale_or_invalid_evidence_cannot_replace_a_whole_event() {
        let mut load = Load::new("r".into(), 6);
        load.record("a".into(), false, false, None, true);
        assert!(!load.header("a".into(), false, None));
        assert!(!load.header("bad".into(), true, Some(&json!({}))));
        assert!(load.header("id-only".into(), true, None));
        assert_eq!(load.repairs.stale, ["a", "bad"]);
        assert_eq!(load.repairs.checked, ["id-only"]);
    }

    #[test]
    fn unsealed_bodies_are_indexed_without_sending_message_text_to_the_evaluator() {
        let mut load = Load::new("r".into(), 6);
        let held = json!({"ev":{"t":"msg","dev":"d","seq":3},"c":{"ch":"c","body":"private"}});
        load.record("m".into(), false, true, Some(6.), false);
        let m = load.compact("m".into(), &held, Metadata::default());
        assert_eq!(m["c"], json!({"ch":"c","forum_text":true}));
        let bare = json!({"ev":{"t":"msg","dev":"d","seq":4,"cprev":"m"},"c":null});
        let info =
            serde_json::from_value(json!({"chan":"c","thread":"t","evicted":true,"vouched":true}))
                .unwrap();
        let b = load.compact("bare".into(), &bare, info);
        assert_eq!(b["c"], json!({"ch":"c","thread":"t"}));
        assert_eq!(load.repairs.bodiless, ["bare"]);
        assert_eq!(load.repairs.evicted, ["bare"]);
        assert_eq!(load.seals.restore(), [("d", "m", 4)]);
    }
}
