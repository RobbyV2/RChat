//! Detector windows. The clock is injected: every call takes the time, in unix seconds.

use crate::eval::{Author, Event, Joins as JoinCount, Stores};
use crate::keywords::normalize;
use crate::model::{Id, Per, Trigger};
use crate::safety::{AuditEntry, trips};
use crate::schedule::{Clock, Day};
use std::collections::{BTreeSet, HashMap, VecDeque};

/// The longest window a rate or duplicates condition may ask for.
pub const WINDOW_MAX: i64 = 3600;
pub const SENDS_KEPT: usize = 20;
pub const TEXTS_KEPT: usize = 10;
pub const JOINS_KEPT: usize = 500;

/// Times as 16-bit second offsets from a base, oldest first.
#[derive(Clone, Copy, Debug)]
struct Offsets<const N: usize> {
    base: i64,
    offsets: [u16; N],
    len: u8,
}

impl<const N: usize> Default for Offsets<N> {
    fn default() -> Offsets<N> {
        Offsets {
            base: 0,
            offsets: [0; N],
            len: 0,
        }
    }
}

impl<const N: usize> Offsets<N> {
    fn times(&self) -> impl Iterator<Item = i64> + '_ {
        self.offsets[..usize::from(self.len)]
            .iter()
            .map(|o| self.base + i64::from(*o))
    }

    /// Makes room for a time and answers the index it goes to and how many of the oldest were
    /// dropped. A time before the newest one counts as the newest, so the times stay in order.
    fn place(&mut self, now: i64) -> (usize, usize) {
        let now = self.times().last().map_or(now, |newest| newest.max(now));
        let mut dropped = 0;
        if self.len == 0 {
            self.base = now;
        }
        if now - self.base > i64::from(u16::MAX) {
            let base = now - WINDOW_MAX;
            let kept: Vec<i64> = self.times().filter(|t| *t >= base).collect();
            dropped = usize::from(self.len) - kept.len();
            for (slot, t) in self.offsets.iter_mut().zip(&kept) {
                *slot = (t - base) as u16;
            }
            self.len = kept.len() as u8;
            self.base = base;
        }
        if usize::from(self.len) == N {
            self.offsets.copy_within(1.., 0);
            self.len -= 1;
            dropped += 1;
        }
        let at = usize::from(self.len);
        self.offsets[at] = (now - self.base) as u16;
        self.len += 1;
        (at, dropped)
    }
}

/// One member's last sends in a server or a channel, for `rate`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sends {
    times: Offsets<SENDS_KEPT>,
}

impl Sends {
    pub fn push(&mut self, now: i64) {
        self.times.place(now);
    }

    pub fn len(&self) -> usize {
        usize::from(self.times.len)
    }

    pub fn is_empty(&self) -> bool {
        self.times.len == 0
    }

    /// The sends in the last `seconds` seconds, `now` included.
    pub fn count(&self, now: i64, seconds: u32) -> usize {
        self.times
            .times()
            .filter(|t| *t <= now && now - t < i64::from(seconds))
            .count()
    }

    pub fn over(&self, now: i64, count: u32, seconds: u32) -> bool {
        self.count(now, seconds) > count as usize
    }

    /// Records a send and tells whether the member has now sent more than `count` in `seconds`.
    pub fn rate(&mut self, now: i64, count: u32, seconds: u32) -> bool {
        self.push(now);
        self.over(now, count, seconds)
    }
}

/// FNV-1a over the normalized text: 32 bits, never the text itself.
pub fn text_hash(normalized: &str) -> u32 {
    normalized.bytes().fold(0x811c_9dc5, |h, b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// One member's last text hashes in a server, for `duplicates`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Texts {
    times: Offsets<TEXTS_KEPT>,
    hashes: [u32; TEXTS_KEPT],
}

impl Texts {
    pub fn len(&self) -> usize {
        usize::from(self.times.len)
    }

    pub fn is_empty(&self) -> bool {
        self.times.len == 0
    }

    /// Records a message's text.
    pub fn push(&mut self, now: i64, text: &str) {
        let hash = text_hash(&normalize(text));
        let before = self.len();
        let (at, dropped) = self.times.place(now);
        self.hashes.copy_within(dropped..before, 0);
        self.hashes[at] = hash;
    }

    /// How often the same normalized text was sent in the last `seconds`, `now` included.
    pub fn copies(&self, now: i64, text: &str, seconds: u32) -> usize {
        let hash = text_hash(&normalize(text));
        self.times
            .times()
            .zip(self.hashes)
            .filter(|(t, h)| *h == hash && *t <= now && now - t < i64::from(seconds))
            .count()
    }

    /// Records a message and tells whether the same normalized text has now been sent more than
    /// `count` times in `seconds`.
    pub fn duplicates(&mut self, now: i64, text: &str, count: u32, seconds: u32) -> bool {
        self.push(now, text);
        self.copies(now, text, seconds) > count as usize
    }
}

/// A server's last joins, for `join_rate`.
#[derive(Clone, Debug, Default)]
pub struct Joins {
    times: VecDeque<i64>,
}

impl Joins {
    pub fn push(&mut self, now: i64) {
        if self.times.len() == JOINS_KEPT {
            self.times.pop_front();
        }
        self.times.push_back(now);
    }

    pub fn len(&self) -> usize {
        self.times.len()
    }

    pub fn is_empty(&self) -> bool {
        self.times.is_empty()
    }

    pub fn count(&self, now: i64, seconds: u32) -> usize {
        self.times
            .iter()
            .filter(|t| **t <= now && now - **t < i64::from(seconds))
            .count()
    }

    /// Records a join and tells whether there are now more than `joins` in `seconds`.
    pub fn rate(&mut self, now: i64, joins: u32, seconds: u32) -> bool {
        self.push(now);
        self.count(now, seconds) > joins as usize
    }
}

/// The key a cooldown runs under.
pub fn cooldown_key(automation: &Id, per: Per, member: &str, channel: &Id) -> String {
    match per {
        Per::Member => format!("{automation}:m:{member}"),
        Per::Channel => format!("{automation}:c:{channel}"),
        Per::Server => format!("{automation}:s"),
    }
}

/// When each cooldown key last ran.
#[derive(Clone, Debug, Default)]
pub struct Cooldowns {
    last: HashMap<String, i64>,
}

impl Cooldowns {
    pub fn ready(&self, key: &str, now: i64, seconds: u32) -> bool {
        self.last
            .get(key)
            .is_none_or(|last| now - last >= i64::from(seconds))
    }

    pub fn ran(&mut self, key: &str, now: i64) {
        self.last.insert(key.to_string(), now);
    }

    /// Runs the key when it is ready.
    pub fn take(&mut self, key: &str, now: i64, seconds: u32) -> bool {
        let ready = self.ready(key, now, seconds);
        if ready {
            self.ran(key, now);
        }
        ready
    }

    pub fn forget_before(&mut self, t: i64) {
        self.last.retain(|_, last| *last >= t);
    }

    pub fn len(&self) -> usize {
        self.last.len()
    }

    pub fn is_empty(&self) -> bool {
        self.last.is_empty()
    }
}

/// What the windows keep under one key.
#[derive(Clone, Debug)]
enum Kept {
    Sends(Sends),
    Texts(Texts),
    Joins(Joins),
    Ran(i64),
}

/// The detector windows of one copy of the instance, or of one device: at most `cap` keys, the
/// one used longest ago going first. `scope` names the server or the P2P room.
#[derive(Debug)]
pub struct Memory {
    cap: usize,
    tick: u64,
    kept: HashMap<String, (Kept, u64)>,
    order: VecDeque<(String, u64)>,
}

impl Default for Memory {
    fn default() -> Memory {
        Memory::new(Memory::KEYS)
    }
}

impl Memory {
    /// The keys kept by default.
    pub const KEYS: usize = 100_000;

    pub fn new(cap: usize) -> Memory {
        Memory {
            cap: cap.max(1),
            tick: 0,
            kept: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.kept.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kept.is_empty()
    }

    fn touch(&mut self, key: &str, new: impl FnOnce() -> Kept) -> &mut Kept {
        self.tick += 1;
        let tick = self.tick;
        self.order.push_back((key.to_string(), tick));
        let fresh = !self.kept.contains_key(key);
        if fresh {
            while self.kept.len() >= self.cap {
                let Some((old, at)) = self.order.pop_front() else {
                    break;
                };
                if self.kept.get(&old).is_some_and(|(_, t)| *t == at) {
                    self.kept.remove(&old);
                }
            }
        }
        if self.order.len() > 4 * self.cap {
            let kept = &self.kept;
            self.order
                .retain(|(k, t)| k == key || kept.get(k).is_some_and(|(_, at)| at == t));
        }
        let slot = self
            .kept
            .entry(key.to_string())
            .or_insert_with(|| (new(), tick));
        slot.1 = tick;
        &mut slot.0
    }

    fn peek(&self, key: &str) -> Option<&Kept> {
        self.kept.get(key).map(|(k, _)| k)
    }

    fn sends_key(scope: &str, member: &str, channel: Option<&Id>) -> String {
        match channel {
            Some(c) => format!("c\n{scope}\n{member}\n{c}"),
            None => format!("s\n{scope}\n{member}"),
        }
    }

    /// Takes an event into the windows: a member's message counts toward `rate` in its channel
    /// and the server and, with its text, toward `duplicates`; a join toward `join_rate`. Each
    /// event is observed once, before automations are evaluated on it.
    pub fn observe(&mut self, scope: &str, ev: &Event) {
        match (ev.kind.as_str(), &ev.member, &ev.author) {
            ("message_sent", Some(m), Author::Member) => {
                let mut keys = vec![Memory::sends_key(scope, &m.name, None)];
                if let Some(c) = &ev.channel {
                    keys.push(Memory::sends_key(scope, &m.name, Some(c)));
                }
                for key in keys {
                    if let Kept::Sends(w) = self.touch(&key, || Kept::Sends(Sends::default())) {
                        w.push(ev.at);
                    }
                }
                let text = ev
                    .content
                    .as_ref()
                    .filter(|c| !c.encrypted)
                    .and_then(|c| c.text.as_deref());
                if let Some(text) = text {
                    let key = format!("t\n{scope}\n{}", m.name);
                    if let Kept::Texts(w) = self.touch(&key, || Kept::Texts(Texts::default())) {
                        w.push(ev.at, text);
                    }
                }
            }
            ("member_joined", _, _) => {
                let key = format!("j\n{scope}");
                if let Kept::Joins(w) = self.touch(&key, || Kept::Joins(Joins::default())) {
                    w.push(ev.at);
                }
            }
            (_, _, _) => {}
        }
    }

    pub fn sends(
        &self,
        scope: &str,
        member: &str,
        channel: Option<&Id>,
        at: i64,
        seconds: u32,
    ) -> usize {
        match self.peek(&Memory::sends_key(scope, member, channel)) {
            Some(Kept::Sends(w)) => w.count(at, seconds),
            _ => 0,
        }
    }

    pub fn copies(&self, scope: &str, member: &str, text: &str, at: i64, seconds: u32) -> usize {
        match self.peek(&format!("t\n{scope}\n{member}")) {
            Some(Kept::Texts(w)) => w.copies(at, text, seconds),
            _ => 0,
        }
    }

    pub fn joins(&self, scope: &str, at: i64, seconds: u32) -> usize {
        match self.peek(&format!("j\n{scope}")) {
            Some(Kept::Joins(w)) => w.count(at, seconds),
            _ => 0,
        }
    }

    pub fn ready(&self, scope: &str, key: &str, at: i64, seconds: u32) -> bool {
        match self.peek(&format!("r\n{scope}\n{key}")) {
            Some(Kept::Ran(last)) => at - last >= i64::from(seconds),
            _ => true,
        }
    }

    pub fn ran(&mut self, scope: &str, key: &str, at: i64) {
        let slot = self.touch(&format!("r\n{scope}\n{key}"), || Kept::Ran(at));
        *slot = Kept::Ran(at);
    }

    /// The `join_rate` events the joins of `scope` make at `at` for these triggers: one per
    /// window length, keyed by the length and the window `at` falls in, so each automation fires
    /// at most once a window.
    pub fn join_rates<'a>(
        &self,
        scope: &str,
        at: i64,
        triggers: impl IntoIterator<Item = &'a Trigger>,
    ) -> Vec<(String, Event)> {
        let lengths: BTreeSet<u32> = triggers
            .into_iter()
            .filter_map(|t| match t {
                Trigger::JoinRate { seconds, .. } => Some(*seconds),
                _ => None,
            })
            .filter(|s| *s > 0)
            .collect();
        lengths
            .into_iter()
            .map(|seconds| {
                let count = u32::try_from(self.joins(scope, at, seconds)).unwrap_or(u32::MAX);
                let key = format!("{seconds}:{}", at.div_euclid(i64::from(seconds)));
                let ev = Event {
                    kind: "join_rate".into(),
                    at,
                    joins: Some(JoinCount { count, seconds }),
                    ..Event::default()
                };
                (key, ev)
            })
            .collect()
    }
}

/// What a side brings besides the windows: a random draw, the wall clock of a time zone and the
/// instance's profanity list.
pub trait Env {
    fn draw(&mut self) -> u8;
    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)>;
    fn profane(&self, _text: &str) -> bool {
        false
    }
}

/// The windows of one server or room, as the evaluator asks for them.
pub struct Detectors<'a, E: Env> {
    pub memory: &'a mut Memory,
    pub scope: &'a str,
    pub env: E,
}

impl<E: Env> Stores for Detectors<'_, E> {
    fn sends(&mut self, member: &str, channel: Option<&Id>, at: i64, seconds: u32) -> usize {
        self.memory.sends(self.scope, member, channel, at, seconds)
    }

    fn copies(&mut self, member: &str, text: &str, at: i64, seconds: u32) -> usize {
        self.memory.copies(self.scope, member, text, at, seconds)
    }

    fn ready(&mut self, key: &str, at: i64, seconds: u32) -> bool {
        self.memory.ready(self.scope, key, at, seconds)
    }

    fn ran(&mut self, key: &str, at: i64) {
        self.memory.ran(self.scope, key, at)
    }

    fn draw(&mut self) -> u8 {
        self.env.draw()
    }

    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)> {
        self.env.local(tz, at)
    }

    fn profane(&self, text: &str) -> bool {
        self.env.profane(text)
    }
}

/// Whether `actor` did more than `count` counted staff actions in the last `minutes`.
pub fn staff_action_rate(
    entries: &[AuditEntry],
    actor: &str,
    raid_until: Option<i64>,
    count: u32,
    minutes: u32,
    now: i64,
) -> bool {
    trips(
        entries,
        actor,
        raid_until,
        count as usize,
        i64::from(minutes) * 60,
        now,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Per;

    #[test]
    fn a_rate_window_counts_sends_inside_its_edges() {
        let mut w = Sends::default();
        for t in [100, 101, 102, 103, 104] {
            w.push(t);
        }
        assert_eq!(w.count(104, 5), 5);
        assert!(!w.over(104, 5, 5));
        w.push(104);
        assert!(w.over(104, 5, 5));
        assert_eq!(w.count(105, 5), 5);
        assert!(!w.over(105, 5, 5));
        assert_eq!(w.count(109, 5), 0);
        assert_eq!(w.count(104, 1), 2);
        assert_eq!(w.count(104, 0), 0);
    }

    #[test]
    fn rate_records_and_answers_in_one_step() {
        let mut w = Sends::default();
        let hits: Vec<bool> = [1000, 1000, 1001, 1001, 1002, 1002, 1007]
            .into_iter()
            .map(|t| w.rate(t, 5, 5))
            .collect();
        assert_eq!(hits, [false, false, false, false, false, true, false]);
        let mut steady = Sends::default();
        assert!((0..30).all(|i| !steady.rate(2000 + i, 5, 5)));
    }

    #[test]
    fn a_rate_window_keeps_the_last_20_sends_as_16_bit_offsets() {
        let mut w = Sends::default();
        for t in 0..50 {
            w.push(1_700_000_000 + t);
        }
        assert_eq!(w.len(), SENDS_KEPT);
        assert_eq!(w.count(1_700_000_049, 3600), 20);
        assert!(std::mem::size_of::<Sends>() <= 56);
        assert!(std::mem::size_of::<Texts>() <= 80);
        w.push(1_700_000_049 + 70_000);
        assert_eq!(w.count(1_700_000_049 + 70_000, 3600), 1);
        w.push(1_700_000_049 + 70_010);
        assert_eq!(w.count(1_700_000_049 + 70_010, 3600), 2);
        w.push(1_700_000_000);
        assert_eq!(w.count(1_700_000_049 + 70_010, 3600), 3);
        assert_eq!(w.count(1_700_000_049 + 70_010, 1), 2);
    }

    #[test]
    fn duplicates_compare_the_normalized_text() {
        let mut w = Texts::default();
        assert!(!w.duplicates(100, "Free Nitro!", 2, 30));
        assert!(!w.duplicates(101, "free  nitro!", 2, 30));
        assert!(w.duplicates(102, "ＦＲＥＥ nitro!", 2, 30));
        assert!(!w.duplicates(103, "something else", 2, 30));
        assert!(!w.duplicates(140, "free nitro!", 2, 30));
        assert_eq!(text_hash("free nitro!"), text_hash("free nitro!"));
        assert_ne!(text_hash("free nitro!"), text_hash("free nitro?"));
        assert_eq!(text_hash(""), 0x811c_9dc5);
    }

    #[test]
    fn duplicates_keep_the_last_10_hashes() {
        let mut w = Texts::default();
        w.duplicates(100, "first", 9, 3600);
        for i in 0..10 {
            w.duplicates(101 + i, &format!("other {i}"), 9, 3600);
        }
        assert_eq!(w.len(), TEXTS_KEPT);
        assert!(!w.duplicates(120, "first", 1, 3600));
        assert!(w.duplicates(121, "first", 1, 3600));
    }

    #[test]
    fn join_rate_counts_joins_in_the_window() {
        let mut j = Joins::default();
        for t in 0..10 {
            assert!(!j.rate(1000 + t, 10, 30));
        }
        assert!(j.rate(1010, 10, 30));
        assert!(!j.rate(1041, 10, 30));
        for t in 0..600 {
            j.push(2000 + t / 100);
        }
        assert_eq!(j.len(), JOINS_KEPT);
        assert_eq!(j.count(2005, 30), 500);
    }

    #[test]
    fn cooldowns_run_per_member_channel_and_server() {
        let mut c = Cooldowns::default();
        let (seven, four) = (Id::Num(7), Id::Num(4));
        let member = cooldown_key(&seven, Per::Member, "bob", &four);
        let other = cooldown_key(&seven, Per::Member, "carol", &four);
        let channel = cooldown_key(&seven, Per::Channel, "bob", &four);
        let server = cooldown_key(&seven, Per::Server, "bob", &four);
        assert_eq!(member, "7:m:bob");
        assert_eq!(channel, "7:c:4");
        assert_eq!(server, "7:s");
        assert_eq!(cooldown_key(&seven, Per::Channel, "carol", &four), channel);
        assert!(c.ready(&member, 100, 60));
        c.ran(&member, 100);
        assert!(!c.ready(&member, 159, 60));
        assert!(c.ready(&member, 160, 60));
        assert!(c.ready(&other, 101, 60));
        assert!(c.take(&channel, 100, 60));
        assert!(!c.take(&channel, 130, 60));
        assert!(c.take(&channel, 160, 60));
        assert!(!c.take(&channel, 219, 60));
        assert!(c.take(&server, 100, 60));
        c.forget_before(150);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn the_staff_action_rate_counts_what_staff_safety_counts() {
        use crate::safety::{AuditEntry, StaffAction};
        let entry = |actor: &str, at: i64| AuditEntry {
            actor: actor.into(),
            action: StaffAction::Ban,
            automation_id: None,
            target_joined_at: Some(0),
            at,
        };
        let now = 200_000;
        let entries: Vec<AuditEntry> = (0..6).map(|i| entry("alice", now - 10 * i)).collect();
        assert!(staff_action_rate(&entries, "alice", None, 5, 2, now));
        assert!(!staff_action_rate(&entries, "alice", None, 6, 2, now));
        assert!(!staff_action_rate(&entries, "bob", None, 5, 2, now));
        assert!(!staff_action_rate(&entries, "alice", Some(now), 5, 2, now));
        let old: Vec<AuditEntry> = (0..6).map(|_| entry("alice", now - 121)).collect();
        assert!(!staff_action_rate(&old, "alice", None, 5, 2, now));
    }
}

#[cfg(test)]
mod memory_tests {
    use super::*;
    use crate::eval::{Content, Member};

    fn sent(who: &str, at: i64, channel: i64, text: &str) -> Event {
        Event {
            kind: "message_sent".into(),
            at,
            channel: Some(Id::Num(channel)),
            member: Some(Member {
                name: who.into(),
                ..Member::default()
            }),
            content: Some(Content {
                text: Some(text.into()),
                ..Content::default()
            }),
            ..Event::default()
        }
    }

    #[test]
    fn memory_keeps_sends_texts_and_runs_per_scope() {
        let mut m = Memory::default();
        m.observe("a", &sent("bob", 100, 5, "hi"));
        m.observe("a", &sent("bob", 101, 6, "HI"));
        m.observe("b", &sent("bob", 101, 5, "hi"));
        assert_eq!(m.sends("a", "bob", None, 101, 10), 2);
        assert_eq!(m.sends("a", "bob", Some(&Id::Num(5)), 101, 10), 1);
        assert_eq!(m.sends("b", "bob", None, 101, 10), 1);
        assert_eq!(m.copies("a", "bob", "hi", 101, 10), 2);
        assert!(m.ready("a", "k", 100, 60));
        m.ran("a", "k", 100);
        assert!(!m.ready("a", "k", 159, 60));
        assert!(m.ready("b", "k", 159, 60));
        let mut guest = sent("g", 100, 5, "hi");
        guest.author = Author::Guest;
        m.observe("a", &guest);
        assert_eq!(m.sends("a", "g", None, 101, 10), 0);
    }

    #[test]
    fn memory_forgets_the_key_used_longest_ago_past_its_cap() {
        let mut m = Memory::new(6);
        for (i, who) in ["a", "b"].iter().enumerate() {
            m.observe("s", &sent(who, 100 + i as i64, 5, "x"));
        }
        assert_eq!(m.len(), 6);
        m.observe("s", &sent("a", 102, 5, "y"));
        m.observe("s", &sent("c", 103, 5, "x"));
        assert_eq!(m.len(), 6);
        assert_eq!(m.sends("s", "a", None, 103, 10), 2);
        assert_eq!(m.sends("s", "b", None, 103, 10), 0);
        assert_eq!(m.sends("s", "c", None, 103, 10), 1);
        for t in 0..10_000 {
            m.ran("s", &format!("k{}", t % 3), t);
        }
        assert_eq!(m.len(), 6);
        assert!(m.order.len() <= 4 * 6 + 1);
    }
}
