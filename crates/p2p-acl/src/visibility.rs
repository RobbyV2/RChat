//! Content visibility: content never affects the ACL state; whether a held content event shows
//! is a function of the final ACL state and the content held. Also the display rules of
//! redactions, pins, edits and reactions, and the history point.

mod forum;

use std::cell::{Ref, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use rchat_content::follows::{Intake, Writer, may_publish};
use rchat_p2p_proto::event2::SEAL;
use rchat_p2p_proto::purge::{Purge, PurgeTarget, is_removal, purge_names, read_purge};
use rchat_p2p_proto::registers::{hook_of, is_guest_id, parse_visitors, post_mark};
use serde_json::{Value, json};

use crate::cache::AclState;
use crate::equivocation::Mark;
use crate::eval::{Anchor, CauseView, FastEval, Mono};
use crate::facts::{Facts, View, local_facts};
use crate::follow::{CopyClaim, EditClaim, FollowCopies, FollowLabel, Rights, Subscription};
use crate::js::{self, Content, Id};
use crate::reach::{EMPTY, Ix, Map};
use crate::rules::{
    AclEv, CONTENT_PIN, CONTENT_POLL_STATE, CONTENT_REDACT, Ctx, Rank, ban_wipes, can_send,
    can_view, cmp, exposed_to, gt, manages_follows, manages_hooks, may_delete,
    may_mention_everyone, may_pin, min_r, quantum_rules, rank, rkey, skips_slow_mode,
    text_only_channel, visitor_sends,
};
use crate::state::{EvalResult, Status};
use crate::storage::{uncontested, witnessed};
use crate::switches::{RoomSwitches, parts_of, resolved_choices};
use crate::worlds::W;

/// A held content event as visibility reads it. `c` is absent when only the header is held;
/// `parts` then says which gated parts it had.
#[derive(Clone, Debug)]
pub struct ContentEv {
    pub id: Id,
    pub t: Id,
    pub a: Id,
    pub dev: Id,
    pub seq: i64,
    pub ap: Vec<Id>,
    pub cprev: Option<Id>,
    pub prev: Option<Vec<Id>>,
    pub copy: Option<CopyClaim>,
    pub follow_edit: Option<EditClaim>,
    pub ts: i64,
    pub c: Option<Content>,
    /// A rules-6 seal: its identity's hybrid key.
    pub ikh: Option<Id>,
    pub parts: Option<Vec<String>>,
}

impl ContentEv {
    pub fn field(&self, k: &str) -> Option<&Value> {
        self.c.as_ref()?.get(k)
    }
    pub fn text(&self, k: &str) -> Option<&str> {
        self.field(k)?.as_str()
    }
    fn on(&self, k: &str) -> bool {
        self.field(k) == Some(&Value::Bool(true))
    }
    fn value(&self) -> Option<Value> {
        self.c.as_ref().map(|c| Value::Object(c.clone()))
    }
}

/// Why a held content event does not show.
#[derive(Clone, Debug, PartialEq)]
pub enum Hidden {
    Forum,
    Fork,
    /// Rules 6: a content event its device's seal leaves out. Nobody is blamed for it.
    Excluded,
    Unsealed,
    Revoked {
        by: Id,
    },
    Cut {
        at: Rank,
    },
    Removed {
        by: Id,
    },
    Wipe {
        by: Id,
    },
    Redacted {
        by: Id,
    },
    Slow,
    Dup,
    Follow,
    Intake,
    Off {
        key: String,
    },
    /// A bridge's post for a guest where guests may not send.
    Guest,
}

impl Hidden {
    pub fn why(&self) -> &'static str {
        match self {
            Hidden::Forum => "forum",
            Hidden::Fork => "fork",
            Hidden::Excluded => "excluded",
            Hidden::Unsealed => "unsealed",
            Hidden::Revoked { .. } => "revoked",
            Hidden::Cut { .. } => "cut",
            Hidden::Removed { .. } => "removed",
            Hidden::Wipe { .. } => "wipe",
            Hidden::Redacted { .. } => "redacted",
            Hidden::Slow => "slow",
            Hidden::Dup => "dup",
            Hidden::Follow => "follow",
            Hidden::Intake => "intake",
            Hidden::Off { .. } => "off",
            Hidden::Guest => "guest",
        }
    }

    /// As the client's page reads it; a cut's stratum as its rank key.
    pub fn json(&self) -> Value {
        let why = self.why();
        match self {
            Hidden::Revoked { by }
            | Hidden::Removed { by }
            | Hidden::Wipe { by }
            | Hidden::Redacted { by } => json!({ "why": why, "by": &**by }),
            Hidden::Cut { at } => json!({ "why": why, "at": rkey(at) }),
            Hidden::Off { key } => json!({ "why": why, "key": key }),
            _ => json!({ "why": why }),
        }
    }
}

/// One side of an evidence pair as a proof carries it.
#[derive(Clone, Debug, PartialEq)]
pub struct ProofHeader {
    pub id: Id,
    pub a: Id,
    pub dev: Id,
    pub seq: i64,
    /// `a` for the ACL layer, `c` for content.
    pub l: char,
    pub ap: Vec<Id>,
    pub aprev: Option<Id>,
    pub cprev: Option<Id>,
    pub ikh: Option<Id>,
}

impl ProofHeader {
    pub fn json(&self) -> Value {
        let mut v = serde_json::Map::new();
        v.insert("id".into(), json!(&*self.id));
        v.insert("a".into(), json!(&*self.a));
        v.insert("dev".into(), json!(&*self.dev));
        v.insert("seq".into(), json!(self.seq));
        v.insert("L".into(), json!(self.l.to_string()));
        v.insert(
            "ap".into(),
            Value::from(self.ap.iter().map(|p| &**p).collect::<Vec<_>>()),
        );
        if let Some(p) = &self.aprev {
            v.insert("aprev".into(), json!(&**p));
        }
        if let Some(p) = &self.cprev {
            v.insert("cprev".into(), json!(&**p));
        }
        if let Some(k) = &self.ikh {
            v.insert("ikh".into(), json!(&**k));
        }
        Value::Object(v)
    }
}

/// An evidence pair against one device, across both layers, with the fork point it gives.
#[derive(Clone, Debug, PartialEq)]
pub struct Evidence {
    pub f: i64,
    pub x: ProofHeader,
    pub y: ProofHeader,
}

impl Evidence {
    pub fn json(&self) -> Value {
        json!({ "f": self.f, "x": self.x.json(), "y": self.y.json() })
    }
}

/// A link preview choice: hide or show the cards of a message.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewChoice {
    pub id: Id,
    pub ts: i64,
    pub hidden: bool,
    pub after: Option<String>,
}

impl PreviewChoice {
    pub fn json(&self) -> Value {
        let mut v = json!({ "id": &*self.id, "ts": self.ts, "hidden": self.hidden });
        if let Some(a) = &self.after {
            v["after"] = json!(a);
        }
        v
    }
}

fn preview_choice(id: &Id, ts: i64, c: Option<&Content>) -> Option<PreviewChoice> {
    let c = c?;
    let hidden = c.get("noemb")?.as_bool()?;
    let after = c
        .get("noemb_after")
        .filter(|a| rchat_p2p_proto::content::is_event_id(a))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(PreviewChoice {
        id: id.clone(),
        ts,
        hidden,
        after,
    })
}

/// A change names the choice its author saw. A longer chain wins even when the author's clock is
/// behind a moderator's. Concurrent changes at the same depth use the signed time and id.
fn latest_preview(choices: Vec<PreviewChoice>) -> Option<PreviewChoice> {
    if choices.len() < 2 {
        return choices.into_iter().next();
    }
    let known: HashSet<&str> = choices.iter().map(|c| &*c.id).collect();
    let mut children: Map<&str, Vec<&PreviewChoice>> = Map::default();
    let mut level: Vec<&PreviewChoice> = Vec::new();
    for c in &choices {
        match c.after.as_deref().filter(|a| known.contains(a)) {
            Some(a) => children.entry(a).or_default().push(c),
            None => level.push(c),
        }
    }
    let mut best = None;
    while !level.is_empty() {
        best = level.iter().copied().reduce(|a, b| {
            match b.ts > a.ts || (b.ts == a.ts && js::lt(&a.id, &b.id)) {
                true => b,
                false => a,
            }
        });
        level = level
            .iter()
            .flat_map(|c| children.get(&*c.id).cloned().unwrap_or_default())
            .collect();
    }
    best.cloned()
}

/// When a top-level message is published in its announcement channel, and by which event.
#[derive(Clone, Debug, PartialEq)]
pub struct Publication {
    pub automatic: Option<Id>,
    pub published_at: Option<i64>,
    pub event: Option<Id>,
}

impl Publication {
    pub fn json(&self) -> Value {
        let mut v = serde_json::Map::new();
        if let Some(a) = &self.automatic {
            v.insert("automatic".into(), json!(&**a));
        }
        v.insert("publishedAt".into(), json!(self.published_at));
        if let Some(e) = &self.event {
            v.insert("event".into(), json!(&**e));
        }
        Value::Object(v)
    }
}

/// Device sequence and a strictly later ACL frontier order signed changes. Simultaneous changes
/// use the timestamp and id after removing changes superseded by another valid one.
fn publication_of<'e>(
    original: &ContentEv,
    marks: impl Iterator<Item = &'e Rc<ContentEv>>,
    auto: bool,
    after: &dyn Fn(&ContentEv, &ContentEv) -> bool,
    allowed: &dyn Fn(&ContentEv) -> bool,
) -> Option<Publication> {
    let ch = original.text("ch")?;
    if &*original.t != "msg" || truthy(original.field("thread")) {
        return None;
    }
    let mut valid: Map<Id, &ContentEv> = Map::default();
    let mut devices: Map<Id, &ContentEv> = Map::default();
    for mark in marks {
        if &*mark.t != "publish"
            || mark.text("ch") != Some(ch)
            || mark.text("target") != Some(&*original.id)
            || !mark.field("on").is_some_and(Value::is_boolean)
            || !after(original, mark)
            || !allowed(mark)
        {
            continue;
        }
        valid.insert(mark.id.clone(), mark);
        let newer = devices.get(&mark.dev).is_none_or(|p| p.seq < mark.seq);
        if newer {
            devices.insert(mark.dev.clone(), mark);
        }
    }
    let mut observed: Map<Id, i64> = Map::default();
    for mark in valid.values() {
        let prior = mark.text("after").and_then(|a| valid.get(a));
        if let Some(prior) = prior
            && (prior.dev != mark.dev || prior.seq < mark.seq)
        {
            let o = observed.entry(prior.dev.clone()).or_insert(-1);
            *o = (*o).max(prior.seq);
        }
    }
    let before = |a: &ContentEv, b: &ContentEv| after(a, b) && !after(b, a);
    let mut latest: Vec<&ContentEv> = Vec::new();
    for mark in devices.values() {
        if mark.seq <= observed.get(&mark.dev).copied().unwrap_or(-1)
            || latest.iter().any(|other| before(mark, other))
        {
            continue;
        }
        latest.retain(|l| !before(l, mark));
        latest.push(mark);
    }
    let winner = latest
        .into_iter()
        .reduce(|a, b| if later(b, a) { b } else { a });
    match winner {
        None => auto.then_some(Publication {
            automatic: None,
            published_at: Some(original.ts),
            event: None,
        }),
        Some(w) => Some(Publication {
            automatic: None,
            published_at: w.on("on").then_some(w.ts),
            event: Some(w.id.clone()),
        }),
    }
}

/// A role mention the author may make, with its name.
#[derive(Clone, Debug, PartialEq)]
pub struct MentionRole {
    pub id: Id,
    pub name: String,
    pub mentionable: bool,
}

/// What a group mention of a message reaches: `@here`, and the roles it names.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupRights {
    pub here: bool,
    pub roles: Vec<MentionRole>,
}

impl GroupRights {
    pub fn json(&self) -> Value {
        json!({
            "here": self.here,
            "roles": self.roles.iter().map(|r| json!({
                "id": &*r.id, "name": r.name, "mentionable": r.mentionable,
            })).collect::<Vec<_>>(),
        })
    }
}

const ROLE_MENTIONS_MAX: usize = 20;

fn signed_roles(v: Option<&Value>) -> Vec<Id> {
    let Some(l) = v.and_then(Value::as_array) else {
        return Vec::new();
    };
    if l.len() > ROLE_MENTIONS_MAX {
        return Vec::new();
    }
    let mut out: Vec<Id> = Vec::new();
    for x in l {
        if let Some(s) = x.as_str()
            && !s.is_empty()
            && s.encode_utf16().count() <= 128
            && !out.iter().any(|o| &**o == s)
        {
            out.push(js::id(s));
        }
    }
    out
}

/// Where a room's join and leave lines go, and which of them it shows.
#[derive(Clone, Debug, PartialEq)]
pub struct SystemLines {
    pub ch: Option<Id>,
    pub join: bool,
    pub leave: bool,
}

const CHANNEL_KINDS: [&str; 2] = ["text", "voice"];

fn system_of(f: &dyn Facts) -> SystemLines {
    let setting = f.setting();
    let sys = setting
        .as_ref()
        .and_then(|s| s.get("system"))
        .and_then(Value::as_object);
    let mut listed: Vec<(i64, Id, String)> = f
        .channel_list()
        .into_iter()
        .filter_map(|(id, c)| {
            let named = c
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| !n.trim().is_empty());
            let kind = match c.get("kind") {
                Some(Value::String(k)) => k.clone(),
                _ => "text".into(),
            };
            let short = rchat_p2p_proto::content::is_short_id(&Value::String(id.to_string()));
            let gone = c.get("gone") == Some(&Value::Bool(true));
            if !short || !named || gone || !CHANNEL_KINDS.contains(&kind.as_str()) {
                return None;
            }
            let pos = c.get("pos").and_then(js::safe_int).unwrap_or(0);
            Some((pos, id, kind))
        })
        .collect();
    listed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| js::cmp(&a.1, &b.1)));
    let text = |id: &str| listed.iter().any(|(_, c, k)| &**c == id && k == "text");
    let picked = sys
        .and_then(|s| s.get("ch"))
        .and_then(Value::as_str)
        .filter(|ch| text(ch))
        .map(js::id);
    let first = || {
        listed
            .iter()
            .find(|(_, _, k)| k == "text")
            .map(|(_, id, _)| id.clone())
    };
    let flag = |k: &str| {
        sys.and_then(|s| s.get(k))
            .and_then(Value::as_bool)
            .unwrap_or(true)
    };
    SystemLines {
        ch: picked.or_else(first),
        join: flag("join"),
        leave: flag("leave"),
    }
}

/// The shared line an ACL event of type `t` makes, if any.
pub fn system_line(t: &str, sys: &SystemLines) -> Option<&'static str> {
    match t {
        "store" => Some("storage"),
        "genesis" | "join" if sys.join => Some("join"),
        "leave" | "kick" | "ban" if sys.leave => Some("leave"),
        _ => None,
    }
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn target(m: &ContentEv) -> Option<&str> {
    m.text("target")
}

fn later(x: &ContentEv, y: &ContentEv) -> bool {
    x.ts > y.ts || (x.ts == y.ts && js::lt(&y.id, &x.id))
}

/// A targeting event acts only in its target's channel (admission checked its own `ch`).
fn same_ch(t: &ContentEv, r: &ContentEv) -> bool {
    t.text("ch").is_some_and(|ch| r.text("ch") == Some(ch))
}

fn ch_of(m: &ContentEv) -> &str {
    m.text("ch").unwrap_or("")
}

/// Whether the author of `m` is timed out when it is signed, in its admission state `f`.
fn timed_out_at(f: &dyn Facts, m: &ContentEv) -> bool {
    f.timeout(&m.a).unwrap_or(f64::NEG_INFINITY) > m.ts as f64
}

fn switches_at(f: &dyn Facts, ch: &str) -> RoomSwitches {
    let room = resolved_choices(f.features().as_deref());
    let chan = resolved_choices(f.channel_features(ch).as_deref());
    let channel = f.channel(ch);
    RoomSwitches::of(
        room.as_ref(),
        chan.as_ref(),
        text_only_channel(f.rules(), channel.as_deref()),
    )
}

fn post_key(m: &ContentEv) -> Option<String> {
    if &*m.t != "msg" {
        return None;
    }
    let mark = post_mark(&m.value()?)?;
    Some(format!(
        "{}\u{1}{}",
        mark.get("hook")?.as_str()?,
        mark.get("hp")?.as_str()?
    ))
}

fn msg_key(m: &ContentEv) -> Option<String> {
    match &*m.t == "msg" {
        true => Some(format!("{}\u{1}{}", m.a, m.text("ch")?)),
        false => None,
    }
}

/// Where m goes in a list by (ts, id): the first entry not before it.
fn slot(l: &[Rc<ContentEv>], m: &ContentEv) -> usize {
    l.partition_point(|x| later(m, x))
}

/// Rules 6: one seal's walk down its device's `cprev` chain, through the held events.
struct Walk {
    ids: HashSet<Id>,
    lo: f64,
    hi: i64,
    head: Id,
}

/// What a device's seals vouch for: the events their walks reach, which event follows each
/// predecessor in them, and where two walks contradict each other in a stretch both fix.
struct Sealed {
    covered: HashSet<Id>,
    walks: Vec<Walk>,
    next: Map<Id, Id>,
    fork: Option<(i64, [Id; 2])>,
}

/// A device whose seals head more walks than this is forked at its lowest contradiction found.
const WALKS_MAX: usize = 16;

/// An ACL event of a device as evidence: held in S (`i`), or a dropped one's header (`None`).
struct AclRef {
    i: Option<usize>,
    id: Id,
    e: Rc<AclEv>,
}

/// The authority anchor of a content event: C(m.ap), St(m) and the operation it stands for.
struct ContentAnchor {
    e: Rc<AclEv>,
    bits: Closure,
    lo: EvalResult,
    li_ok: bool,
}

impl Anchor for ContentAnchor {
    fn e(&self) -> &Rc<AclEv> {
        &self.e
    }
    fn in_b(&self, x: usize) -> bool {
        bit(&self.bits.0, x)
    }
    fn hi(&self) -> usize {
        self.bits.1
    }
    fn lo(&self) -> &EvalResult {
        &self.lo
    }
    fn li(&self) -> Option<crate::state::Idx<'_>> {
        match self.li_ok {
            true => self.lo.idx(),
            false => None,
        }
    }
}

fn bit(bits: &[u32], x: usize) -> bool {
    bits.get(x >> 5).is_some_and(|w| (w >> (x & 31)) & 1 == 1)
}

type Lists = Map<String, Vec<Rc<ContentEv>>>;
/// C(ap) as a bitset over the index, and one past its highest index.
type Closure = Rc<(Vec<u32>, usize)>;

/// The held content, indexed, and what was worked out of it against the current ACL state.
pub struct ContentView {
    s: EvalResult,
    fe: Rc<RefCell<FastEval>>,
    by_id: Map<Id, Rc<ContentEv>>,
    follows: FollowCopies,
    status_events: Lists,
    by_dev: Lists,
    by_author: Lists,
    /// Messages by author and channel, by (ts, id) (slow mode).
    msgs: Lists,
    aimed: Lists,
    /// Purges as they read, and the ones that cover a range, by channel.
    purges: Map<Id, Purge>,
    /// Messages that carry a webhook post, by webhook and post id.
    posts: Lists,
    ranged: Lists,
    by_prev: Lists,
    marks: Map<Id, Vec<(usize, i64)>>,
    memo: RefCell<HashMap<Id, Option<Hidden>>>,
    busy: RefCell<HashSet<Id>>,
    fc_memo: RefCell<HashMap<Id, f64>>,
    seal_memo: RefCell<HashMap<Id, Rc<Sealed>>>,
    excl_memo: RefCell<HashMap<Id, bool>>,
    cl: RefCell<HashMap<String, Closure>>,
    anchors: RefCell<HashMap<String, Rc<ContentAnchor>>>,
    base_memo: RefCell<HashMap<Id, Option<Hidden>>>,
    acl_m: RefCell<HashMap<Id, Rc<Vec<AclRef>>>>,
    hide_memo: RefCell<HashMap<String, bool>>,
}

fn push(map: &mut Lists, key: &str, m: &Rc<ContentEv>) {
    map.entry(key.to_string()).or_default().push(m.clone());
}

impl ContentView {
    pub fn new(
        acl: &AclState,
        cx: &dyn Ctx,
        contents: impl IntoIterator<Item = Rc<ContentEv>>,
    ) -> ContentView {
        let mut v = ContentView {
            s: acl.state(cx),
            fe: acl.evaluation(cx),
            by_id: Map::default(),
            follows: FollowCopies::default(),
            status_events: Lists::default(),
            by_dev: Lists::default(),
            by_author: Lists::default(),
            msgs: Lists::default(),
            aimed: Lists::default(),
            purges: Map::default(),
            posts: Lists::default(),
            ranged: Lists::default(),
            by_prev: Lists::default(),
            marks: Map::default(),
            memo: RefCell::default(),
            busy: RefCell::default(),
            fc_memo: RefCell::default(),
            seal_memo: RefCell::default(),
            excl_memo: RefCell::default(),
            cl: RefCell::default(),
            anchors: RefCell::default(),
            base_memo: RefCell::default(),
            acl_m: RefCell::default(),
            hide_memo: RefCell::default(),
        };
        for m in contents {
            v.index(m);
        }
        v.index_marks();
        v
    }

    fn index(&mut self, m: Rc<ContentEv>) {
        self.by_id.insert(m.id.clone(), m.clone());
        self.follows.add(&m);
        if &*m.t == "fstate"
            && let Some(f) = m.text("f")
        {
            push(&mut self.status_events, f, &m);
        }
        push(&mut self.by_dev, &m.dev, &m);
        if let Some(p) = &m.cprev {
            push(&mut self.by_prev, p, &m);
        }
        push(&mut self.by_author, &m.a, &m);
        if let Some(k) = msg_key(&m) {
            let l = self.msgs.entry(k).or_default();
            let at = slot(l, &m);
            l.insert(at, m.clone());
        }
        if let Some(t) = target(&m) {
            push(&mut self.aimed, t, &m);
        }
        if let Some(post) = post_key(&m) {
            push(&mut self.posts, &post, &m);
        }
        let purge = match &*m.t == "purge" {
            true => m.value().and_then(|c| read_purge(&c)),
            false => None,
        };
        if let Some(purge) = purge {
            match &purge.ids {
                Some(ids) => {
                    for id in ids {
                        push(&mut self.aimed, id, &m);
                    }
                }
                None => push(&mut self.ranged, ch_of(&m), &m),
            }
            self.purges.insert(m.id.clone(), purge);
        }
    }

    fn index_marks(&mut self) {
        self.marks.clear();
        let fe = self.fe.borrow();
        for Mark { r, dev, seen } in &fe.eq.marks {
            self.marks.entry(dev.clone()).or_default().push((*r, *seen));
        }
    }

    fn forget(&self) {
        self.memo.borrow_mut().clear();
        self.base_memo.borrow_mut().clear();
        self.fc_memo.borrow_mut().clear();
        self.seal_memo.borrow_mut().clear();
        self.excl_memo.borrow_mut().clear();
        self.acl_m.borrow_mut().clear();
        self.anchors.borrow_mut().clear();
        self.hide_memo.borrow_mut().clear();
    }

    /// The ACL state changed: what follows from it is worked out again; the content stays
    /// indexed.
    pub fn rebase(&mut self, acl: &AclState, cx: &dyn Ctx) {
        self.s = acl.state(cx);
        self.fe = acl.evaluation(cx);
        self.forget();
        self.index_marks();
    }

    /// Content storage let go of: out of every index, and everything worked out from what was
    /// held forgotten.
    pub fn remove<'i>(&mut self, ids: impl IntoIterator<Item = &'i str>) {
        let gone: Map<Id, Rc<ContentEv>> = ids
            .into_iter()
            .filter_map(|id| self.by_id.get(id).map(|m| (m.id.clone(), m.clone())))
            .collect();
        if gone.is_empty() {
            return;
        }
        let keep = |map: &mut Lists, key: &str| {
            if let Some(l) = map.get_mut(key) {
                l.retain(|x| !gone.contains_key(&x.id));
                if l.is_empty() {
                    map.shift_remove(key);
                }
            }
        };
        for m in gone.values() {
            self.by_id.shift_remove(&m.id);
            self.follows.remove(m);
            if &*m.t == "fstate"
                && let Some(f) = m.text("f")
            {
                keep(&mut self.status_events, f);
            }
            keep(&mut self.by_dev, &m.dev);
            keep(&mut self.by_author, &m.a);
            if let Some(p) = &m.cprev {
                keep(&mut self.by_prev, p);
            }
            if let Some(k) = msg_key(m) {
                keep(&mut self.msgs, &k);
            }
            if let Some(t) = target(m) {
                keep(&mut self.aimed, t);
            }
            if let Some(post) = post_key(m) {
                keep(&mut self.posts, &post);
            }
            if let Some(purge) = self.purges.shift_remove(&m.id) {
                match &purge.ids {
                    Some(ids) => {
                        for id in ids {
                            keep(&mut self.aimed, id);
                        }
                    }
                    None => keep(&mut self.ranged, ch_of(m)),
                }
            }
        }
        self.forget();
        self.cl.borrow_mut().clear();
    }

    /// A content event held from now on. What its arrival can change is forgotten: the fork
    /// point of its device (and so its device's events), and its target's visibility up the
    /// target chain.
    pub fn add(&mut self, acl: &AclState, cx: &dyn Ctx, m: Rc<ContentEv>) {
        if self.by_id.contains_key(&m.id) {
            return;
        }
        let before = self.fc_memo.borrow().get(&m.dev).copied();
        self.index(m.clone());
        self.fc_memo.borrow_mut().remove(&m.dev);
        let v = self.at(acl, cx);
        // Rules 6: a seal, or an event others of its device were waiting for, can change what
        // the device's seals vouch for and leave out.
        let resealed = v.quantum() && (&*m.t == SEAL || self.by_prev.contains_key(&*m.id));
        if resealed {
            self.seal_memo.borrow_mut().remove(&m.dev);
        }
        let up = |id: Option<&str>| {
            let mut seen: HashSet<&str> = HashSet::new();
            let mut id = id;
            while let Some(x) = id {
                if !seen.insert(x) {
                    break;
                }
                self.memo.borrow_mut().remove(x);
                id = self.by_id.get(x).and_then(|e| target(e));
            }
        };
        let invalidate = |e: &ContentEv| {
            up(Some(&e.id));
            match self.purges.get(&e.id) {
                Some(Purge { ids: Some(ids), .. }) => {
                    for id in ids {
                        up(Some(id));
                    }
                }
                Some(_) => self.memo.borrow_mut().clear(),
                None => {}
            }
        };
        if resealed || before.is_some_and(|b| v.fork_point(&m.dev) != b) {
            for y in self.by_dev.get(&*m.dev).map_or(&[][..], Vec::as_slice) {
                self.base_memo.borrow_mut().remove(&y.id);
                self.excl_memo.borrow_mut().remove(&y.id);
                invalidate(y);
            }
            for y in self.by_author.get(&*m.a).map_or(&[][..], Vec::as_slice) {
                self.memo.borrow_mut().remove(&y.id);
            }
        }
        invalidate(&m);
        if let Some(post) = post_key(&m) {
            for x in self.posts.get(&post).map_or(&[][..], Vec::as_slice) {
                self.memo.borrow_mut().remove(&x.id);
            }
        }
        // A removal may arrive before its target. Its authority then gains the target's author.
        for r in self.aimed.get(&*m.id).map_or(&[][..], Vec::as_slice) {
            if !matches!(&*r.t, "redact" | "unembed" | "poll_state") {
                continue;
            }
            self.anchors.borrow_mut().remove(&format!("t|{}", r.id));
            self.base_memo.borrow_mut().remove(&r.id);
            up(Some(&r.id));
        }
        // Slow mode: the author's next messages in its channel, up to the first that counts as a
        // previous message, measure from it now.
        if let Some(l) = msg_key(&m).and_then(|k| self.msgs.get(&k)) {
            for x in &l[slot(l, &m) + 1..] {
                self.memo.borrow_mut().remove(&x.id);
                if v.base(x).is_none() {
                    break;
                }
            }
        }
    }

    /// The view's queries against the ACL state it was built or last rebased on.
    pub fn at<'a>(&'a self, acl: &'a AclState, cx: &'a dyn Ctx) -> Vis<'a> {
        Vis {
            v: self,
            acl,
            cx,
            ix: &acl.ix,
            fe: self.fe.borrow(),
        }
    }

    pub fn by_id(&self, id: &str) -> Option<&Rc<ContentEv>> {
        self.by_id.get(id)
    }

    pub(crate) fn aimed(&self, id: &str) -> &[Rc<ContentEv>] {
        self.aimed.get(id).map_or(&[], Vec::as_slice)
    }
}

/// The content view's queries over one ACL state.
pub struct Vis<'a> {
    v: &'a ContentView,
    acl: &'a AclState,
    cx: &'a dyn Ctx,
    ix: &'a Ix,
    fe: Ref<'a, FastEval>,
}

/// The remover's watermark of device `v`: its `seen` entry; a self-deny without one covers its
/// own device up to itself; otherwise -1.
pub fn seen_for(d: &AclEv, v: &str) -> i64 {
    if let Some(s) =
        d.c.get("seen")
            .and_then(Value::as_object)
            .and_then(|s| s.get(v))
        && let Some(n) = s.as_f64()
    {
        return n.floor() as i64;
    }
    let own = &*d.t == "leave"
        || (&*d.t == "revoke" && d.c.get("to").and_then(Value::as_str) == Some(&*d.a));
    match own && &*d.dev == v {
        true => d.seq,
        false => -1,
    }
}

impl<'a> Vis<'a> {
    pub(crate) fn state_of(&self, m: &ContentEv) -> EvalResult {
        self.acl.content_state_of(&m.ap, self.cx)
    }

    /// A scheduled stage is signed content. A moderator must have held the
    /// grant at its signed position, even after concurrent role removals.
    pub(crate) fn schedules_stage(&self, m: &ContentEv) -> bool {
        use crate::facts::after_role_denies;
        use crate::rules::schedules_stage;
        let ch = ch_of(m);
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        if !f.mem(&m.a)
            || f.timeout(&m.a).is_some_and(|end| end > m.ts as f64)
            || !f.channel(ch).is_some_and(|c| {
                c.get("kind").and_then(Value::as_str) == Some("voice")
                    && c.get("gone") != Some(&Value::Bool(true))
            })
            || !can_view(&*f, &m.a, ch, None)
        {
            return false;
        }
        if f.owner(&m.a) {
            return true;
        }
        if !schedules_stage(&*f, &m.a, ch) {
            return false;
        }
        let after = after_role_denies(self.ix, f, &m.a, &|d| {
            self.fe.in_s(d) && self.fe.is_eff_i(d) && self.frontier(m, d)
        });
        schedules_stage(&after.facts, &m.a, ch)
    }

    fn quantum(&self) -> bool {
        quantum_rules(self.v.s.facts(self.ix).rules())
    }

    /// C(ap) as a bitset over the index, and one past its highest index.
    fn closure(&self, ap: &[Id]) -> Closure {
        let mut keys: Vec<&str> = ap.iter().map(|p| &**p).collect();
        keys.sort_by(|a, b| js::cmp(a, b));
        keys.dedup();
        let key = keys.join(",");
        if let Some(c) = self.v.cl.borrow().get(&key) {
            return c.clone();
        }
        let (bits, _) = self.ix.closure(ap);
        let hi = ap
            .iter()
            .filter_map(|p| self.ix.at.get(p))
            .map(|i| i + 1)
            .max()
            .unwrap_or(0);
        let c = Rc::new((bits, hi));
        self.v.cl.borrow_mut().insert(key, c.clone());
        c
    }
    fn in_c(&self, m: &ContentEv, x: usize) -> bool {
        bit(&self.closure(&m.ap).0, x)
    }
    /// t.ap ⊆ C(r.ap): r's position is at or after t's.
    pub(crate) fn after(&self, t: &ContentEv, r: &ContentEv) -> bool {
        t.ap.iter()
            .all(|p| self.ix.at.get(p).is_some_and(|&i| self.in_c(r, i)))
    }

    /// The authority anchor of a content event: its position, its admission state and its
    /// authority: that of a mark, or with `typed` what a redaction or a pin of another member's
    /// message relies on. `of`: the message a purge is read against.
    fn anchor(&self, m: &ContentEv, typed: bool, of: Option<&ContentEv>) -> Rc<ContentAnchor> {
        let key = match of {
            Some(o) => format!("p|{}|{}", m.id, o.a),
            None => format!("{}|{}", if typed { "t" } else { "m" }, m.id),
        };
        if let Some(a) = self.v.anchors.borrow().get(&key) {
            return a.clone();
        }
        let lo = self.state_of(m);
        let bits = self.closure(&m.ap);
        let tm: Option<Rc<ContentEv>> = match of {
            Some(o) => Some(Rc::new(o.clone())),
            None => target(m).and_then(|t| self.v.by_id.get(t).cloned()),
        };
        let t = match (typed, &*m.t, tm.is_some()) {
            (false, _, _) => "mark",
            (true, "redact" | "unembed" | "purge", true) => CONTENT_REDACT,
            (true, "poll_state", true) => CONTENT_POLL_STATE,
            (true, "pin", _) => CONTENT_PIN,
            _ => "mark",
        };
        let mut c = Content::new();
        if let Some(tm) = &tm {
            c.insert("to".into(), json!(&*tm.a));
        }
        if typed && let Some(ch) = m.text("ch") {
            c.insert("ch".into(), json!(ch));
        }
        let e = Rc::new(AclEv {
            id: m.id.clone(),
            t: js::id(t),
            a: m.a.clone(),
            relay: None,
            dev: m.dev.clone(),
            seq: m.seq,
            ap: m.ap.clone(),
            aprev: None,
            iprev: None,
            ts: m.ts,
            c: Rc::new(c),
            ikh: None,
        });
        let li_ok = lo.idx().is_some_and(|li| li.ix_token() == self.ix.token);
        let a = Rc::new(ContentAnchor { e, bits, lo, li_ok });
        self.v.anchors.borrow_mut().insert(key, a.clone());
        a
    }

    /// Fc(dev): the content-layer fork point, from the ACL fork point and the held evidence.
    /// From rules 6 only evidence its identity signed counts.
    pub fn fork_point(&self, dev: &str) -> f64 {
        if let Some(f) = self.v.fc_memo.borrow().get(dev) {
            return *f;
        }
        let mut f = self
            .v
            .s
            .forks()
            .borrow()
            .f
            .get(dev)
            .map_or(f64::INFINITY, |&x| x as f64);
        let mine = self.v.by_dev.get(dev).map_or(&[][..], Vec::as_slice);
        if self.quantum() {
            let sealed = self.sealed_of(dev);
            if let Some((at, _)) = &sealed.fork {
                f = f.min(*at as f64);
            }
            for y in mine {
                if sealed.covered.contains(&y.id) {
                    f = f.min(self.acl_clash(y));
                }
            }
        } else {
            let mut by_seq: HashSet<i64> = HashSet::new();
            let mut by_prev: HashMap<&str, i64> = HashMap::new();
            for y in mine {
                if by_seq.contains(&y.seq) {
                    f = f.min(y.seq as f64);
                }
                by_seq.insert(y.seq);
                let pk = y.cprev.as_deref().unwrap_or("");
                match by_prev.get(pk).copied() {
                    Some(s2) => {
                        f = f.min(s2 as f64).min(y.seq as f64);
                        by_prev.insert(pk, s2.min(y.seq));
                    }
                    None => {
                        by_prev.insert(pk, y.seq);
                    }
                }
                f = f.min(self.acl_clash(y));
            }
        }
        self.v.fc_memo.borrow_mut().insert(js::id(dev), f);
        f
    }

    /// Where content event y contradicts its device's ACL events: one at its seq, or one below
    /// it that its position does not hold (the lowest such above the highest it holds).
    fn acl_clash(&self, y: &ContentEv) -> f64 {
        let acl = self.acl_of(&y.dev);
        let mut f = f64::INFINITY;
        for x in acl.iter().rev() {
            if x.e.seq == y.seq {
                f = f.min(y.seq as f64);
            }
            if x.e.seq >= y.seq {
                continue;
            }
            if x.i.is_some_and(|i| self.in_c(y, i)) {
                break;
            }
            f = f.min(x.e.seq as f64);
        }
        f
    }

    /// Rules 6: what device `dev`'s seals vouch for, from the held content. Each seal no later
    /// seal's walk reached heads a walk.
    fn sealed_of(&self, dev: &str) -> Rc<Sealed> {
        if let Some(s) = self.v.seal_memo.borrow().get(dev) {
            return s.clone();
        }
        let mine = self.v.by_dev.get(dev).map_or(&[][..], Vec::as_slice);
        let mut seals: Vec<&Rc<ContentEv>> = mine.iter().filter(|m| &*m.t == SEAL).collect();
        seals.sort_by(|a, b| b.seq.cmp(&a.seq).then_with(|| js::cmp(&a.id, &b.id)));
        let mut covered: HashSet<Id> = HashSet::new();
        let mut walks: Vec<Walk> = Vec::new();
        for s in seals {
            if covered.contains(&s.id) || walks.len() >= WALKS_MAX {
                continue;
            }
            let mut ids: HashSet<Id> = HashSet::new();
            let mut lo = s.seq as f64;
            let mut x: Option<&ContentEv> = Some(s);
            while let Some(e) = x {
                if ids.contains(&e.id) {
                    break;
                }
                ids.insert(e.id.clone());
                lo = e.seq as f64;
                let Some(cp) = &e.cprev else {
                    lo = f64::NEG_INFINITY;
                    break;
                };
                x = self
                    .v
                    .by_id
                    .get(cp)
                    .map(|p| &**p)
                    .filter(|p| *p.dev == *dev && p.seq < e.seq);
            }
            covered.extend(ids.iter().cloned());
            walks.push(Walk {
                ids,
                lo,
                hi: s.seq,
                head: s.id.clone(),
            });
        }
        let mut next: Map<Id, Id> = Map::default();
        let mut fork: Option<(i64, [Id; 2])> = None;
        for (wi, w) in walks.iter().enumerate() {
            for id in &w.ids {
                let e = &self.v.by_id[id];
                next.insert(js::id(e.cprev.as_deref().unwrap_or("")), id.clone());
                for (vi, v) in walks.iter().enumerate() {
                    let inside = e.seq as f64 >= v.lo && e.seq <= v.hi;
                    if vi != wi
                        && inside
                        && !v.ids.contains(id)
                        && fork.as_ref().is_none_or(|f| e.seq < f.0)
                    {
                        fork = Some((e.seq, [id.clone(), v.head.clone()]));
                    }
                }
            }
        }
        let out = Rc::new(Sealed {
            covered,
            walks,
            next,
            fork,
        });
        self.v
            .seal_memo
            .borrow_mut()
            .insert(js::id(dev), out.clone());
        out
    }

    /// Rules 6: whether m is positively left out by its device's seals.
    fn excluded(&self, m: &ContentEv) -> bool {
        if !self.quantum() {
            return false;
        }
        let sealed = self.sealed_of(&m.dev);
        let mut path: Vec<Id> = Vec::new();
        let mut seen: HashSet<Id> = HashSet::new();
        let mut out = false;
        let mut x: Option<&ContentEv> = Some(m);
        while let Some(e) = x {
            if seen.contains(&e.id) {
                break;
            }
            if let Some(memo) = self.v.excl_memo.borrow().get(&e.id) {
                out = *memo;
                break;
            }
            if sealed.covered.contains(&e.id) {
                break;
            }
            seen.insert(e.id.clone());
            path.push(e.id.clone());
            let taken = sealed.next.get(e.cprev.as_deref().unwrap_or(""));
            let at = e.seq;
            if sealed.walks.iter().any(|w| at as f64 >= w.lo && at <= w.hi)
                || taken.is_some_and(|t| *t != e.id)
                || self.acl_clash(e) < f64::INFINITY
            {
                out = true;
                break;
            }
            x = e
                .cprev
                .as_ref()
                .and_then(|p| self.v.by_id.get(p))
                .map(|p| &**p)
                .filter(|p| p.dev == e.dev);
        }
        let mut memo = self.v.excl_memo.borrow_mut();
        for id in path {
            memo.insert(id, out);
        }
        out
    }

    /// The ACL events of a device as evidence, by seq: those of S, and the headers of dropped
    /// ones outside the index.
    fn acl_of(&self, dev: &str) -> Rc<Vec<AclRef>> {
        if let Some(l) = self.v.acl_m.borrow().get(dev) {
            return l.clone();
        }
        let ix = self.ix;
        let mut l: Vec<AclRef> = ix
            .by_dev
            .get(dev)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .filter(|&&i| self.fe.in_s(i))
            .map(|&i| AclRef {
                i: Some(i),
                id: ix.ids[i].clone(),
                e: ix.ev[i].clone(),
            })
            .collect();
        if let Some(h) = self.acl.headers(self.cx) {
            for &k in h.by_dev.get(dev).map_or(EMPTY, Vec::as_slice) {
                let e = h.list[k].ev.clone();
                l.push(AclRef {
                    i: None,
                    id: e.id.clone(),
                    e,
                });
            }
        }
        l.sort_by_key(|x| x.e.seq);
        let l = Rc::new(l);
        self.v.acl_m.borrow_mut().insert(js::id(dev), l.clone());
        l
    }

    pub fn visible(&self, m: &ContentEv) -> bool {
        self.hidden(m).is_none()
    }

    pub fn hidden(&self, m: &ContentEv) -> Option<Hidden> {
        if &*m.t == "fcopy" && self.follow_label(m).is_none() {
            return Some(Hidden::Follow);
        }
        if let Some(h) = self.v.memo.borrow().get(&m.id) {
            return h.clone();
        }
        if self.v.busy.borrow().contains(&m.id) {
            return None;
        }
        self.v.busy.borrow_mut().insert(m.id.clone());
        let h = self.decide(m);
        self.v.busy.borrow_mut().remove(&m.id);
        self.v.memo.borrow_mut().insert(m.id.clone(), h.clone());
        h
    }

    fn decide(&self, m: &ContentEv) -> Option<Hidden> {
        if let Some(b) = self.base(m) {
            return Some(b);
        }
        if is_removal(&m.t) && self.quantum() && !self.sealed_of(&m.dev).covered.contains(&m.id) {
            return Some(Hidden::Unsealed);
        }
        if let Some(r) = self.redacted_by(m) {
            return Some(Hidden::Redacted { by: r.id.clone() });
        }
        if self.guest_refused(m) {
            return Some(Hidden::Guest);
        }
        if self.slowed(m) {
            return Some(Hidden::Slow);
        }
        if self.repeated_post(m) {
            return Some(Hidden::Dup);
        }
        self.off_part(m).map(|key| Hidden::Off { key: key.into() })
    }

    /// The webhook a message posts as: the one its `hook` names in St(m), when the message is in
    /// that webhook's channel, its author is the webhook's keeper and manages webhooks there.
    pub fn hook_of(&self, m: &ContentEv) -> Option<Value> {
        if &*m.t != "msg" {
            return None;
        }
        let mark = post_mark(&m.value()?)?;
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let hooks = f.hooks();
        let hook = hook_of(hooks.get(mark.get("hook")?.as_str()?)?)?;
        let ok = hook.get("keeper").and_then(Value::as_str) == Some(&*m.a)
            && hook.get("ch").and_then(Value::as_str) == Some(ch_of(m))
            && manages_hooks(&*f, &m.a);
        ok.then_some(hook)
    }

    /// The guest a message posts for: its `g`, when its author is a bridge the room lists in
    /// St(m), the room lets guests send there, and a member without roles may send in its
    /// channel.
    pub fn guest_of(&self, m: &ContentEv) -> Option<String> {
        let g = match &*m.t == "msg" {
            true => m.field("g"),
            false => None,
        };
        if !is_guest_id(g) {
            return None;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let v = parse_visitors(
            &f.visitors()
                .map_or(Value::Null, |c| Value::Object((*c).clone())),
        );
        let bridge = v["bridges"]
            .as_array()
            .is_some_and(|b| b.iter().any(|x| x.as_str() == Some(&*m.a)));
        let ok = bridge && v["chat"] == Value::Bool(true) && visitor_sends(&*f, ch_of(m));
        ok.then(|| g.and_then(Value::as_str).unwrap_or("").to_string())
    }

    /// A post of a listed bridge that names a guest the room does not take text from shows
    /// nowhere.
    fn guest_refused(&self, m: &ContentEv) -> bool {
        if &*m.t != "msg" || m.field("g").is_none() {
            return false;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let v = parse_visitors(
            &f.visitors()
                .map_or(Value::Null, |c| Value::Object((*c).clone())),
        );
        let bridge = v["bridges"]
            .as_array()
            .is_some_and(|b| b.iter().any(|x| x.as_str() == Some(&*m.a)));
        bridge && self.guest_of(m).is_none()
    }

    /// A webhook post two devices of its keeper both signed shows once.
    fn repeated_post(&self, m: &ContentEv) -> bool {
        let Some(key) = post_key(m) else {
            return false;
        };
        if self.hook_of(m).is_none() {
            return false;
        }
        self.v
            .posts
            .get(&key)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .any(|x| {
                x.id != m.id && later(m, x) && self.base(x).is_none() && self.hook_of(x).is_some()
            })
    }

    fn may_deliver(&self, m: &ContentEv) -> bool {
        let ch = ch_of(m);
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let by_managers = f
            .intake(ch)
            .is_some_and(|i| i.get("by").and_then(Value::as_str) == Some("managers"));
        f.mem(&m.a) && can_view(&*f, &m.a, ch, None) && (!by_managers || manages_follows(&*f, &m.a))
    }

    fn subscription(&self, m: &ContentEv) -> Option<Subscription> {
        if !self.may_deliver(m) {
            return None;
        }
        let fid = m.text("f")?;
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let fol = Subscription::of(f.fol().get(fid).map(|c| &**c))?;
        let ok =
            fol.ch == ch_of(m) && f.mem(&fol.keeper) && switches_at(&*f, &fol.ch).on("follow_in");
        ok.then_some(fol)
    }

    /// Content parents retain cross-device order even when the two devices' clocks disagree.
    fn signed_before(&self, a: &ContentEv, b: &ContentEv) -> bool {
        if a.id == b.id {
            return false;
        }
        if a.dev == b.dev {
            return a.seq < b.seq;
        }
        let mut open: Vec<Id> = b.prev.clone().unwrap_or_default();
        open.extend(b.cprev.clone());
        let mut seen: HashSet<Id> = HashSet::new();
        while let Some(id) = open.pop() {
            if id == a.id {
                return true;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            let Some(m) = self.v.by_id.get(&id) else {
                continue;
            };
            if m.dev == a.dev && m.seq > a.seq {
                return true;
            }
            open.extend(m.prev.clone().unwrap_or_default());
            open.extend(m.cprev.clone());
        }
        self.after(a, b) && !self.after(b, a)
    }

    /// The delivery state each follow reports, for the versions asked about.
    pub fn follow_reports(&self, versions: &Map<String, String>) -> Map<String, Value> {
        let mut out = Map::default();
        for (id, version) in versions {
            let Some(events) = self.v.status_events.get(id) else {
                continue;
            };
            let at: Vec<&ContentEv> = events
                .iter()
                .map(|e| &**e)
                .filter(|e| self.follow_status(e).is_some_and(|s| s.1 == *version))
                .collect();
            let before = |a: &ContentEv, b: &ContentEv| self.signed_before(a, b);
            let winner = crate::follow::follow_frontier(&at, &before, false);
            if let Some((_, _, state)) = winner.and_then(|w| self.follow_status(w)) {
                out.insert(id.clone(), state);
            }
        }
        out
    }

    /// A follow status event as read: its follow, the follow's version and the state it says.
    pub fn follow_status(&self, m: &ContentEv) -> Option<(String, String, Value)> {
        if &*m.t != "fstate" || !self.may_deliver(m) {
            return None;
        }
        let fid = m.text("f")?;
        if !self.visible(m) {
            return None;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let fol = Subscription::of(f.fol().get(fid).map(|c| &**c))?;
        let stamp = f
            .follow_writes()
            .get(&*format!("fol:{fid}"))
            .map(|s| s.event.to_string())?;
        if fol.ch != ch_of(m) {
            return None;
        }
        let state = match (m.text("s"), m.text("why")) {
            (Some("live"), _) => json!("live"),
            (Some("paused"), Some("source_off")) => json!({ "paused": "source_off" }),
            (
                Some("ended"),
                Some(w @ ("removed_by_source" | "source_deleted" | "not_announcement")),
            ) => {
                json!({ "ended": w })
            }
            _ => return None,
        };
        Some((fol.id, stamp, state))
    }

    pub fn follow_label(&self, m: &ContentEv) -> Option<FollowLabel> {
        let subscription = |e: &ContentEv| self.subscription(e);
        let delivers = |e: &ContentEv| self.may_deliver(e);
        let sound = |e: &ContentEv| self.base(e).is_none() && self.off_part(e).is_none();
        let before = |a: &ContentEv, b: &ContentEv| self.signed_before(a, b);
        self.v.follows.label(
            m,
            &Rights {
                subscription: &subscription,
                delivers: &delivers,
                sound: &sound,
                before: &before,
            },
        )
    }

    /// Features (a display rule): an event with a part whose feature its room had turned off in
    /// St(m) is hidden.
    fn off_part(&self, m: &ContentEv) -> Option<&'static str> {
        let parts: Vec<&str> = match (&m.parts, &m.c) {
            (Some(p), _) => p.iter().map(String::as_str).collect(),
            (None, Some(c)) => parts_of(&m.t, c),
            (None, None) => return None,
        };
        if parts.is_empty() {
            return None;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        switches_at(&*f, ch_of(m)).off_parts(&parts)
    }

    /// The time of P's latest held message in `ch` that counts for slow mode.
    pub fn last_in(&self, p: &str, ch: &str) -> Option<i64> {
        let l = self.v.msgs.get(&format!("{p}\u{1}{ch}"))?;
        l.iter()
            .rev()
            .find(|m| self.base(m).is_none())
            .map(|m| m.ts)
    }

    /// Whether m is hidden for what its author's device and membership say (a fork, a
    /// revocation, a cut, a removal, a wiping ban), apart from redactions and slow mode.
    fn base(&self, m: &ContentEv) -> Option<Hidden> {
        if let Some(h) = self.v.base_memo.borrow().get(&m.id) {
            return h.clone();
        }
        let ix = self.ix;
        let mut h = None;
        if m.seq as f64 >= self.fork_point(&m.dev) {
            h = Some(Hidden::Fork);
        } else if self.excluded(m) {
            h = Some(Hidden::Excluded);
        } else if let Some((r, _)) = self
            .v
            .marks
            .get(&m.dev)
            .into_iter()
            .flatten()
            .find(|(_, seen)| m.seq > *seen)
        {
            h = Some(Hidden::Revoked {
                by: ix.ids[*r].clone(),
            });
        }
        if h.is_none()
            && let Some(at) = self.cascade_cut(m)
        {
            h = Some(Hidden::Cut { at });
        }
        if h.is_none()
            && let Some(d) = self.removed_by(m)
        {
            h = Some(Hidden::Removed {
                by: ix.ids[d].clone(),
            });
        }
        if h.is_none()
            && let Some(b) = self.wiped_by(&m.a, Some(m.ts))
        {
            h = Some(Hidden::Wipe {
                by: ix.ids[b].clone(),
            });
        }
        if h.is_none() && &*m.t == "msg" && ix.intake_ev.contains_key(ch_of(m)) {
            let st = self.state_of(m);
            let f = st.facts(ix);
            if let Some(intake) = f.intake(ch_of(m)) {
                let members = intake.get("members") != Some(&Value::Bool(false));
                let takes = Intake {
                    members,
                    webhooks: true,
                    followed: true,
                }
                .takes(Writer::Member);
                if !takes {
                    h = Some(Hidden::Intake);
                }
            }
        }
        self.v
            .base_memo
            .borrow_mut()
            .insert(m.id.clone(), h.clone());
        h
    }

    /// Slow mode (a display rule): a message sent inside its channel's slow-mode interval at its
    /// position, measured by ts from its author's previous held message in that channel, is
    /// hidden. Owners, Manage channels and Manage messages there are exempt.
    fn slowed(&self, m: &ContentEv) -> bool {
        let Some(ch) = m.text("ch") else {
            return false;
        };
        if &*m.t != "msg" {
            return false;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let slow = f
            .channel(ch)
            .and_then(|c| c.get("slow").and_then(js::safe_int));
        let Some(slow) = slow.filter(|&s| s > 0) else {
            return false;
        };
        // A bridge's guests each keep the channel's pace on their own.
        let g = self.guest_of(m);
        if g.is_none() && skips_slow_mode(&*f, &m.a, ch, None) {
            return false;
        }
        let Some(l) = msg_key(m).and_then(|k| self.v.msgs.get(&k)) else {
            return false;
        };
        let prev = l[..slot(l, m)].iter().rev().find(|x| {
            self.base(x).is_none() && g.as_deref().is_none_or(|g| x.text("g") == Some(g))
        });
        prev.is_some_and(|p| ((m.ts - p.ts) as f64) < slow as f64 * 1000.0)
    }

    /// The step-4 rule of Eval applied to m afterwards: at a stratum with cuts in C(m.ap), the
    /// cuts that the causes m's author is exposed to make on their own break m's authority,
    /// which the cuts above left intact, at an effective stratum below the stratum's.
    fn cascade_cut(&self, m: &ContentEv) -> Option<Rank> {
        let fe = &*self.fe;
        let ix = self.ix;
        let supports: Vec<usize> = [
            ix.mem_ev.get(&m.a),
            ix.unban_ev.get(&m.a),
            ix.intro_ev.get(&m.dev),
        ]
        .into_iter()
        .flat_map(|l| l.map_or(EMPTY, Vec::as_slice))
        .copied()
        .collect();
        if !supports.iter().any(|&x| fe.cut_ord(x) >= 0) {
            return None;
        }
        let an = self.anchor(m, false, None);
        let km = rank(&*an.lo.facts(ix), &m.a);
        for info in fe.strata_info(ix) {
            let s = info.s;
            if !supports
                .iter()
                .any(|&x| fe.cut_ord(x) as i64 == s && self.in_c(m, x))
            {
                continue;
            }
            let mut um = W::empty();
            for (i, &g) in info.causes.iter().enumerate() {
                if info.exposed(fe, ix, &an.e, g) {
                    um.set(i);
                }
            }
            if um.is_zero() {
                continue;
            }
            let a: Rc<dyn Anchor> = an.clone();
            if !Mono::new(
                ix,
                a.clone(),
                Some(fe.above(info.kk.clone())),
                None,
                BTreeSet::new(),
            )
            .authorized()
            {
                continue;
            }
            let n = |x: usize| {
                fe.cut_ord(x) as i64 == s && self.in_c(m, x) && info.in_w(fe, ix, x, &um)
            };
            if Mono::new(
                ix,
                a.clone(),
                Some(fe.above(info.kk.clone())),
                Some(&n),
                BTreeSet::new(),
            )
            .authorized()
            {
                continue;
            }
            let st = fe.above(info.kk.clone());
            let highs = self.highs(m, &|x| st.high(x));
            let ks = min_r(
                &km,
                &Mono::new(ix, a, Some(fe.above(info.kk.clone())), Some(&n), highs).me(),
            );
            if cmp(&ks, &info.kk) == Ordering::Less {
                return Some(info.kk.clone());
            }
        }
        None
    }

    /// The effective higher denies about m's author that m did not see as effective.
    fn highs(&self, m: &ContentEv, high: &dyn Fn(usize) -> bool) -> BTreeSet<usize> {
        self.fe
            .relevant_highs(self.ix, &m.a)
            .into_iter()
            .filter(|&d| high(d) && self.frontier(m, d))
            .collect()
    }

    /// frontier(m, d): m's position did not see d as effective.
    fn frontier(&self, m: &ContentEv, d: usize) -> bool {
        if !self.in_c(m, d) {
            return true;
        }
        let lo = self.state_of(m);
        let li = lo.idx().filter(|li| li.ix_token() == self.ix.token);
        !match li {
            Some(li) => li.eff(d),
            None => lo.has(self.ix, Status::Eff, &self.ix.ids[d]),
        }
    }

    /// A per-member deny of m's author that m did not see as effective, past the remover's
    /// watermark for m's device, at or above m's effective stratum, to which m's author is
    /// exposed (self-denies always), and that takes away m's authority.
    fn removed_by(&self, m: &ContentEv) -> Option<usize> {
        let ix = self.ix;
        let fe = &*self.fe;
        let ds = fe.against_member(&m.a);
        if ds.is_empty() {
            return None;
        }
        let an = self.anchor(m, true, None);
        let km = rank(&*an.lo.facts(ix), &m.a);
        for d in ds {
            let de = &ix.ev[d];
            if !self.frontier(m, d) || m.seq <= seen_for(de, &m.dev) {
                continue;
            }
            let kk = ix.k(d).clone();
            let st = fe.above(kk.clone());
            let a: Rc<dyn Anchor> = an.clone();
            let highs = self.highs(m, &|x| st.high(x));
            let ks = min_r(
                &km,
                &Mono::new(ix, a.clone(), Some(fe.above(kk.clone())), None, highs).me(),
            );
            if cmp(&ks, &kk) == Ordering::Greater {
                continue;
            }
            if !ix.is_self_d[d] {
                let view = View::new(ix, CauseView::new(ix, d, fe.above(kk.clone())));
                if !exposed_to(&an.e, de, &*local_facts(ix, d), &view, &kk) {
                    continue;
                }
            }
            if !Mono::new(
                ix,
                a.clone(),
                Some(fe.above(kk.clone())),
                None,
                BTreeSet::new(),
            )
            .authorized()
            {
                continue;
            }
            if Mono::new(ix, a, Some(fe.above(kk.clone())), None, BTreeSet::from([d])).authorized()
            {
                continue;
            }
            return Some(d);
        }
        None
    }

    /// An effective ban of P with `wipe` that still hides something of P's. With `ts`: one that
    /// hides a message P sent then.
    pub fn wiped_by(&self, p: &str, ts: Option<i64>) -> Option<usize> {
        let fe = &*self.fe;
        let ix = self.ix;
        let rules = ix
            .genesis
            .and_then(|g| ix.ev[g].c.get("rules"))
            .and_then(Value::as_i64);
        for &b in ix.ban_ev.get(p).map_or(EMPTY, Vec::as_slice) {
            if !fe.in_s(b) || !fe.is_eff_i(b) || ix.ev[b].c.get("wipe") != Some(&Value::Bool(true))
            {
                continue;
            }
            let kb = ix.k(b);
            let lifted = ix
                .unban_ev
                .get(p)
                .map_or(EMPTY, Vec::as_slice)
                .iter()
                .any(|&u| {
                    fe.in_s(u)
                        && !fe.is_void_i(u)
                        && ix.before(b, u)
                        && cmp(ix.k(u), kb) != Ordering::Less
                });
            if ban_wipes(
                rules,
                ix.ev[b].ts as f64,
                &ix.ev[b].c,
                ts.map(|t| t as f64),
                lifted,
            ) {
                return Some(b);
            }
        }
        None
    }

    /// A visible redaction of t positioned at or after t, by t's author, an owner, or a member
    /// with Manage messages ranked above t's author in the redaction's admission state who is not
    /// timed out then. A purge that names t counts the same way.
    pub fn redacted_by(&self, t: &ContentEv) -> Option<Rc<ContentEv>> {
        for r in self.v.aimed(&t.id) {
            if &*r.t == "redact" && self.can_remove(t, r) {
                return Some(r.clone());
            }
        }
        self.purges_of(t)
            .into_iter()
            .find(|r| self.names(r, t) && self.can_remove(t, r))
    }

    /// The purges that may name t: the ones listing it, and the ranges of its channel.
    fn purges_of(&self, t: &ContentEv) -> Vec<Rc<ContentEv>> {
        if &*t.t != "msg" {
            return Vec::new();
        }
        let mut out: Vec<Rc<ContentEv>> = self
            .v
            .aimed(&t.id)
            .iter()
            .filter(|r| &*r.t == "purge")
            .cloned()
            .collect();
        if let Some(r) = self.v.ranged.get(ch_of(t)) {
            out.extend(r.iter().cloned());
        }
        out
    }

    /// Whether purge r names t, from someone who could read its channel when signing it.
    fn names(&self, r: &ContentEv, t: &ContentEv) -> bool {
        let Some(p) = self.v.purges.get(&r.id) else {
            return false;
        };
        let st = self.state_of(r);
        let f = st.facts(self.ix);
        can_view(&*f, &r.a, ch_of(r), None)
            && purge_names(
                p,
                r.ts as f64,
                &PurgeTarget {
                    id: &t.id,
                    ts: t.ts as f64,
                    author: &t.a,
                    thread: t.text("thread"),
                },
            )
    }

    fn can_remove(&self, t: &ContentEv, r: &ContentEv) -> bool {
        if !same_ch(t, r) || !self.after(t, r) || !self.visible(r) {
            return false;
        }
        if r.a == t.a || self.ix.owners.contains(&r.a) {
            return true;
        }
        let st = self.state_of(r);
        let f = st.facts(self.ix);
        may_delete(&*f, &r.a, ch_of(r), timed_out_at(&*f, r), None)
            && gt(&rank(&*f, &r.a), &rank(&*f, &t.a))
    }

    fn can_remove_preview(&self, t: &ContentEv, r: &ContentEv) -> bool {
        let st = self.state_of(r);
        let f = st.facts(self.ix);
        (r.a == t.a || f.timeout(&r.a).unwrap_or(f64::NEG_INFINITY) <= r.ts as f64)
            && can_view(&*f, &r.a, ch_of(r), None)
            && self.can_remove(t, r)
    }

    pub fn preview_choice(&self, t: &ContentEv) -> Option<PreviewChoice> {
        if &*t.t != "msg" {
            return None;
        }
        let mut choices = Vec::new();
        for r in self.v.aimed(&t.id) {
            if !matches!(&*r.t, "edit" | "unembed") || !same_ch(t, r) {
                continue;
            }
            let Some(choice) = preview_choice(&r.id, r.ts, r.c.as_ref()) else {
                continue;
            };
            let allowed = match &*r.t == "edit" {
                true => r.a == t.a && self.after(t, r) && self.visible(r),
                false => choice.hidden && self.can_remove_preview(t, r),
            };
            if allowed {
                choices.push(choice);
            }
        }
        latest_preview(choices)
    }

    pub fn removed_cards(&self, t: &ContentEv) -> Vec<String> {
        if &*t.t != "msg" {
            return Vec::new();
        }
        let mut removed: BTreeSet<String> = BTreeSet::new();
        for r in self.v.aimed(&t.id) {
            if &*r.t != "unembed" {
                continue;
            }
            let key = r
                .field("key")
                .filter(|k| rchat_p2p_proto::content::is_event_id(k))
                .and_then(Value::as_str);
            let Some(key) = key else {
                continue;
            };
            if !same_ch(t, r) || !self.can_remove_preview(t, r) {
                continue;
            }
            removed.insert(key.to_string());
        }
        let mut out: Vec<String> = removed.into_iter().collect();
        out.sort_by(|a, b| js::cmp(a, b));
        out
    }

    /// Authorized event ids only. Their ballot choices and option text stay in storage.
    pub fn poll_effects(&self, t: &ContentEv) -> Vec<Id> {
        if &*t.t != "msg" || !t.on("poll") {
            return Vec::new();
        }
        let ch = ch_of(t);
        let mut out = Vec::new();
        for e in self.v.aimed(&t.id) {
            if !matches!(&*e.t, "ballot" | "poll_state" | "poll_opt") {
                continue;
            }
            if !same_ch(t, e) || !self.after(t, e) || !self.visible(e) {
                continue;
            }
            let st = self.state_of(e);
            let f = st.facts(self.ix);
            if !f.mem(&e.a)
                || !can_view(&*f, &e.a, ch, None)
                || f.timeout(&e.a).unwrap_or(0.0) > e.ts as f64
            {
                continue;
            }
            let ok = match &*e.t == "poll_state" {
                true => {
                    (e.a == t.a && can_send(&*f, &e.a, ch, None))
                        || may_delete(&*f, &e.a, ch, timed_out_at(&*f, e), None)
                }
                false => can_send(&*f, &e.a, ch, None),
            };
            if ok {
                out.push(e.id.clone());
            }
        }
        out
    }

    /// The pin that decides whether t is pinned: the latest (ts, id) of the visible pins at or
    /// after t by members with Manage messages in their admission state; t must be visible.
    pub fn pin_of(&self, t: &ContentEv) -> Option<Rc<ContentEv>> {
        if !self.visible(t) {
            return None;
        }
        let mut best: Option<&Rc<ContentEv>> = None;
        for p in self.v.aimed(&t.id) {
            if &*p.t != "pin" || !same_ch(t, p) || !self.after(t, p) || !self.visible(p) {
                continue;
            }
            let st = self.state_of(p);
            let f = st.facts(self.ix);
            if !may_pin(&*f, &p.a, ch_of(p), None) {
                continue;
            }
            if best.is_none_or(|b| later(p, b)) {
                best = Some(p);
            }
        }
        best.cloned()
    }

    pub fn pinned(&self, t: &ContentEv) -> bool {
        self.pin_of(t).is_some_and(|p| p.on("on"))
    }

    /// Only top-level messages may be published. Each choice uses the policy at its own signed
    /// position. Disabling automatic publication later leaves earlier publications intact.
    pub fn publication(&self, t: &ContentEv) -> Option<Publication> {
        let ch = ch_of(t);
        if &*t.t != "msg"
            || !self.ix.annc_ev.contains_key(ch)
            || truthy(t.field("thread"))
            || !self.visible(t)
        {
            return None;
        }
        let st = self.state_of(t);
        let at = st.facts(self.ix);
        let original = at.annc(ch);
        let auto = original.as_ref().is_some_and(|o| {
            o.get("on") == Some(&Value::Bool(true)) && o.get("auto") == Some(&Value::Bool(true))
        }) && switches_at(&*at, ch).on("follow_out");
        let after = |a: &ContentEv, b: &ContentEv| self.after(a, b);
        let allowed = |mark: &ContentEv| {
            let st = self.state_of(mark);
            let f = st.facts(self.ix);
            self.visible(mark)
                && f.timeout(&mark.a).unwrap_or(f64::NEG_INFINITY) <= mark.ts as f64
                && f.annc(ch)
                    .is_some_and(|a| a.get("on") == Some(&Value::Bool(true)))
                && switches_at(&*f, ch).on("follow_out")
                && can_view(&*f, &mark.a, ch, None)
                && may_publish(
                    mark.a == t.a,
                    can_send(&*f, &mark.a, ch, None)
                        && f.intake(ch)
                            .is_none_or(|i| i.get("members") != Some(&Value::Bool(false))),
                    may_delete(&*f, &mark.a, ch, timed_out_at(&*f, mark), None),
                )
        };
        let mut selected = publication_of(t, self.v.aimed(&t.id).iter(), auto, &after, &allowed)?;
        if selected.published_at.is_some() && selected.event.is_none() {
            let stamp = at
                .follow_writes()
                .get(&*format!("annc:{ch}"))
                .map(|s| s.event.clone());
            selected.automatic = stamp;
        }
        Some(selected)
    }

    /// A message's latest text, descriptions and cards, each from the signed edit that decides
    /// it. The text follows the switch when it was signed.
    pub fn edits_of(&self, t: &ContentEv) -> [Option<Rc<ContentEv>>; 3] {
        let mut body: Option<&Rc<ContentEv>> = None;
        let mut alts: Option<&Rc<ContentEv>> = None;
        let mut cards: Option<&Rc<ContentEv>> = None;
        for e in self.v.aimed(&t.id) {
            let hides =
                e.c.as_ref()
                    .is_some_and(|c| c.get("noemb").is_some_and(Value::is_boolean));
            if &*e.t != "edit"
                || e.a != t.a
                || hides
                || !same_ch(t, e)
                || !self.after(t, e)
                || !self.visible(e)
            {
                continue;
            }
            if body.is_none_or(|b| later(e, b)) {
                let st = self.state_of(e);
                let f = st.facts(self.ix);
                if switches_at(&*f, ch_of(e)).on("edits") {
                    body = Some(e);
                }
            }
            if truthy(e.field("alts")) && alts.is_none_or(|a| later(e, a)) {
                alts = Some(e);
            }
            if truthy(e.field("emb")) && cards.is_none_or(|c| later(e, c)) {
                cards = Some(e);
            }
        }
        [body.cloned(), alts.cloned(), cards.cloned()]
    }

    pub fn edit_of(&self, t: &ContentEv) -> Option<Rc<ContentEv>> {
        let [body, _, _] = self.edits_of(t);
        body
    }

    /// The reactions on t that show: per (author, key), the latest visible one, if it is on.
    pub fn reactions(&self, t: &ContentEv) -> Vec<Rc<ContentEv>> {
        self.reactions_at(&t.id, &|r| {
            same_ch(t, r) && (&*t.t != "pin" || self.after(t, r))
        })
    }

    /// System lines move with the setting. Reactions stay in the channel in which they were
    /// signed.
    pub fn line_reactions(&self, i: usize) -> Vec<Rc<ContentEv>> {
        let id = &self.ix.ids[i];
        if !self.v.aimed.contains_key(&**id) {
            return Vec::new();
        }
        let t = &self.ix.ev[i].t;
        let now = system_of(&*self.v.s.facts(self.ix));
        let Some(ch) = now.ch.clone() else {
            return Vec::new();
        };
        if system_line(t, &now).is_none() {
            return Vec::new();
        }
        self.reactions_at(id, &|r| {
            if ch_of(r) != &*ch || !self.in_c(r, i) {
                return false;
            }
            let st = self.state_of(r);
            let at = system_of(&*st.facts(self.ix));
            at.ch.as_deref() == Some(&*ch) && system_line(t, &at).is_some()
        })
    }

    fn reactions_at(&self, id: &str, accepts: &dyn Fn(&ContentEv) -> bool) -> Vec<Rc<ContentEv>> {
        let mut best: Map<String, &Rc<ContentEv>> = Map::default();
        for r in self.v.aimed(id) {
            let Some(key) = r.text("key") else {
                continue;
            };
            if &*r.t != "react" || !accepts(r) || !self.visible(r) {
                continue;
            }
            let key = match rchat_content::reactions::key(key).is_some() {
                true => key.replace('\u{fe0f}', ""),
                false => key.to_string(),
            };
            let k = format!("{}\u{1}{key}", r.a);
            if best.get(&k).is_none_or(|b| later(r, b)) {
                best.insert(k, r);
            }
        }
        best.into_values().filter(|r| r.on("on")).cloned().collect()
    }

    /// A mention of everyone uses the author's permission and the channel's choice when signed.
    pub fn mentions_everyone(&self, m: &ContentEv) -> bool {
        if !m.on("everyone") {
            return false;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let ch = ch_of(m);
        may_mention_everyone(&*f, &m.a, ch, None) && switches_at(&*f, ch).on("mention_everyone")
    }

    pub fn group_rights(&self, m: &ContentEv) -> Option<GroupRights> {
        let roles_v = m.field("roles");
        if &*m.t != "msg" || m.c.is_none() || (!m.on("here") && !truthy(roles_v)) {
            return None;
        }
        let st = self.state_of(m);
        let f = st.facts(self.ix);
        let ch = ch_of(m);
        let mass = may_mention_everyone(&*f, &m.a, ch, None);
        let here = m.on("here") && mass && switches_at(&*f, ch).on("mention_everyone");
        let roles: Vec<MentionRole> = signed_roles(roles_v)
            .into_iter()
            .filter_map(|id| {
                if !f.role(&id) {
                    return None;
                }
                let meta = f.role_meta(&id);
                let mentionable = meta
                    .as_ref()
                    .is_some_and(|m| m.get("ment") == Some(&Value::Bool(true)));
                if !mass && !mentionable {
                    return None;
                }
                let name = meta
                    .as_ref()
                    .and_then(|m| m.get("name").filter(|n| !n.is_null()).cloned())
                    .or_else(|| {
                        self.ix
                            .role_create
                            .get(&id)
                            .and_then(|&i| self.ix.ev[i].c.get("name").cloned())
                    });
                Some(MentionRole {
                    id,
                    name: name
                        .and_then(|n| n.as_str().map(str::to_string))
                        .unwrap_or_else(|| "Role".into()),
                    mentionable,
                })
            })
            .collect();
        (here || !roles.is_empty()).then_some(GroupRights { here, roles })
    }

    /// m belongs to X's history under `joined` if m is X's own or its position holds the live
    /// join (or genesis) that starts X's current membership.
    pub fn in_history(&self, m: &ContentEv, x: &str) -> bool {
        if &*m.a == x {
            return true;
        }
        let fe = &*self.fe;
        let ix = self.ix;
        let rem = ix.rem_ev.get(x).map_or(EMPTY, Vec::as_slice);
        for &g in ix.mem_ev.get(x).map_or(EMPTY, Vec::as_slice) {
            if !fe.in_s(g) || fe.is_void_i(g) {
                continue;
            }
            if !rem
                .iter()
                .all(|&r| !fe.in_s(r) || !fe.is_eff_i(r) || ix.before(r, g))
            {
                continue;
            }
            if self.in_c(m, g) {
                return true;
            }
        }
        false
    }

    /// The held messages purge r names.
    pub fn purged_by(&self, r: &ContentEv) -> Vec<Rc<ContentEv>> {
        let Some(p) = self.v.purges.get(&r.id) else {
            return Vec::new();
        };
        let pool: Vec<Rc<ContentEv>> = match &p.ids {
            Some(ids) => ids
                .iter()
                .filter_map(|id| self.v.by_id.get(id.as_str()).cloned())
                .collect(),
            None => self.v.by_id.values().cloned().collect(),
        };
        pool.into_iter()
            .filter(|t| &*t.t == "msg" && same_ch(t, r) && self.names(r, t))
            .collect()
    }

    // ----- Storage -----

    /// Why m goes from storage with its header: at or past its device's fork point, or past the
    /// watermark of a revocation of its device in force.
    pub fn drop_kind(&self, m: &ContentEv) -> Option<&'static str> {
        if m.seq as f64 >= self.fork_point(&m.dev) {
            return Some("fork");
        }
        let revoked = self
            .v
            .marks
            .get(&m.dev)
            .is_some_and(|l| l.iter().any(|(_, seen)| m.seq > *seen));
        revoked.then_some("revoked")
    }

    /// The held evidence pair against `dev` with the lowest fork point (ties: the lowest ids),
    /// from its ACL events and its content. `signed`: only events signed by their identity.
    pub fn evidence(&self, dev: &str, signed: bool) -> Option<Evidence> {
        let mut best: Option<Evidence> = None;
        let mut take = |f: i64, a: &ProofHeader, b: &ProofHeader| {
            let (x, y) = match js::lt(&a.id, &b.id) {
                true => (a, b),
                false => (b, a),
            };
            let better = best.as_ref().is_none_or(|bst| {
                f < bst.f
                    || (f == bst.f
                        && (js::lt(&x.id, &bst.x.id)
                            || (x.id == bst.x.id && js::lt(&y.id, &bst.y.id))))
            });
            if better {
                best = Some(Evidence {
                    f,
                    x: x.clone(),
                    y: y.clone(),
                });
            }
        };
        let all = self.acl_of(dev);
        let acl: Vec<&AclRef> = all
            .iter()
            .filter(|x| !signed || x.e.ikh.is_some())
            .collect();
        let acl_h = |x: &AclRef| ProofHeader {
            id: x.id.clone(),
            a: x.e.relay.clone().unwrap_or_else(|| x.e.a.clone()),
            dev: js::id(dev),
            seq: x.e.seq,
            l: 'a',
            ap: x.e.ap.clone(),
            aprev: x.e.aprev.clone(),
            cprev: None,
            ikh: x.e.ikh.clone(),
        };
        let mut by_seq: Map<i64, ProofHeader> = Map::default();
        let mut by_prev: Map<Id, ProofHeader> = Map::default();
        for x in &acl {
            let h = acl_h(x);
            match by_seq.get(&h.seq) {
                Some(s) => take(h.seq, s, &h),
                None => {
                    by_seq.insert(h.seq, h.clone());
                }
            }
            let k = h.aprev.clone().unwrap_or_else(js::blank);
            match by_prev.get(&k) {
                Some(p) => take(p.seq.min(h.seq), p, &h),
                None => {
                    by_prev.insert(k, h.clone());
                }
            }
        }
        let mut c_seq: Map<i64, ProofHeader> = Map::default();
        let mut c_prev: Map<Id, ProofHeader> = Map::default();
        for m in self.v.by_dev.get(dev).map_or(&[][..], Vec::as_slice) {
            if signed && (&*m.t != SEAL || m.ikh.is_none()) {
                continue;
            }
            let h = ProofHeader {
                id: m.id.clone(),
                a: m.a.clone(),
                dev: js::id(dev),
                seq: m.seq,
                l: 'c',
                ap: m.ap.clone(),
                aprev: None,
                cprev: m.cprev.clone(),
                ikh: m.ikh.clone(),
            };
            if let Some(a) = by_seq.get(&m.seq) {
                take(m.seq, a, &h);
            }
            match c_seq.get(&m.seq) {
                Some(s) => take(m.seq, s, &h),
                None => {
                    c_seq.insert(m.seq, h.clone());
                }
            }
            let k = m.cprev.clone().unwrap_or_else(js::blank);
            match c_prev.get(&k) {
                Some(p) => take(p.seq.min(m.seq), p, &h),
                None => {
                    c_prev.insert(k, h.clone());
                }
            }
            let mut low: Option<usize> = None;
            for (j, x) in acl.iter().enumerate().rev() {
                if x.e.seq >= m.seq {
                    continue;
                }
                if x.i.is_some_and(|i| self.in_c(m, i)) {
                    break;
                }
                low = Some(j);
            }
            if let Some(j) = low {
                take(acl[j].e.seq, &acl_h(acl[j]), &h);
            }
        }
        best
    }

    /// The content of the evidence pair that defines Fc(dev) below the ACL fork point: kept with
    /// its header when the rest past Fc goes.
    pub fn fc_pair(&self, dev: &str) -> BTreeSet<Id> {
        let mut out = BTreeSet::new();
        let acl_f = self
            .v
            .s
            .forks()
            .borrow()
            .f
            .get(dev)
            .map_or(f64::INFINITY, |&x| x as f64);
        if self.quantum() {
            let sealed = self.sealed_of(dev);
            let f = self.fork_point(dev);
            if let Some((at, pair)) = &sealed.fork
                && *at as f64 == f
                && f < acl_f
            {
                out.extend(pair.iter().cloned());
            }
            return out;
        }
        let Some(ev) = self.evidence(dev, false) else {
            return out;
        };
        if ev.f as f64 >= acl_f {
            return out;
        }
        for h in [&ev.x, &ev.y] {
            if h.l == 'c' {
                out.insert(h.id.clone());
            }
        }
        out
    }

    /// A counted redaction of t by its own author, whatever else hides t.
    pub fn self_redacted(&self, t: &ContentEv) -> bool {
        let own =
            |r: &ContentEv| r.a == t.a && same_ch(t, r) && self.after(t, r) && self.visible(r);
        self.v
            .aimed(&t.id)
            .iter()
            .any(|r| &*r.t == "redact" && own(r))
            || self.purges_of(t).iter().any(|r| self.names(r, t) && own(r))
    }

    /// Content that a removal, a ban that hides everything, a cut or a redaction may hide.
    pub fn may_hide(&self, m: &ContentEv) -> bool {
        if self
            .v
            .aimed(&m.id)
            .iter()
            .any(|r| matches!(&*r.t, "redact" | "purge"))
        {
            return true;
        }
        if &*m.t == "msg" && self.v.ranged.contains_key(ch_of(m)) {
            return true;
        }
        let key = format!("{}\u{1}{}", m.a, m.dev);
        if let Some(h) = self.v.hide_memo.borrow().get(&key) {
            return *h;
        }
        let fe = &*self.fe;
        let ix = self.ix;
        let mut h = !fe.against_member(&m.a).is_empty() || self.wiped_by(&m.a, None).is_some();
        for l in [
            ix.mem_ev.get(&m.a),
            ix.unban_ev.get(&m.a),
            ix.intro_ev.get(&m.dev),
        ] {
            if l.map_or(EMPTY, Vec::as_slice)
                .iter()
                .any(|&x| fe.cut_ord(x) >= 0)
            {
                h = true;
            }
        }
        self.v.hide_memo.borrow_mut().insert(key, h);
        h
    }

    /// The held content `may_hide` picks, to look at for purges.
    pub fn hideable(&self) -> Vec<Rc<ContentEv>> {
        self.v
            .by_id
            .values()
            .filter(|m| self.may_hide(m))
            .cloned()
            .collect()
    }

    /// S2 and S3 of a moderator's redaction r of t.
    pub fn stable_redaction(&self, r: &ContentEv, t: &ContentEv) -> bool {
        if !self.redaction_witnessed(r, t) {
            return false;
        }
        let Some(ps) = self.position_of(r) else {
            return false;
        };
        let after = |i: usize| ps.iter().all(|&p| self.ix.has(i, p));
        let k = {
            let st = self.state_of(r);
            rank(&*st.facts(self.ix), &r.a)
        };
        let anchor: Rc<dyn Anchor> = match &*r.t == "purge" {
            true => self.anchor(r, true, Some(t)),
            false => self.anchor(r, true, None),
        };
        uncontested(&self.fe, self.ix, anchor, &k, &|i| {
            !self.in_c(r, i) && !after(i)
        })
    }

    /// S2 of a moderator's redaction r of t alone.
    pub fn redaction_witnessed(&self, r: &ContentEv, t: &ContentEv) -> bool {
        let ix = self.ix;
        let Some(ps) = self.position_of(r) else {
            return false;
        };
        let holds = |i: usize| {
            let acks = ix.ev[i].c.get("ack").and_then(Value::as_array);
            acks.is_some_and(|l| l.iter().any(|x| x.as_str() == Some(&*r.id)))
                && ps.iter().all(|&p| ix.has(i, p))
        };
        let from = ps.iter().max().map_or(i64::MIN, |&m| m as i64 + 1);
        witnessed(&self.fe, ix, from, &holds, &[&r.a, &t.a])
    }

    fn position_of(&self, m: &ContentEv) -> Option<Vec<usize>> {
        m.ap.iter().map(|p| self.ix.at.get(p).copied()).collect()
    }
}
