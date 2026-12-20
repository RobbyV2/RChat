//! Decisions made under the local device lock, before signing the next server event.
use crate::acl::limits::AGREED;
use crate::history::dag::Chain;
use crate::proto::{
    bytes::trim,
    content::FUTURE_MS,
    event2::{ChainFields, PREV},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub fn refusal(
    kind: &str,
    acl: bool,
    conflict: bool,
    upgraded: bool,
    verifying: bool,
) -> Option<&'static str> {
    if conflict {
        Some("conflict")
    } else if upgraded && kind != "leave" {
        Some("transferred")
    } else if acl && verifying && !matches!(kind, "join" | "mark" | "leave") {
        Some("verifying")
    } else {
        None
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    ap: Vec<String>,
    iprev: Option<String>,
    aprev: Option<String>,
    acl_seq: i64,
    seq: i64,
}

impl Plan {
    fn next(&self, chain: Option<&Chain>) -> i64 {
        chain.map_or(-1, |c| c.seq).max(self.seq) + 1
    }
    /// A missing local predecessor means backfill unless the evaluator knows even later
    /// events by the same device. In that case another copy is signing, so stop immediately.
    pub fn action(&self, chain: Option<&Chain>, content: bool) -> &'static str {
        if self.ap.is_empty() {
            return "unknown";
        }
        if let Some(c) = chain
            && c.aprev.is_some()
            && c.aprev != self.aprev
        {
            return if self.acl_seq > c.seq {
                "conflict"
            } else {
                "sync"
            };
        }
        if content && self.next(chain) - self.acl_seq > AGREED.w4 {
            "mark"
        } else {
            "sign"
        }
    }
    pub fn fields(self, chain: Option<Chain>, heads: Option<Vec<String>>) -> ChainFields {
        let seq = self.next(chain.as_ref());
        let mut fields = ChainFields {
            seq,
            ap: Some(self.ap),
            ..ChainFields::default()
        };
        if let Some(mut heads) = heads {
            heads.truncate(PREV);
            fields.prev = Some(heads);
            fields.cprev = chain.and_then(|c| c.cprev);
        } else {
            fields.aprev = self.aprev;
            fields.iprev = self.iprev;
        }
        fields
    }
}
pub fn signed_ms(now: f64, parent: f64, after: Option<f64>) -> f64 {
    now.max(parent)
        .max(after.map_or(0., |t| (t + 1.).min(now + FUTURE_MS as f64)))
}

/// Only the register's changed fields are replaced. Preserve extensions set by a newer
/// client when editing a role, a separator or the room's storage policy.
pub fn store(mut current: Value, on: bool, earlier: bool) -> Value {
    if !current.is_object() {
        current = json!({})
    }
    current.as_object_mut().unwrap().remove("earlier");
    current["on"] = json!(on);
    if on && earlier {
        current["earlier"] = Value::Bool(true);
    }
    current
}
pub(super) fn extra(value: &Value) -> Value {
    value
        .get("extra")
        .filter(|v| v.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}))
}
pub fn separator(id: &str, row: &Value) -> Value {
    let mut out = extra(row);
    out["id"] = json!(id);
    for key in ["label", "cat", "pos"] {
        if let Some(value) = row.get(key) {
            out[key] = value.clone();
        }
    }
    if row["style"].as_str().is_some_and(|s| !s.is_empty()) {
        out["style"] = row["style"].clone();
    }
    out
}
pub fn role_meta(id: &str, row: &Value, patch: &Value, max: usize) -> Value {
    let mut out = extra(row);
    out["role"] = json!(id);
    let name = trim(
        patch["name"]
            .as_str()
            .or_else(|| row["name"].as_str())
            .unwrap_or(""),
    )
    .chars()
    .take(max)
    .collect::<String>();
    if !name.is_empty() {
        out["name"] = json!(name);
    }
    if let Some(color) = patch
        .get("color")
        .or_else(|| row.get("color"))
        .filter(|v| v.is_number())
    {
        out["color"] = color.clone();
    }
    if let Some(d) = patch.get("disappear_seconds") {
        out["disappear_seconds"] = d.clone();
    }
    for key in ["ment", "icon", "hoist", "tint", "dpos"] {
        if let Some(value) = patch.get(key).or_else(|| row.get(key)) {
            out[key] = if key == "icon" && value.is_null() {
                json!("")
            } else {
                value.clone()
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn plan(seq: i64) -> Plan {
        Plan {
            ap: vec!["head".into()],
            iprev: Some("identity".into()),
            aprev: Some("a".into()),
            acl_seq: 3,
            seq,
        }
    }
    #[test]
    fn a_fork_requires_intervention_and_a_gap_requires_backfill() {
        let mut chain = Chain {
            seq: 2,
            aprev: Some("other".into()),
            cprev: None,
        };
        assert_eq!(plan(3).action(Some(&chain), true), "conflict");
        chain.seq = 4;
        assert_eq!(plan(3).action(Some(&chain), false), "sync");
        chain.aprev = Some("a".into());
        assert_eq!(plan(502).action(Some(&chain), true), "sign");
        assert_eq!(plan(503).action(Some(&chain), true), "mark");
        assert_eq!(plan(503).action(Some(&chain), false), "sign");
    }
    #[test]
    fn content_and_acl_positions_do_not_leak_into_each_other() {
        let c = Chain {
            seq: 8,
            cprev: Some("before".into()),
            aprev: None,
        };
        let fields = plan(4).fields(Some(c), Some(vec!["x".into(); 24]));
        assert_eq!(fields.seq, 9);
        assert!(fields.aprev.is_none() && fields.iprev.is_none());
        assert_eq!(fields.cprev.as_deref(), Some("before"));
        assert_eq!(fields.prev.unwrap().len(), PREV);
        let fields = plan(4).fields(None, None);
        assert_eq!(fields.iprev.as_deref(), Some("identity"));
        assert!(fields.prev.is_none() && fields.cprev.is_none());
        assert_eq!(signed_ms(10., 12., Some(20.)), 21.);
        assert_eq!(
            signed_ms(10., 12., Some(f64::INFINITY)),
            10. + FUTURE_MS as f64
        );
    }
    #[test]
    fn older_clients_keep_extensions_and_honor_explicit_clears() {
        let r = json!({"name":"  🚲abc","icon":"x","color":5,"extra":{"glow":true},"ment":false});
        assert_eq!(
            role_meta("r", &r, &json!({"icon":null,"color":null,"dpos":null}), 2),
            json!({"role":"r","name":"🚲a","icon":"","glow":true,"dpos":null,"ment":false})
        );
        assert_eq!(
            store(json!({"x":1,"earlier":true}), false, true),
            json!({"x":1,"on":false})
        );
    }
}
