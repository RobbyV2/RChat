//! One link's two frontiers. A delta is committed only if its digest matches. A missed
//! announcement is recoverable by asking for the full lists, without striking the peer.

use std::collections::HashSet;

use crate::proto::bytes::b64u;
use rchat_crypto::hash::sha256;
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontier {
    pub heads: Vec<String>,
    pub state: Vec<String>,
}

impl Frontier {
    pub fn digest(&self) -> String {
        fn sorted(list: &[String]) -> String {
            let mut ids: Vec<_> = list.iter().map(String::as_str).collect();
            ids.sort_unstable_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            format!("{}\n{}", ids.len(), ids.join("\n"))
        }
        let text = format!("{}\n{}", sorted(&self.heads), sorted(&self.state));
        b64u(&sha256(text.as_bytes()))
    }
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Heads {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub heads: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub ha: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hr: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sa: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sr: Vec<String>,
    pub caps: Vec<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ask: bool,
}

fn changes(base: &[String], cur: &[String]) -> (Vec<String>, Vec<String>) {
    fn except(list: &[String], skip: &[String]) -> Vec<String> {
        let held: HashSet<_> = skip.iter().collect();
        list.iter()
            .filter(|id| !held.contains(id))
            .cloned()
            .collect()
    }
    (except(cur, base), except(base, cur))
}

fn applied(base: &[String], add: Vec<String>, remove: Vec<String>) -> Vec<String> {
    let removed: HashSet<_> = remove.into_iter().collect();
    let mut out: Vec<_> = base
        .iter()
        .filter(|id| !removed.contains(*id))
        .cloned()
        .collect();
    for id in add {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

#[derive(Default)]
pub struct Frontiers {
    sent: Option<Frontier>,
    pub peer: Frontier,
    pub hd: bool,
    pub hf: bool,
    pub rs: bool,
    pub cp: bool,
    answered: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub struct Announce {
    pub whole: bool,
    pub ask: bool,
    pub state: bool,
    pub rs: bool,
    pub cp: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    Malformed,
    Ask,
    Current,
    Answer,
}

impl Frontiers {
    pub fn announce(&mut self, mut next: Frontier, max: usize, options: Announce) -> Heads {
        next.heads.truncate(max);
        next.state.truncate(max);
        let mut caps = vec!["hd".to_owned()];
        if options.rs {
            caps.push("rs".to_owned());
        }
        caps.push("hf".to_owned());
        if options.cp {
            caps.push("cp".to_owned());
        }
        let mut msg = Heads {
            hd: Some(next.digest()),
            ask: options.ask,
            caps,
            ..Heads::default()
        };
        let last = self.sent.replace(next);
        let next = self.sent.as_ref().expect("installed");
        if let Some(last) = last.filter(|_| self.hd && !options.whole) {
            let (ha, hr) = changes(&last.heads, &next.heads);
            let (sa, sr) = changes(&last.state, &next.state);
            if ha.len() + hr.len() + sa.len() + sr.len() < next.heads.len() + next.state.len() {
                return Heads {
                    ha,
                    hr,
                    sa,
                    sr,
                    ..msg
                };
            }
        }
        msg.heads = Some(next.heads.clone());
        if options.state {
            msg.state = Some(next.state.clone());
        }
        msg
    }

    pub fn receive(&mut self, msg: Heads, now: f64, max: usize, answer_ms: f64) -> Received {
        for cap in &msg.caps {
            match cap.as_str() {
                "hd" => self.hd = true,
                "hf" => self.hf = true,
                "rs" => self.rs = true,
                _ => {}
            }
        }
        self.cp = msg.caps.iter().any(|c| c == "cp");
        self.peer = if let Some(heads) = msg.heads {
            let state = msg.state.unwrap_or_default();
            if heads.len() > max || state.len() > max {
                return Received::Malformed;
            }
            Frontier { heads, state }
        } else if let Some(digest) = msg.hd {
            let next = Frontier {
                heads: applied(&self.peer.heads, msg.ha, msg.hr),
                state: applied(&self.peer.state, msg.sa, msg.sr),
            };
            if next.heads.len() > max || next.state.len() > max || next.digest() != digest {
                return Received::Ask;
            }
            next
        } else {
            return Received::Malformed;
        };
        if msg.ask && self.answered.is_none_or(|last| now - last >= answer_ms) {
            self.answered = Some(now);
            Received::Answer
        } else {
            Received::Current
        }
    }
}
