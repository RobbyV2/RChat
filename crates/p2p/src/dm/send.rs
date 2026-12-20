//! Construct the unsigned DM event from the room frontier and a permitted draft.
use crate::{
    history::dag::Head,
    proto::content::{self, fit_content, fit_forward},
};
use rchat_content::{mentions::mentions_any, timers::is_timer};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Header<'a> {
    pub prev: Vec<&'a str>,
    pub depth: i64,
    pub signed_ms: i64,
}

pub fn header(heads: &[Head], now: i64, after: Option<i64>) -> Header<'_> {
    let parents = &heads[..heads.len().min(content::PREV)];
    let signed_ms = after.map_or(now, |t| {
        t.saturating_add(1)
            .clamp(now, now.saturating_add(content::FUTURE_MS))
    });
    Header {
        prev: parents.iter().map(|h| h.id.as_str()).collect(),
        depth: parents
            .iter()
            .map(|h| h.depth)
            .max()
            .map_or(0, |d| d.saturating_add(1)),
        signed_ms,
    }
}

pub fn mentions(text: &str, names: &[String]) -> bool {
    mentions_any(text, names)
}

/// The caller supplies only permitted features, visible previews and, if present, a poll
/// prepared against the exact signed time. Never add mentions or a timer to a forward.
pub fn draft(msg: &Value, peer: &str, names: &[String]) -> Value {
    let mut out = json!({"body":msg["body"]});
    for field in ["thread", "reply"] {
        if msg[field].as_str().is_some_and(|id| !id.is_empty()) {
            out[field] = msg[field].clone();
        }
    }
    if out.get("reply").is_some() && msg["quiet"] == true {
        out["noping"] = Value::Bool(true)
    }
    let list = |key: &str| msg[key].as_array().is_some_and(|a| !a.is_empty());
    if list("att") {
        out["att"] = msg["att"].clone()
    }
    if msg["fwd"].is_object() {
        out["fwd"] = msg["fwd"].clone();
    } else {
        if msg["exp"].as_f64().is_some_and(is_timer) {
            out["exp"] = msg["exp"].clone()
        }
        if list("emb") {
            out["emb"] = msg["emb"].clone()
        }
        if !peer.is_empty() && mentions(msg["body"].as_str().unwrap_or_default(), names) {
            out["mentions"] = json!([peer]);
        }
        if msg["poll"].is_object() {
            out["poll"] = msg["poll"]["def"].clone();
            out["body"] = msg["poll"]["question"].clone();
            return out;
        }
        if list("prev") {
            out["prev"] = msg["prev"].clone()
        }
    }
    let fitted = fit_forward(out);
    fit_content(fitted.clone()).unwrap_or(fitted)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frontier_and_signed_time_are_bounded() {
        let heads: Vec<_> = (0..20)
            .map(|i| Head {
                id: i.to_string(),
                depth: i,
            })
            .collect();
        let next = header(&heads, 77, Some(i64::MAX));
        assert_eq!(next.depth, 10);
        assert_eq!(next.signed_ms, 77 + content::FUTURE_MS);
        assert_eq!(next.prev.len(), content::PREV);
        assert_eq!(header(&[], 77, Some(8)).depth, 0);
    }
    #[test]
    fn timers_quiet_replies_mentions_and_forwards_have_one_wire_shape() {
        let mut m = json!({"body":"Hey @Bob","exp":300,"reply":"abc","quiet":true,"thread":"root"});
        let names = ["BOB".into()];
        let body = draft(&m, "peer", &names);
        assert_eq!(
            body,
            json!({"body":"Hey @Bob","exp":300,"reply":"abc","noping":true,"thread":"root","mentions":["peer"]})
        );
        m["fwd"] = json!({"body":"sent"});
        let copy = draft(&m, "peer", &names);
        assert!(copy.get("mentions").is_none() && copy.get("exp").is_none());
        assert!(!mentions("`@bob` @Bobbi a@bob", &names));
    }
}
