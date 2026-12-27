//! Opt-in message-stream delivery. Placement is never a membership or a
//! channel grant. A handover is scoped to one session, tab, group and server.
//! The shared follower is never repositioned by a client frame.

mod leases;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::Utf8Bytes;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{OWN_STREAMS_MAX, Runtime, streams::server};
use crate::fanout::Fanned;
use crate::state::AppState;
use crate::ws::WsEvent;
pub(crate) use leases::{Binding, Registry, Seat};

pub(crate) const MAX_SERVERS: usize = 1_000;
const MAX_REPLAY: usize = 1_000;
const COOLDOWN: Duration = Duration::from_secs(10);
const WINDOW: Duration = Duration::from_secs(60);

/// Positions only compare on the same stream, identified by the containing
/// handover or socket. Require canonical Redis ids, never a read cursor like $.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub(crate) struct Id(u64, u64);

impl Id {
    pub(crate) fn parse(s: &str) -> Option<Self> {
        let (ms, seq) = s.split_once('-')?;
        let part = |v: &str| {
            if v.len() > 20
                || (v.starts_with('0') && v.len() > 1)
                || !v.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            v.parse::<u64>().ok()
        };
        Some(Self(part(ms)?, part(seq)?))
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}-{}", self.0, self.1)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Position {
    pub(crate) group: Option<String>,
    pub(crate) id: Id,
}

impl Position {
    pub(crate) fn event(ev: &WsEvent, group: Option<&str>, id: &str) -> Option<Self> {
        server(ev)?;
        match ev {
            WsEvent::MessageUpdated {
                channel_id,
                dm_users,
                update,
                ..
            } => {
                if channel_id.is_none() || !dm_users.is_empty() {
                    return None;
                }
                if let crate::ws::Updated::Full { message } = update
                    && (message.channel_id != *channel_id || message.dm_id.is_some())
                {
                    return None;
                }
            }
            _ => {
                let at = ev.at()?;
                if at.channel_id.is_none() || at.dm_id.is_some() || at.dm_users.is_some() {
                    return None;
                }
                if let WsEvent::Message { message, .. } = ev
                    && (message.channel_id != at.channel_id || message.dm_id.is_some())
                {
                    return None;
                }
            }
        }
        Some(Self {
            group: group.map(str::to_owned),
            id: Id::parse(id)?,
        })
    }

    /// Only annotate the already authorized and rewritten client object.
    /// Never serialize the bus copy, which can include routing-only fields.
    pub(crate) fn annotate(&self, frame: Utf8Bytes) -> Utf8Bytes {
        let Some(body) = frame.as_str().strip_suffix('}') else {
            return frame;
        };
        let stream = self
            .group
            .as_ref()
            .map_or_else(|| "main".into(), |key| format!("g:{key}"));
        let at = json!({"stream":stream,"id":self.id.to_string()});
        format!(r#"{body},"at":{at}}}"#).into()
    }
}

pub(crate) fn tab(raw: &str, caps: &[String]) -> Option<String> {
    #[derive(Deserialize)]
    struct Tab {
        tab: String,
    }
    if !caps.iter().any(|cap| cap == "groups") {
        return None;
    }
    let tab = serde_json::from_str::<Tab>(raw).ok()?.tab;
    (tab.len() == 22
        && tab
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
    .then_some(tab)
}

type Membership = BTreeMap<String, String>;

#[derive(Default)]
struct Offer {
    // Configured own streams remain valid during a local gate or pool fallback.
    configured: Membership,
    active: HashSet<String>,
}

impl Runtime {
    pub(crate) fn configured(&self, key: &str) -> bool {
        let v = self.view.read().unwrap();
        v.bus && v.catalog.groups.get(key).is_some_and(|g| g.own())
    }

    pub(crate) fn revision(&self) -> i64 {
        self.view.read().unwrap().catalog.revision
    }

    pub(crate) fn restrict(&self, key: &str, members: &mut HashSet<String>) {
        self.restrict_tracking(key, members, |_| false);
    }

    /// Only a socket already carrying a server can keep it through the move
    /// window. A fresh handshake reveals only current assignments.
    pub(crate) fn restrict_tracking(
        &self,
        key: &str,
        members: &mut HashSet<String>,
        prior: impl Fn(&str) -> bool,
    ) {
        let v = self.view.read().unwrap();
        members.retain(|s| {
            v.catalog.servers.get(s).is_some_and(|g| g == key)
                || (prior(s) && v.previous.contains_key(&(s.clone(), key.to_owned())))
        });
    }

    fn offer(&self, members: &HashSet<String>, waiting: &HashSet<String>) -> Offer {
        let v = self.view.read().unwrap();
        let mut offer = Offer::default();
        if !v.bus || v.catalog.groups.is_empty() {
            return offer;
        }
        for name in members.difference(waiting) {
            let Some(key) = v.catalog.servers.get(name) else {
                continue;
            };
            if v.catalog.groups.get(key).is_some_and(|g| g.own()) {
                offer.configured.insert(name.clone(), key.clone());
                if v.pools.get(key).is_some_and(|p| p.own) {
                    offer.active.insert(key.clone());
                }
                if offer.configured.len() > MAX_SERVERS {
                    return Offer::default();
                }
            }
        }
        offer
    }

    fn matches(&self, key: &str, name: &str) -> bool {
        let v = self.view.read().unwrap();
        v.catalog.servers.get(name).is_some_and(|g| g == key)
            && v.catalog.groups.get(key).is_some_and(|g| g.own())
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Control {
    GroupReady {
        group: String,
        servers: Vec<String>,
        from: String,
    },
    GroupFallback {
        group: String,
        after: Option<String>,
    },
}

impl Control {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        if !text.contains("group_") {
            return None;
        }
        serde_json::from_str(text).ok()
    }
}

pub(crate) enum Fallback {
    Nothing,
    Replay(Vec<Arc<Fanned>>),
    Resync(Vec<String>),
}

#[derive(Default)]
struct Hand {
    above: BTreeMap<String, Id>,
    dropped: Option<Id>,
    verified: Option<Instant>,
}

pub(crate) struct Main {
    binding: Binding,
    offer: Offer,
    handed: HashMap<String, Hand>,
    // Keep only references to entries this particular socket actually withheld.
    // Their payloads are shared across all recipients. No client can expand
    // this replay range, force a Redis scan or rewind another socket.
    held: VecDeque<Arc<Fanned>>,
    cooldown: HashMap<String, Instant>,
    moving: HashMap<String, Instant>,
}

impl Main {
    pub(crate) fn open(
        binding: Binding,
        rt: &Runtime,
        members: &HashSet<String>,
        waiting: &HashSet<String>,
    ) -> (Self, Value) {
        let offer = rt.offer(members, waiting);
        let mut groups = BTreeMap::<&str, Vec<&str>>::new();
        for (name, key) in &offer.configured {
            if offer.active.contains(key) {
                groups.entry(key).or_default().push(name);
            }
        }
        let groups: Vec<_> = groups
            .into_iter()
            .map(|(key, servers)| json!({"key":key,"servers":servers}))
            .collect();
        let hello = json!({"type":"hello","placement":{"groups":groups}});
        (
            Self {
                binding,
                offer,
                handed: HashMap::new(),
                held: VecDeque::new(),
                cooldown: HashMap::new(),
                moving: HashMap::new(),
            },
            hello,
        )
    }

    pub(crate) fn changes(
        &mut self,
        rt: &Runtime,
        members: &HashSet<String>,
        waiting: &HashSet<String>,
    ) -> Vec<Value> {
        let next = rt.offer(members, waiting);
        let now = Instant::now();
        let mut notices = Vec::new();
        self.moving.retain(|_, until| *until > now);
        self.cooldown.retain(|_, until| *until > now);
        if self
            .offer
            .configured
            .keys()
            .any(|s| !members.contains(s) || waiting.contains(s))
        {
            self.held.retain(|f| {
                server(&f.ev).is_some_and(|s| members.contains(s) && !waiting.contains(s))
            });
        }
        for (name, old) in &self.offer.configured {
            if next.configured.get(name) == Some(old) {
                continue;
            }
            self.moving.insert(name.clone(), now + WINDOW);
            if let Some(hand) = self.handed.get_mut(old) {
                hand.above.remove(name);
            }
            if members.contains(name)
                && !next
                    .configured
                    .get(name)
                    .is_some_and(|key| next.active.contains(key))
            {
                notices.push(json!({"type":"placement_changed","server":name,"group":null,"realtime":"shared"}));
            }
        }
        let mut removed = HashSet::new();
        for key in self.offer.configured.values() {
            if !rt.configured(key) && removed.insert(key) {
                notices.push(json!({"type":"placement_changed","group":key,"realtime":"shared"}));
            }
        }
        for (name, key) in &next.configured {
            if self.offer.configured.get(name) != Some(key) && next.active.contains(key) {
                self.moving.insert(name.clone(), now + WINDOW);
                notices.push(
                    json!({"type":"placement_changed","server":name,"group":key,"realtime":"own"}),
                );
            }
        }
        for key in next.active.difference(&self.offer.active) {
            if self.offer.configured.values().any(|k| k == key) {
                notices.push(json!({"type":"placement_changed","group":key,"realtime":"own"}));
            }
        }
        self.offer = next;
        self.handed.retain(|key, hand| {
            !hand.above.is_empty()
                || self
                    .held
                    .iter()
                    .any(|f| f.position.as_ref().and_then(|p| p.group.as_ref()) == Some(key))
        });
        notices
    }

    /// Stop withholding without throwing away the previous socket's
    /// in-flight entries. A later fallback can still recover those.
    pub(crate) fn decline(&mut self, key: &str) {
        if let Some(hand) = self.handed.get_mut(key) {
            hand.above.clear();
        }
    }

    /// Recheck one due handover per tick. An abandoned client or a Redis
    /// outage must not keep delivery suppressed indefinitely. An in-flight
    /// fallback still owns its original replay window after this check.
    pub(crate) async fn recheck(&mut self, state: &AppState) -> Vec<String> {
        let Some((key, hand)) = self.handed.iter_mut().find(|(_, h)| {
            !h.above.is_empty()
                && h.verified
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(45))
        }) else {
            return Vec::new();
        };
        let names: Vec<_> = hand.above.keys().cloned().collect();
        let from = hand.above.values().copied().max().unwrap_or_default();
        if state.hub.ready() && self.binding.verifies(state, key, &names, from).await {
            hand.verified = Some(Instant::now());
            Vec::new()
        } else {
            hand.above.clear();
            names
        }
    }

    pub(crate) async fn ready(
        &mut self,
        state: &AppState,
        key: &str,
        servers: &[String],
        from: &str,
    ) -> bool {
        if servers.is_empty()
            || servers.len() > MAX_SERVERS
            || !state.hub.ready()
            || !state.hub.placement().configured(key)
            || !servers
                .iter()
                .all(|name| self.offer.configured.get(name).is_some_and(|k| k == key))
        {
            return false;
        }
        let Some(from) = Id::parse(from) else {
            return false;
        };
        if !self.binding.verifies(state, key, servers, from).await {
            return false;
        }
        let Some(here) = state.hub.group_position(key) else {
            return false;
        };
        self.hand(key, servers, from, here)
    }

    fn hand(&mut self, key: &str, servers: &[String], from: Id, here: Id) -> bool {
        if self.handed.len() >= OWN_STREAMS_MAX && !self.handed.contains_key(key) {
            return false;
        }
        let hand = self.handed.entry(key.to_owned()).or_default();
        hand.verified = Some(Instant::now());
        for s in servers {
            hand.above.entry(s.clone()).or_insert(from.max(here));
        }
        true
    }

    pub(crate) fn withhold(&mut self, rt: &Runtime, entry: &Arc<Fanned>) -> bool {
        let Some(Position {
            group: Some(key),
            id,
        }) = &entry.position
        else {
            return false;
        };
        let Some(name) = server(&entry.ev) else {
            return false;
        };
        let Some(low) = self
            .handed
            .get(key)
            .filter(|h| {
                h.verified
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(90))
            })
            .and_then(|h| h.above.get(name))
        else {
            return false;
        };
        if id <= low
            || self
                .moving
                .get(name)
                .is_some_and(|until| *until > Instant::now())
            || !rt.matches(key, name)
        {
            return false;
        }
        if self.held.len() >= MAX_REPLAY
            && let Some(old) = self.held.pop_front()
            && let Some(Position { group: Some(k), id }) = &old.position
            && let Some(hand) = self.handed.get_mut(k)
        {
            hand.dropped = Some(*id);
        }
        self.held.push_back(entry.clone());
        true
    }

    pub(crate) fn fallback(&mut self, key: &str, after: Option<&str>) -> Fallback {
        let Some(hand) = self.handed.remove(key) else {
            return Fallback::Nothing;
        };
        let mut replay = Vec::new();
        let after = after.map(Id::parse);
        self.held.retain(|entry| {
            let Some(Position { group: Some(k), id }) = &entry.position else {
                return false;
            };
            if k != key {
                return true;
            }
            if let Some(Some(after)) = after
                && *id > after
            {
                replay.push(entry.clone());
            }
            false
        });
        let Some(after) = after else {
            return Fallback::Nothing;
        };
        let now = Instant::now();
        let too_soon = self
            .cooldown
            .insert(key.to_owned(), now + COOLDOWN)
            .is_some_and(|until| until > now);
        if too_soon || after.is_none() || hand.dropped.is_some_and(|id| Some(id) > after) {
            return Fallback::Resync(hand.above.into_keys().collect());
        }
        Fallback::Replay(replay)
    }

    pub(crate) fn reset(&mut self) {
        self.handed.clear();
        self.held.clear();
    }
}
