//! Invites passed between members and the local cost of admitting a joiner. Capacity is
//! per admitting device. The room serializes each decision through the add's commit.
use super::links::{Links, Membership};
use crate::proto::{
    bytes::{b64u, bytes_of, from_b64u, trim},
    canonical::canonical_bytes,
};
use rchat_crypto::hash::sha256;
use rchat_place::listing::{NAME_MAX, PEERS_MAX, peer_ok};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LINK: &str = "rcl1.";
const CODE: &str = "rci1.";

pub fn encode(value: &Value, link: bool) -> Option<String> {
    let prefix = if link { LINK } else { CODE };
    Some(format!("{prefix}{}", b64u(&canonical_bytes(value)?)))
}

pub fn hash(secret: &str) -> Option<String> {
    Some(b64u(&sha256(&bytes_of::<16>(secret)?)))
}

/// Ignore extensions. A malformed optional landing must not invalidate an otherwise
/// usable invitation. A room link never carries a code or secret into the client.
pub fn parse(text: &str, link: bool) -> Option<Value> {
    let raw = trim(text).strip_prefix(if link { LINK } else { CODE })?;
    let bytes = from_b64u(raw)?;
    let x: Value =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes)).ok()?;
    let peers = x.get("peers")?.as_array()?;
    if x.get("v")?.as_f64()? != 1.
        || x.get("name")?.as_str()?.chars().count() > NAME_MAX
        || peers.len() > PEERS_MAX
        || !peers.iter().all(|p| p.as_str().is_some_and(peer_ok))
    {
        return None;
    }
    bytes_of::<32>(x.get("room")?.as_str()?)?;
    let mut out = json!({"v":1,"room":x["room"],"name":x["name"],"peers":peers});
    if !link {
        bytes_of::<16>(x.get("secret")?.as_str()?)?;
        out["secret"] = x["secret"].clone();
        if let Some(id) = x.get("code") {
            bytes_of::<32>(id.as_str()?)?;
            out["code"] = id.clone();
        }
        if let (Some(ch), Some(name)) = (x["ch"].as_str(), x["chn"].as_str())
            && (1..=64).contains(&ch.encode_utf16().count())
            && name.chars().count() <= NAME_MAX
        {
            out["ch"] = json!(ch);
            out["chn"] = json!(name);
        }
    }
    Some(out)
}

#[derive(Default)]
struct Usage {
    adds: Vec<f64>,
    lapses: usize,
    until: f64,
}

struct Pending {
    code: String,
    until: f64,
    // A pre-existing invitation grants temporary sync too, but is not ours to revoke.
    signed: Option<(String, f64)>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    ik: String,
    code: Option<String>,
    max: Option<usize>,
    paused: bool,
    per_code: usize,
    per_room: usize,
    per_hour: usize,
}

#[derive(Default)]
pub struct Invites {
    pending: BTreeMap<String, Pending>,
    usage: BTreeMap<String, Usage>,
}

impl Invites {
    pub fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub fn syncing(&self, ik: &str, now: f64) -> bool {
        self.pending.get(ik).is_some_and(|p| now < p.until)
    }

    pub fn paused(&self, code: &str, now: f64) -> bool {
        self.usage.get(code).is_some_and(|u| now < u.until)
    }

    // Joined members no longer cost an hourly slot. A ban stops ACL sync immediately.
    pub fn settle(&mut self, links: &Links) {
        self.pending.retain(|ik, p| match links.membership(ik) {
            Some(Membership::Ban) => false,
            Some(Membership::Join) => {
                if let Some(u) = self.usage.get_mut(&p.code) {
                    u.lapses = 0;
                    if let Some((_, at)) = p.signed
                        && let Some(i) = u.adds.iter().position(|&t| t == at)
                    {
                        u.adds.swap_remove(i);
                    }
                }
                false
            }
            _ => true,
        });
    }

    /// A pending slot is busy, a completed use is permanent for as long as the ACL counts
    /// it. A retry by the same member can fetch the original invitation again.
    pub fn decide(&mut self, links: &Links, q: Request, now: f64) -> &'static str {
        self.settle(links);
        let member = links.membership(&q.ik);
        if member == Some(Membership::Join) {
            return "joined";
        }
        let code = q.code.as_deref().unwrap_or("link");
        let used = q.max.map(|_| links.uses(code)).unwrap_or(0);
        if q.max.is_some_and(|n| used >= n) {
            return "used";
        }
        if member == Some(Membership::Ban) {
            return "banned";
        }
        if q.paused {
            return "paused";
        }
        if !self.pending.contains_key(&q.ik) {
            let pending = self.pending.values().filter(|p| p.code == code).count();
            if self.pending.len() >= q.per_room
                || (q.code.is_some() && pending >= q.per_code)
                || q.max.is_some_and(|n| pending + used >= n)
            {
                return "busy";
            }
        }
        if member == Some(Membership::Invite) {
            return "existing";
        }
        let usage = self.usage.entry(code.to_owned()).or_default();
        usage.adds.retain(|&at| now - at < 3_600_000.);
        if now < usage.until || usage.adds.len() >= q.per_hour {
            return "busy";
        }
        "post"
    }

    /// Record the slot only after a successful commit. On a failed write no state is owed.
    pub fn posted(
        &mut self,
        ik: String,
        code: Option<String>,
        add: Option<String>,
        now: f64,
        ttl: f64,
    ) {
        let code = code.unwrap_or_else(|| "link".into());
        if let Some(add) = add {
            self.usage.entry(code.clone()).or_default().adds.push(now);
            self.pending.insert(
                ik,
                Pending {
                    code,
                    until: now + ttl,
                    signed: Some((add, now)),
                },
            );
        } else {
            self.pending.entry(ik).or_insert(Pending {
                code,
                until: now + ttl,
                signed: None,
            });
        }
    }

    /// Consider a single withdrawal at a time so the host can read the next member's
    /// current add after the previous withdrawal is stored.
    pub fn due(&self, now: f64) -> Option<&str> {
        self.pending
            .iter()
            .find(|(_, p)| p.until <= now)
            .map(|(ik, _)| ik.as_str())
    }

    pub fn lapse(
        &mut self,
        ik: &str,
        adds: &[String],
        now: f64,
        limit: usize,
        pause: f64,
    ) -> &'static str {
        let Some(p) = self.pending.remove(ik) else {
            return "skip";
        };
        let Some((add, _)) = p.signed else {
            return "skip";
        };
        if !adds.contains(&add) {
            return "skip";
        }
        let usage = self.usage.entry(p.code).or_default();
        usage.lapses += 1;
        if usage.lapses >= limit {
            usage.until = now + pause;
            usage.lapses = 0;
            "pause"
        } else {
            "withdraw"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn links(members: Value) -> Links {
        Links::new(serde_json::from_value(json!({"me":"a","joining":false,"legacy":false,"members":members,"old":[],"carried":[]})).unwrap())
    }
    fn request(ik: &str, max: Option<usize>) -> Request {
        Request {
            ik: ik.into(),
            code: Some("c".into()),
            max,
            paused: false,
            per_code: 4,
            per_room: 8,
            per_hour: 1,
        }
    }
    #[test]
    fn compatible_links_and_optional_landing() {
        let room = b64u(&[12; 32]);
        let secret = b64u(&[4; 16]);
        let peer = "rcp-abcdefghijklmnopqrstuvwxyz-2";
        let mut v = json!({"v":1,"name":"☀","room":room,"secret":secret,"peers":[peer],"extra":true,"ch":"📬".repeat(33),"chn":"Mail"});
        let code = encode(&v, false).unwrap();
        let link = encode(&v, true).unwrap();
        assert!(parse(&code, true).is_none());
        assert_eq!(
            parse(&format!(" {link}\n"), true).unwrap(),
            json!({"v":1,"name":"☀","room":room,"peers":[peer]})
        );
        let parsed = parse(&code, false).unwrap();
        assert_eq!(parsed["secret"], secret);
        assert!(parsed.get("ch").is_none() && parsed.get("extra").is_none());
        v["ch"] = json!("📬".repeat(32));
        assert_eq!(
            parse(&encode(&v, false).unwrap(), false).unwrap()["chn"],
            "Mail"
        );
        v["code"] = Value::Null;
        assert!(parse(&encode(&v, false).unwrap(), false).is_none());
        v["peers"] = json!(vec![peer; 5]);
        assert!(parse(&encode(&v, true).unwrap(), true).is_none());
    }
    #[test]
    fn retries_do_not_consume_another_slot_and_join_frees_the_hourly_slot() {
        let mut inv = Invites::default();
        let current = links(json!([{"ik":"b","m":"invite"}]));
        inv.posted("b".into(), Some("c".into()), Some("id".into()), 10., 20.);
        assert_eq!(inv.decide(&current, request("b", Some(1)), 12.), "existing");
        assert_eq!(inv.decide(&current, request("d", Some(1)), 12.), "busy");
        let next = links(json!([{"ik":"b","m":"join","codeId":"c"}]));
        assert_eq!(inv.decide(&next, request("d", Some(1)), 12.), "used");
        assert_eq!(inv.decide(&next, request("d", Some(2)), 12.), "post");
        assert!(!inv.syncing("b", 13.));
    }
    #[test]
    fn lapse_does_not_withdraw_someone_elses_invite_or_a_replacement() {
        let mut inv = Invites::default();
        inv.posted("b".into(), None, None, 10., 20.);
        inv.posted("c".into(), None, Some("old".into()), 10., 20.);
        assert!(inv.due(29.).is_none());
        assert!(!inv.syncing("c", 30.));
        for who in ["b", "c"] {
            assert_eq!(inv.lapse(who, &["new".into()], 30., 1, 500.), "skip");
        }
        assert!(!inv.paused("link", 30.));
    }
}
