use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::Link;
use crate::proto::hashing::{HaveFilter, have_filter};

#[derive(Default)]
pub struct Pulls {
    pub(super) requests: HashMap<u64, Request>,
    pub unavailable: HashSet<String>,
    pub later: HashSet<String>,
    pub held: bool,
    pub pulled: usize,
    exact: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    State,
    History,
    Get,
}

pub(super) struct Request {
    kind: Kind,
    from: Vec<String>,
    limit: usize,
    bulk: bool,
    filtered: bool,
    answer: Option<Answer>,
}

struct Answer {
    count: usize,
    more: bool,
    denied: bool,
}

#[derive(Serialize)]
pub struct Ticket {
    pub rid: u64,
    pub from: Vec<String>,
}

#[derive(Serialize)]
pub struct Get {
    pub rid: u64,
    pub ids: Vec<String>,
}

#[derive(Serialize)]
pub struct Want {
    pub rid: u64,
    pub from: Vec<String>,
    pub have: Vec<String>,
    pub limit: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hf: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub state: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub bulk: bool,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Events {
    Unentitled,
    Volume,
    State,
    History,
}

impl Pulls {
    pub fn pulling(&self) -> bool {
        !self.requests.is_empty()
    }

    pub fn state(&self) -> bool {
        self.requests.values().any(|r| r.kind == Kind::State)
    }

    pub fn getting(&self) -> bool {
        self.requests.values().any(|r| r.kind == Kind::Get)
    }

    pub fn retry(&mut self, ids: Option<Vec<String>>) {
        let ids = ids.unwrap_or_else(|| self.later.iter().cloned().collect());
        for id in ids {
            if self.later.remove(&id) {
                self.unavailable.remove(&id);
            }
        }
    }

    /// A credit remains spent while the host is writing to storage. A failed write still
    /// returns the credit without marking the requested ids unavailable.
    pub fn finish(&mut self, rid: u64, added: Option<usize>) -> Vec<String> {
        let Some(req) = self.requests.remove(&rid) else {
            return Vec::new();
        };
        if let (Some(ans), Some(added)) = (req.answer, added)
            && !ans.denied
        {
            if req.filtered && added == 0 {
                self.exact = true;
                if req.kind != Kind::State {
                    self.pulled = self.pulled.saturating_sub(ans.count);
                }
            } else if ans.count == 0 || (!ans.more && added == 0) {
                self.unavailable.extend(req.from.iter().cloned());
            }
        }
        req.from
    }
}

impl Link {
    fn reserve(&mut self, kind: Kind, from: &[String], limit: usize) -> u64 {
        self.rid += 1;
        self.pulls.requests.insert(
            self.rid,
            Request {
                kind,
                from: from.to_vec(),
                limit,
                bulk: false,
                filtered: false,
                answer: None,
            },
        );
        self.rid
    }

    pub fn at_horizon(&self) -> bool {
        self.pulls.pulled >= self.limits.horizon
    }

    /// Reserve the roots before the asynchronous read of local heads. Other peers walking
    /// the same room use these ids as stop points.
    pub fn begin(&mut self, from: Vec<String>, state: bool, other_walks: usize) -> Option<Ticket> {
        let p = &self.pulls;
        if p.requests.len() >= self.limits.requests
            || p.requests.values().any(|r| r.kind != Kind::Get)
            || if state {
                other_walks >= self.limits.pull_links
            } else {
                self.at_horizon() || p.held
            }
        {
            return None;
        }
        let (kind, limit) = if state {
            (Kind::State, self.limits.want_limit)
        } else {
            (
                Kind::History,
                self.limits.want_limit.min(self.limits.horizon - p.pulled),
            )
        };
        let mut seen = HashSet::new();
        let from: Vec<_> = from
            .into_iter()
            .filter(|id| !p.unavailable.contains(id) && seen.insert(id.clone()))
            .take(self.limits.from_max)
            .collect();
        if from.is_empty() {
            return None;
        }
        Some(Ticket {
            rid: self.reserve(kind, &from, limit),
            from,
        })
    }

    /// A negotiated bulk walk holds the same credit as a history walk. Only that
    /// request can receive the larger answer, even while gets are in flight.
    pub fn begin_bulk(&mut self, from: Vec<String>, limit: usize) -> Option<Ticket> {
        let ticket = self.begin(from, false, 0)?;
        let request = self.pulls.requests.get_mut(&ticket.rid)?;
        request.limit = limit.clamp(1, 2_000);
        request.bulk = true;
        Some(ticket)
    }

    pub fn want(
        &mut self,
        rid: u64,
        mut held: Vec<String>,
        mut others: Vec<String>,
    ) -> Option<Want> {
        let req = self.pulls.requests.get_mut(&rid)?;
        if req.kind == Kind::Get || req.answer.is_some() {
            return None;
        }
        let state = req.kind == Kind::State;
        let max = self.limits.from_max;
        others.truncate(if state { max / 2 } else { 0 });
        let mut have = others;
        req.filtered = self.heads.hf && !self.pulls.exact && held.len() >= 4;
        let hf = req.filtered.then(|| {
            held.truncate(self.limits.heads_max);
            have_filter(&held)
        });
        have.extend(
            held.into_iter()
                .take(if req.filtered { 1 } else { max - have.len() }),
        );
        Some(Want {
            rid,
            state,
            have,
            limit: req.limit,
            bulk: req.bulk,
            from: req.from.clone(),
            hf,
        })
    }

    /// Only advertised heads can become additional stop points. A filter match never
    /// suppresses a root of the walk.
    pub fn expand(
        &self,
        from: Vec<String>,
        mut have: Vec<String>,
        raw: &str,
        state: bool,
    ) -> Option<Vec<String>> {
        let filter = HaveFilter::read(raw)?;
        let peer = if state {
            &self.heads.peer.state
        } else {
            &self.heads.peer.heads
        };
        let mut seen: HashSet<_> = from.into_iter().chain(have.iter().cloned()).collect();
        for id in peer {
            if filter.may_have(id) && seen.insert(id.clone()) {
                have.push(id.clone());
            }
        }
        Some(have)
    }

    pub fn get(&mut self, ids: Vec<String>) -> Option<Get> {
        if self.pulls.requests.len() >= self.limits.requests {
            return None;
        }
        let pending: HashSet<_> = self
            .pulls
            .requests
            .values()
            .filter(|r| r.kind == Kind::Get)
            .flat_map(|r| r.from.iter())
            .collect();
        let ids: Vec<_> = ids
            .into_iter()
            .filter(|id| !self.pulls.unavailable.contains(id) && !pending.contains(id))
            .take(self.limits.get_ids)
            .collect();
        if ids.is_empty() {
            return None;
        }
        Some(Get {
            rid: self.reserve(Kind::Get, &ids, ids.len()),
            ids,
        })
    }

    pub fn events(
        &mut self,
        rid: u64,
        count: usize,
        bytes: usize,
        more: bool,
        denied: bool,
    ) -> Events {
        let Some(req) = self.pulls.requests.get_mut(&rid) else {
            return Events::Unentitled;
        };
        if req.answer.is_some() || count > req.limit {
            return Events::Unentitled;
        }
        let max = if req.bulk {
            960 * 1024
        } else {
            self.limits.response_bytes.saturating_add(4096)
        };
        if bytes > max {
            return Events::Volume;
        }
        let denied = denied && count == 0;
        self.pulls.held |= denied;
        req.answer = Some(Answer {
            count,
            more,
            denied,
        });
        if req.kind == Kind::State {
            Events::State
        } else {
            self.pulls.pulled = self.pulls.pulled.saturating_add(count);
            Events::History
        }
    }
}
