//! The rules of P2P server ACL events: event classes, the authority column (what an event relies
//! on, so what a deny can take away), the guards (admission only) and the protection predicates.
//! Permission decisions are the shared rules' (`rchat-perms`); wire bits these rules do not know
//! are compared bit for bit.

use std::cmp::Ordering;
use std::rc::Rc;

use rchat_p2p_proto::canonical::canonical;
use rchat_perms::Mask;
use rchat_perms::admins;
use rchat_perms::delta;
use rchat_perms::eval::{self as peval, Mode, Ow, Who};
use rchat_perms::hier::{self, Actor, Tie, Tier};
use rchat_perms::invites;
use rchat_perms::masks::MGMT;
use rchat_perms::registry::{p2p_wire, value as bit};
use rchat_perms::rules::{self as prules, Ruleset, from_wire, to_wire};
use serde_json::Value;

use crate::facts::{ChanFacts, ChanReader, EvalResult, Facts, FactsQ, NO_CHANNELS};
use crate::js::{self, C, Content, Fields, Id, blank, wire};
use crate::limits::{Agreed, EvalLimits};

pub use rchat_p2p_proto::acl_content::{
    BAN_PURGE_H_MAX, BAN_REASON_MAX, NONCE_LEN, RULES_ADMINS, RULES_NEXT, RULES_QUANTUM,
    RULES_TEXT_ONLY, RULES_VERSION,
};

/// The rules version from which a poll needs Create polls.
pub const RULES_POLLS: i64 = 6;
/// The rules version from which reading a channel's earlier messages is a permission of its own.
pub const RULES_HISTORY: i64 = 6;

/// A rank: a position and its tie. Owners rank at infinity, admins at `f64::MAX`, a member
/// without roles at -1, someone outside at minus infinity.
#[derive(Clone, Debug, PartialEq)]
pub struct Rank(pub f64, pub Id);

pub const ADMIN_POS: f64 = f64::MAX;

pub fn top() -> Rank {
    Rank(f64::INFINITY, blank())
}
pub fn bot() -> Rank {
    Rank(-1.0, blank())
}
pub fn neg() -> Rank {
    Rank(f64::NEG_INFINITY, blank())
}
pub fn admin_rank() -> Rank {
    Rank(ADMIN_POS, blank())
}

pub fn cmp(a: &Rank, b: &Rank) -> Ordering {
    if a.0 != b.0 {
        return match a.0 < b.0 {
            true => Ordering::Less,
            false => Ordering::Greater,
        };
    }
    js::cmp(&a.1, &b.1)
}
pub fn gt(a: &Rank, b: &Rank) -> bool {
    cmp(a, b) == Ordering::Greater
}
pub fn min_r(a: &Rank, b: &Rank) -> Rank {
    match cmp(a, b) != Ordering::Greater {
        true => a.clone(),
        false => b.clone(),
    }
}
/// A rank as text, as replicas key ranks by it.
pub fn rkey(r: &Rank) -> String {
    format!("{}/{}", js::num(r.0), r.1)
}

pub const MANAGE_CHANNELS: u32 = p2p_wire("ManageChannels");
pub const MANAGE_MESSAGES: u32 = p2p_wire("DeleteMessages");
pub const KICK: u32 = p2p_wire("Kick");
pub const SERVER: u32 = p2p_wire("ManageServer");
pub const ROLES: u32 = p2p_wire("ManageRoles");
pub const BAN: u32 = p2p_wire("BanMembers");
pub const INVITE: u32 = p2p_wire("CreateInvites");
pub const MENTION: u32 = p2p_wire("MentionEveryone");
pub const VIEW: u32 = p2p_wire("ViewChannels");
pub const SEND: u32 = p2p_wire("SendMessages");
pub const TIMEOUT: u32 = p2p_wire("TimeoutMembers");
pub const CHANNELS: u32 = MANAGE_CHANNELS;
pub const MESSAGES: u32 = MANAGE_MESSAGES;
/// Reset server profiles: read from rules [`RULES_NEXT`] on. Up to rules 4, Kick stands in for it.
pub const PROFILES: u32 = p2p_wire("ManageProfiles");
/// Change server profile: read from rules [`RULES_NEXT`] on. Before, every member may.
pub const CHANGE_PROFILE: u32 = p2p_wire("ChangeProfile");
pub const ALL: u32 = 0x7fff_ffff;
pub const MODBITS: u32 = KICK | BAN | ROLES | CHANNELS | SERVER | MESSAGES;
pub const EVERYONE: &str = "everyone";

const fn wire_at(rules: i64, mask: Mask) -> u32 {
    to_wire(mask, rules, 0)
}
const fn wire_of(mask: Mask) -> u32 {
    wire_at(RULES_NEXT, mask)
}
const WEBHOOKS: u32 = wire_of(bit("ManageWebhooks"));
const REPORTS: u32 = wire_of(bit("ManageReports"));
const AUTOMATIONS: u32 = wire_of(bit("ManageAutomations"));
const SEND_GROUP: u32 =
    wire_of(bit("AddReactions") | bit("AttachFiles") | bit("EmbedLinks") | bit("StartThreads"));
const VIEW_GROUP: u32 = wire_of(bit("Connect") | bit("Speak") | bit("Video"));
const POLLS: u32 = wire_at(RULES_POLLS, bit("CreatePolls"));

pub fn quantum_rules(rules: Option<i64>) -> bool {
    rules.is_some_and(|r| r >= RULES_QUANTUM)
}
pub fn known_rules(rules: Option<i64>) -> bool {
    matches!(
        rules,
        Some(2 | RULES_TEXT_ONLY | RULES_NEXT | RULES_VERSION)
    )
}
/// The rules version permissions are decided under: a room's own, or the current one.
pub fn rules_of(rules: Option<i64>) -> i64 {
    match known_rules(rules) {
        true => rules.unwrap_or(RULES_VERSION),
        false => RULES_VERSION,
    }
}
fn at_next(rules: Option<i64>) -> bool {
    rules.is_some_and(|r| r >= RULES_NEXT)
}
/// Whether a room of these rules has text-only channels and checks what a message holds.
pub fn text_only_rules(rules: Option<i64>) -> bool {
    rules.is_some_and(|r| r >= RULES_TEXT_ONLY)
}
/// The bit a moderator needs to reset another member's room profile under `rules`.
pub fn reset_bit(rules: Option<i64>) -> u32 {
    match at_next(rules) {
        true => PROFILES,
        false => KICK,
    }
}
/// Whether `a` may set a room profile of their own under `rules`, holding what `f` says.
pub fn changes_profile(rules: Option<i64>, f: &dyn FactsQ, a: &str) -> bool {
    !at_next(rules) || perms_q(f, a) & CHANGE_PROFILE != 0
}
/// Whether a room of these rules has admins, closed rooms and managers of their own.
pub fn admin_rules(rules: Option<i64>) -> bool {
    rules.is_some_and(|r| r >= RULES_ADMINS)
}
/// The bit giving and taking roles needs under `rules`: Assign roles from [`RULES_NEXT`] on,
/// Manage roles before.
pub fn assign_bit(rules: Option<i64>) -> u32 {
    match at_next(rules) {
        true => wire_of(bit("AssignRoles")),
        false => ROLES,
    }
}
pub fn follow_manager_bits() -> u32 {
    SERVER | WEBHOOKS
}
pub fn manages_follows(f: &dyn FactsQ, who: &str) -> bool {
    f.owner(who) || perms_q(f, who) & follow_manager_bits() != 0
}
/// The bits that make a manager of a room's reports besides owners: their own permission, and in
/// rooms on rules before [`RULES_ADMINS`] also Kick, Ban or Manage messages.
pub fn report_manager_bits(rules: Option<i64>) -> u32 {
    match admin_rules(rules) {
        true => REPORTS,
        false => KICK | BAN | MESSAGES | REPORTS,
    }
}
pub fn hook_manager_bits(rules: Option<i64>) -> u32 {
    match admin_rules(rules) {
        true => WEBHOOKS,
        false => SERVER | WEBHOOKS,
    }
}
pub fn automation_manager_bits(rules: Option<i64>) -> u32 {
    match admin_rules(rules) {
        true => AUTOMATIONS,
        false => SERVER | AUTOMATIONS,
    }
}
pub fn manages_reports(f: &dyn FactsQ, who: &str) -> bool {
    f.owner(who) || perms_q(f, who) & report_manager_bits(f.rules()) != 0
}
pub fn manages_hooks(f: &dyn FactsQ, who: &str) -> bool {
    f.owner(who) || perms_q(f, who) & hook_manager_bits(f.rules()) != 0
}
pub fn manages_automations(f: &dyn FactsQ, who: &str) -> bool {
    f.owner(who) || perms_q(f, who) & automation_manager_bits(f.rules()) != 0
}

/// The bits a role or @everyone holds in a copy of the current rules made from a room of the
/// rules `from`, so that everyone can do there what they could before.
pub fn carried_bits(bits: u32, everyone: bool, from: Option<i64>) -> u32 {
    let mut out = bits;
    if !at_next(from) {
        if everyone {
            out |= CHANGE_PROFILE;
        }
        if bits & SEND != 0 {
            out |= SEND_GROUP;
        }
        if bits & VIEW != 0 {
            out |= VIEW_GROUP;
        }
        if bits & MESSAGES != 0 {
            out |= wire_of(bit("PinMessages"));
        }
        if bits & (MESSAGES | CHANNELS) != 0 {
            out |= wire_of(bit("BypassSlowmode"));
        }
        if bits & ROLES != 0 {
            out |= wire_of(bit("AssignRoles"));
        }
        if bits & KICK != 0 {
            out |= TIMEOUT | PROFILES;
        }
    }
    if !admin_rules(from) {
        if everyone {
            out |= wire_at(RULES_ADMINS, bit("CreatePolls") | bit("ReadHistory"));
        }
        if bits & (KICK | BAN | MESSAGES) != 0 {
            out |= REPORTS;
        }
        if bits & SERVER != 0 {
            out |= WEBHOOKS | AUTOMATIONS;
        }
    }
    out
}

/// A channel rule carried the same way: what it allowed or denied of sending and viewing, it
/// allows or denies of what they covered; coming from rules before [`RULES_POLLS`], sending covers
/// polls.
pub fn carried_rule(allow: u32, deny: u32, from: Option<i64>) -> (u32, u32) {
    if admin_rules(from) {
        return (allow, deny);
    }
    let next = at_next(from);
    let wider = |m: u32| {
        m | match m & SEND != 0 {
            true => POLLS | if next { 0 } else { SEND_GROUP },
            false => 0,
        } | match !next && m & VIEW != 0 {
            true => VIEW_GROUP,
            false => 0,
        }
    };
    (wider(allow), wider(deny))
}

/// What @everyone may do in a new server: inviting, and viewing and sending with all they cover.
pub fn everyone_bits() -> u32 {
    carried_bits(INVITE | VIEW | SEND, true, Some(RULES_TEXT_ONLY))
}

/// The rules version a stored content event keeps of the check it passed when it was admitted
/// (`status` C), in rooms that check what a message holds.
pub fn checked_under(status: &str, rules: Option<i64>) -> Option<i64> {
    rules.filter(|r| status == "C" && text_only_rules(Some(*r)))
}
pub fn text_only_channel(rules: Option<i64>, channel: Option<&Content>) -> bool {
    let text = match channel.and_then(|c| c.get("kind")) {
        None | Some(Value::Null) => true,
        Some(k) => k.as_str() == Some("text"),
    };
    text_only_rules(rules) && text && channel.is_some_and(|c| c.yes("text_only"))
}

/// Whether the rich embeds (`emb`) of `p`'s messages in channel `ch` show: never in a text-only
/// channel, and from rules 5 only while `p` holds Embed links there.
pub fn embeds_show(f: &dyn ChanFacts, p: &str, ch: &str) -> bool {
    !text_only_channel(f.rules(), f.channel(ch).as_deref())
        && (rules_of(f.rules()) < RULES_NEXT || holds_in(f, p, ch, "EmbedLinks", None, false))
}

pub fn rich_message(c: &Content) -> bool {
    c.has("att")
        || c.has("poll")
        || c.get("fwd")
            .and_then(Value::as_object)
            .is_some_and(|f| f.has("att") || f.has("poll"))
}

/// The class of an event: a grant, a deny, a register or anything else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cls {
    G,
    D,
    R,
    A,
}

impl Cls {
    pub fn name(self) -> &'static str {
        match self {
            Cls::G => "G",
            Cls::D => "D",
            Cls::R => "R",
            Cls::A => "A",
        }
    }
}

/// An ACL event. `a` is the acting identity. A `device_revoke` that another member relays acts
/// for the record's `ik` in facts, k, self-deny and protection: then `a` is that identity and
/// `relay` the member whose device `dev` signed it; everything else counts it as the relayer's.
#[derive(Clone, Debug)]
pub struct AclEv {
    pub id: Id,
    pub t: Id,
    pub a: Id,
    pub relay: Option<Id>,
    pub dev: Id,
    pub seq: i64,
    pub ap: Vec<Id>,
    pub aprev: Option<Id>,
    pub iprev: Option<Id>,
    pub ts: i64,
    pub c: C,
    /// Rules 6: the hybrid key of the poster's identity, which signed the event beside its
    /// device.
    pub ikh: Option<Id>,
}

/// What admission records for an admitted event.
#[derive(Clone)]
pub struct Rec {
    pub k: Rank,
    pub cls: Cls,
    pub self_d: bool,
    pub exempt: bool,
    pub depth: i64,
    pub epoch: Id,
    pub local: Local,
    /// U(e), by poster: a relayed revocation is in its relayer's.
    pub pool: Option<Vec<Id>>,
}

/// An admission state St(e): worked out at admission, or adopted from a checkpoint and restored
/// over the index that holds it when first read.
#[derive(Clone)]
pub enum Local {
    Ready(EvalResult),
    Adopted(Rc<crate::checkpoint::Adopted>),
    /// Worked out over the index when first read (a stored header's).
    Later(Rc<Later>),
}

/// An admission state worked out over the index when first read.
pub struct Later {
    st: std::cell::OnceCell<EvalResult>,
    make: std::cell::RefCell<Option<LaterFn>>,
}

type LaterFn = Box<dyn FnOnce(&crate::reach::Ix) -> EvalResult>;

impl Local {
    /// A state worked out over the index by `make` when first read.
    pub fn later(make: impl FnOnce(&crate::reach::Ix) -> EvalResult + 'static) -> Local {
        Local::Later(Rc::new(Later {
            st: std::cell::OnceCell::new(),
            make: std::cell::RefCell::new(Some(Box::new(make))),
        }))
    }
}

impl Local {
    pub fn get(&self, ix: &crate::reach::Ix) -> &EvalResult {
        match self {
            Local::Ready(st) => st,
            Local::Adopted(a) => a.state(ix),
            Local::Later(l) => l.st.get_or_init(|| {
                let make = l.make.borrow_mut().take().expect("made once");
                make(ix)
            }),
        }
    }
}

impl From<EvalResult> for Local {
    fn from(st: EvalResult) -> Local {
        Local::Ready(st)
    }
}

/// What admission and evaluation read of a replica: its events, their admission records, and
/// the limits its server agreed on.
pub trait Ctx {
    fn ev(&self, id: &str) -> Rc<AclEv>;
    fn rec(&self, id: &str) -> Rc<Rec>;
    fn lim(&self) -> &Agreed;
    /// The evaluator's device-local limits (the account's); absent, the registry's.
    fn local(&self) -> Option<&EvalLimits> {
        None
    }
}

pub fn owners_of(c: &Content) -> Vec<Id> {
    c.get("owners")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(|o| o.get("ik").and_then(Value::as_str))
                .map(js::id)
                .collect()
        })
        .unwrap_or_default()
}

pub fn is_fixed_t(t: &str) -> bool {
    matches!(t, "genesis" | "device_revoke" | "primary_rotate")
}
pub fn is_revocation_t(t: &str) -> bool {
    matches!(t, "device_revoke" | "primary_rotate")
}
pub fn is_withdrawal_t(t: &str) -> bool {
    matches!(t, "uninvite" | "code_revoke")
}

/// Identity ops sit on the identity chain (`iprev`): genesis, device_add, primary_rotate, and a
/// join that introduces its device.
pub fn id_op(e: &AclEv, f: Option<&dyn FactsQ>) -> bool {
    match &*e.t {
        "genesis" | "device_add" | "primary_rotate" => true,
        "join" => !f.is_some_and(|f| f.dev_has(&e.a, &e.dev)),
        _ => false,
    }
}

pub fn relayed(e: &AclEv) -> bool {
    e.relay.as_ref().is_some_and(|r| *r != e.a)
}
/// The identity whose device signed `e`: its relayer, or its author.
pub fn poster(e: &AclEv) -> &Id {
    match (&e.relay, relayed(e)) {
        (Some(r), true) => r,
        _ => &e.a,
    }
}

/// Devices an event introduces: its own device, and a rotation's keep list.
pub fn introduces(e: &AclEv) -> Vec<Id> {
    match &*e.t {
        "genesis" | "join" | "device_add" => vec![e.dev.clone()],
        "primary_rotate" => {
            let mut out = vec![e.dev.clone()];
            if let Some(keep) = e.c.get("keep").and_then(Value::as_array) {
                out.extend(keep.iter().filter_map(Value::as_str).map(js::id));
            }
            out
        }
        _ => Vec::new(),
    }
}

pub fn rank_of(f: &dyn FactsQ, r: &str) -> Rank {
    if r == EVERYONE {
        return bot();
    }
    Rank(f.pos(r).unwrap_or(-1.0), js::id(r))
}
pub fn rank(f: &dyn FactsQ, p: &str) -> Rank {
    if f.owner(p) {
        return top();
    }
    if !f.mem(p) {
        return neg();
    }
    if f.admin(p).is_some() {
        return admin_rank();
    }
    let mut r = bot();
    for role in f.holds(p).iter() {
        let q = rank_of(f, role);
        if gt(&q, &r) {
            r = q;
        }
    }
    r
}

/// An admin of a room (`admin`): the management bits it was given (wire) and whether it may
/// manage admins. Admins rank above every role and never above each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdminFact {
    pub bits: u32,
    pub adm: bool,
}

/// An admin's mask as the shared rules read it; 0 when it carries nothing.
pub fn admin_mask_of(a: AdminFact, rules: i64) -> Mask {
    (from_wire(a.bits, rules) & MGMT)
        | match a.adm {
            true => bit("ManageAdmins"),
            false => 0,
        }
}

fn is_mask(v: Option<&Value>) -> Option<u32> {
    v.and_then(rchat_p2p_proto::canonical::int_of)
        .filter(|n| (0..=i64::from(ALL)).contains(n))
        .map(|n| n as u32)
}

/// The admin fact an `admin` event gives, or nothing when it gives nothing.
pub fn admin_of_content(c: &Content, rules: i64) -> Option<AdminFact> {
    if !c.yes("on") {
        return None;
    }
    let a = AdminFact {
        bits: is_mask(c.get("bits")).unwrap_or(0),
        adm: c.yes("adm"),
    };
    (admin_mask_of(a, rules) != 0).then_some(a)
}

fn roles_of(f: &dyn FactsQ, p: &str) -> u32 {
    let mut m = 0;
    for r in f.holds(p).iter() {
        m |= f.bits(r).unwrap_or(0);
    }
    m
}

/// Who `p` is as the shared rules read it, with what @everyone holds for them (canonical).
fn who_of(f: &dyn FactsQ, p: &str, rules: i64, everyone: u32) -> (Who, Mask) {
    if f.owner(p) {
        return (Who::Owner, 0);
    }
    let roles = roles_of(f, p);
    match f.admin(p) {
        None => (
            Who::Member {
                roles: from_wire(everyone | roles, rules),
            },
            0,
        ),
        Some(admin) => (
            Who::Admin {
                mask: admin_mask_of(admin, rules),
                roles: from_wire(roles, rules),
            },
            from_wire(everyone, rules),
        ),
    }
}

fn ruleset(rules: i64) -> Option<&'static Ruleset> {
    prules::p2p(rules)
}

pub fn perms_q(f: &dyn FactsQ, p: &str) -> u32 {
    if f.owner(p) {
        return ALL;
    }
    let everyone = f.bits(EVERYONE).unwrap_or(0);
    if f.admin(p).is_none() {
        return everyone | roles_of(f, p);
    }
    let rules = rules_of(f.rules());
    let (who, ev) = who_of(f, p, rules, everyone);
    let bits = ruleset(rules).map_or(0, |r| peval::server_bits(&who, ev, r));
    to_wire(bits, rules, everyone | roles_of(f, p))
}

/// Monotone authority: resources (what the author holds) are read in `fr`, obstacles (what it
/// acts against) in `fo`. In the admission state both are St(e).
pub struct AuthCtx<'a> {
    pub fr: &'a dyn FactsQ,
    pub fo: &'a dyn FactsQ,
    /// The author's rank, read only when a rule asks for it.
    pub me: &'a dyn Fn() -> Rank,
    pub rank_of: &'a dyn Fn(&str) -> Rank,
    pub rank_t: &'a dyn Fn(&str) -> Rank,
    /// The room's rules version, and the channels and overwrites of the state the author's
    /// resources are read in.
    pub rules: Option<i64>,
    pub chan: Option<&'a dyn ChanReader>,
}

/// The authority of content events through [`auth_core`]: a redaction of another member's
/// message needs Manage messages and a rank above its author, a pin needs Manage messages; any
/// other content needs Mem (and Dev). These type names can't be ACL types.
pub const CONTENT_REDACT: &str = "c:redact";
pub const CONTENT_PIN: &str = "c:pin";
pub const CONTENT_POLL_STATE: &str = "c:poll_state";

/// A rank as the shared permission rules read it.
pub fn tiered(r: &Rank) -> hier::Rank<'_> {
    let of = |tier| hier::Rank {
        tier,
        pos: -1,
        tie: Tie::Str(""),
        admin_mask: 0,
    };
    if r.0 == f64::INFINITY {
        of(Tier::Owner)
    } else if r.0 == ADMIN_POS {
        of(Tier::Admin)
    } else if r.0 == f64::NEG_INFINITY {
        of(Tier::Outside)
    } else if r.0 == -1.0 && r.1.is_empty() {
        of(Tier::Plain)
    } else {
        hier::Rank {
            tier: Tier::Role,
            pos: r.0 as i64,
            tie: Tie::Str(&r.1),
            admin_mask: 0,
        }
    }
}

/// Wire bits as the shared rules read them: the mask of the bits these rules know, and the rest.
fn split(wire: u32, rules: i64) -> (Mask, u32) {
    let mask = from_wire(wire, rules);
    (mask, wire & !to_wire(mask, rules, 0))
}

fn some_str<'a>(c: &'a Content, k: &str) -> &'a str {
    c.s(k).unwrap_or("")
}

/// The shared permission rules decide whether a mask holds a bit, whether a rank is above
/// another, who moderates whom, who manages a role and who may give or take one.
pub fn auth_core(e: &AclEv, x: &AuthCtx, rules: Option<i64>) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(x.rules));
    let a: &str = &e.a;
    let c = &*e.c;
    let fr = x.fr;
    let fo = x.fo;
    let is_mem = fr.mem(a);
    let held = || split(perms_q(fr, a), rules);
    let has = |b: u32| {
        let (mine, mine_rest) = held();
        let (asked, asked_rest) = split(b, rules);
        mine & asked != 0 || mine_rest & asked_rest != 0
    };
    let within = |bits: u32| {
        let (mine, mine_rest) = held();
        let (asked, asked_rest) = split(bits, rules);
        delta::check_bits_edit(mine, false, 0, asked).is_ok() && asked_rest & !mine_rest == 0
    };
    let me_rank: std::cell::OnceCell<Rank> = std::cell::OnceCell::new();
    let me = || tiered(me_rank.get_or_init(|| (x.me)()));
    let outranks = |r: &Rank| hier::outranks(&me(), &tiered(r));
    let actor = || Actor {
        rank: me(),
        bits: held().0,
    };
    let rank_t = |t: &str| (x.rank_t)(t);
    let rank_role = |r: &str| (x.rank_of)(r);
    let admin_actor = || Actor {
        rank: me(),
        bits: held().0
            | match fr.admin(a).is_some_and(|f| f.adm) {
                true => bit("ManageAdmins"),
                false => 0,
            },
    };
    let moderates = |need: u32, to: &str| {
        let t = rank_t(to);
        hier::may_moderate(
            &actor(),
            &Actor {
                rank: tiered(&t),
                bits: 0,
            },
            from_wire(need, rules),
            false,
        )
    };
    let manages = |r: &Rank| hier::manages_role(&actor(), &tiered(r), None);
    let chan: &dyn ChanReader = x.chan.unwrap_or(&NO_CHANNELS);
    // Whether every overwrite of a live channel that allows something to `role` allows only what
    // the author holds in that channel.
    let allows_within = |role: &str| {
        let live = |ch: &str| chan.channel(ch).is_some_and(|c| !c.yes("gone"));
        chan.rows(&format!("r:{role}")).iter().all(|(ch, o)| {
            !live(ch)
                || from_wire(wire(o.get("allow")), rules)
                    & !mask_in(fr, chan, a, ch, rules, false, None)
                    == 0
        })
    };
    let code_live = |cid: &str| fr.code_ok(cid) && !fo.code_dead(cid);
    match &*e.t {
        "genesis" => false,
        "add" => {
            let to = some_str(c, "to");
            is_mem && has(INVITE) && !fr.ban(to) && c.s("code").is_none_or(code_live)
        }
        "uninvite" => {
            let ps = fo.invited(some_str(c, "to"));
            is_mem
                && ps
                    .iter()
                    .flat_map(|l| l.iter())
                    .all(|p| *p.a == *a || (has(KICK) && outranks(&p.k)))
        }
        "join" => {
            !fr.ban(a)
                && (fr.owner(a)
                    || fr
                        .adds_to(a)
                        .iter()
                        .flat_map(|l| l.iter())
                        .any(|g| !fo.consumed(&g.id) && g.code.as_deref().is_none_or(code_live)))
        }
        "kick" => {
            let to = some_str(c, "to");
            is_mem && !fr.owner(to) && moderates(KICK, to)
        }
        "ban" => {
            let to = some_str(c, "to");
            is_mem && !fr.owner(to) && moderates(BAN, to) && (!c.yes("wipe") || has(MESSAGES))
        }
        "unban" => {
            is_mem
                && has(BAN)
                && fr
                    .eff_ban_k(some_str(c, "to"))
                    .iter()
                    .flat_map(|l| l.iter())
                    .all(|kb| hier::may_unban(&me(), &tiered(kb)))
        }
        "timeout" => {
            if !at_next(fr.rules()) {
                return is_mem;
            }
            let to = some_str(c, "to");
            is_mem && !fr.owner(to) && moderates(TIMEOUT, to)
        }
        "role_create" => {
            is_mem
                && manages(&Rank(c.n("pos").unwrap_or(f64::NAN), e.id.clone()))
                && within(wire(c.get("bits")))
        }
        "role_move" => {
            let role = some_str(c, "role");
            is_mem
                && fr.role(role)
                && manages(&rank_role(role))
                && manages(&Rank(c.n("pos").unwrap_or(f64::NAN), js::id(role)))
        }
        "role_bits" => {
            let role = some_str(c, "role");
            is_mem
                && (role == EVERYONE || fr.role(role))
                && manages(&rank_role(role))
                && (!c.yes("on") || has(wire(c.get("bit"))))
        }
        "role_del" => {
            let role = some_str(c, "role");
            is_mem && fr.role(role) && manages(&rank_role(role))
        }
        "assign" => {
            let (role, to) = (some_str(c, "role"), some_str(c, "to"));
            if !is_mem || !fr.role(role) || fr.owner(to) {
                return false;
            }
            let role_rank = rank_role(role);
            let role_t = tiered(&role_rank);
            let to_rank = rank_t(to);
            let target = Actor {
                rank: tiered(&to_rank),
                bits: 0,
            };
            let Some(r) = ruleset(rules) else {
                return false;
            };
            if rules < RULES_NEXT {
                return hier::may_assign(&actor(), &role_t, false, 0, true, Some(&target), r);
            }
            // The role's permissions and what its overwrites allow must be within the author's.
            hier::may_assign(
                &actor(),
                &role_t,
                false,
                from_wire(fr.bits(role).unwrap_or(0), rules),
                allows_within(role),
                (to != a).then_some(&target),
                r,
            )
        }
        "revoke" => {
            let (role, to) = (some_str(c, "role"), some_str(c, "to"));
            let role_rank = rank_role(role);
            let to_rank = rank_t(to);
            let target = Actor {
                rank: tiered(&to_rank),
                bits: 0,
            };
            is_mem
                && hier::may_unassign(
                    &actor(),
                    &tiered(&role_rank),
                    false,
                    (to != a).then_some(&target),
                )
        }
        "code" => {
            is_mem
                && ruleset(rules)
                    .is_some_and(|r| invites::may_create(held().0, invites::Kind::Link, r))
        }
        "code_revoke" => {
            let iss = c.s("code").and_then(|code| fr.code_issuer(code));
            let Some(iss) = iss else {
                return false;
            };
            let iss_rank = rank_t(&iss);
            is_mem
                && ruleset(rules).is_some_and(|r| {
                    invites::may_revoke(
                        &actor(),
                        &Actor {
                            rank: tiered(&iss_rank),
                            bits: 0,
                        },
                        *iss == *a,
                        false,
                        r,
                    )
                })
        }
        "settings" => is_mem && has(SERVER),
        "channel" => is_mem && has(CHANNELS),
        "chperm" => {
            if !is_mem || !has(CHANNELS) {
                return false;
            }
            let subj = some_str(c, "subj");
            let ranked = if let Some(r) = subj.strip_prefix("r:") {
                outranks(&rank_role(r))
            } else if let Some(t) = subj.strip_prefix("u:") {
                outranks(&rank_t(t))
            } else {
                false
            };
            if !ranked || rules < RULES_NEXT || fr.owner(a) {
                return ranked;
            }
            // The edit may allow, or stop denying, only what its author holds in the channel, and
            // deny a moderation bit only when the author holds it.
            let ch = some_str(c, "ch");
            let row = |o: Option<&Content>| {
                let allow = from_wire(wire(o.and_then(|o| o.get("allow"))), rules);
                let deny = from_wire(wire(o.and_then(|o| o.get("deny"))), rules);
                (allow != 0 || deny != 0).then_some(Ow { allow, deny })
            };
            let mine = mask_in(fr, chan, a, ch, rules, false, None);
            delta::check_overwrite_edit(
                mine,
                false,
                row(chan.overwrite(ch, subj).as_deref()),
                row(Some(c)),
                true,
            )
            .is_ok()
        }
        "device_add" => is_mem && !fr.revoked(&e.dev),
        "upgrade" | "migrate" => is_mem && fr.owner(a),
        "admin" => {
            if !admin_rules(fr.rules()) {
                return is_mem;
            }
            let Some(to) = c.s("to") else {
                return false;
            };
            if !is_mem || fr.owner(to) {
                return false;
            }
            let old = fo.admin(to);
            let was = old.map_or(0, |o| admin_mask_of(o, rules));
            let to_rank = rank_t(to);
            let target = tiered(&to_rank);
            match admin_of_content(c, rules) {
                None => to == a || admins::may_revoke(&admin_actor(), &target, was),
                Some(next) => {
                    let mask = admin_mask_of(next, rules);
                    match old {
                        Some(_) => admins::may_set(&admin_actor(), &target, was, mask),
                        None => admins::may_appoint(&admin_actor(), &target, mask),
                    }
                }
            }
        }
        "join_mode" => is_mem && (!admin_rules(fr.rules()) || fr.owner(a) || has(SERVER)),
        CONTENT_REDACT => {
            if !is_mem {
                return false;
            }
            let to = some_str(c, "to");
            if to == a || fr.owner(a) {
                return true;
            }
            let holds = match rules < RULES_NEXT {
                true => has(MESSAGES),
                false => held_by(fr, chan, a, c.get("ch"), "DeleteMessages", rules, false),
            };
            holds && outranks(&rank_t(to))
        }
        CONTENT_POLL_STATE => {
            if !is_mem {
                return false;
            }
            if c.s("to") == Some(a)
                && held_by(fr, chan, a, c.get("ch"), "SendMessages", rules, false)
            {
                return true;
            }
            match rules < RULES_NEXT {
                true => has(MESSAGES),
                false => held_by(fr, chan, a, c.get("ch"), "DeleteMessages", rules, false),
            }
        }
        CONTENT_PIN => {
            is_mem
                && match rules < RULES_NEXT {
                    true => has(MESSAGES),
                    false => held_by(fr, chan, a, c.get("ch"), "PinMessages", rules, false),
                }
        }
        _ => is_mem,
    }
}

/// An authority context read in one state `f` for the author `a`.
pub fn simple_auth<R>(f: &dyn FactsQ, a: &str, then: impl FnOnce(&AuthCtx) -> R) -> R {
    let rank_of_r = |r: &str| rank_of(f, r);
    let rank_t = |t: &str| rank(f, t);
    let me = || rank(f, a);
    let x = AuthCtx {
        fr: f,
        fo: f,
        me: &me,
        rank_of: &rank_of_r,
        rank_t: &rank_t,
        rules: f.rules(),
        chan: f.reader(),
    };
    then(&x)
}

/// The authority column in one state (admission: St(e)).
pub fn authority(e: &AclEv, f: &dyn FactsQ) -> bool {
    simple_auth(f, &e.a, |x| auth_core(e, x, None))
}

fn same_value(x: Option<&Content>, y: Option<&Content>) -> bool {
    match (x, y) {
        (None, None) => true,
        (Some(x), Some(y)) => {
            let (x, y) = (
                canonical(&Value::Object(x.clone())),
                canonical(&Value::Object(y.clone())),
            );
            x.is_some() && x == y
        }
        _ => false,
    }
}

/// Guards: target-state, cap and no-op checks, enforced at admission only, never a reason to cut.
pub fn guards(e: &AclEv, f: &dyn Facts, l: &Agreed) -> bool {
    if !f.upgraded().is_empty() && &*e.t != "leave" {
        return false;
    }
    let a: &str = &e.a;
    let c = &*e.c;
    let holds = |t: &str, r: &str| f.holds(t).contains(r);
    let to = some_str(c, "to");
    match &*e.t {
        "add" => to != a && !f.mem(to) && f.pending(to).is_none() && !closed_room(f),
        "uninvite" => f.pending(to).is_some(),
        "join" => !f.mem(a),
        "kick" => to != a && f.mem(to),
        "ban" => to != a && !f.ban(to),
        "unban" => f.ban(to),
        "timeout" => !at_next(f.rules()) || (to != a && f.mem(to)),
        "role_create" => c.n("pos").is_some_and(|p| p >= 0.0),
        "role_move" => {
            let role = some_str(c, "role");
            c.n("pos")
                .is_some_and(|p| p >= 0.0 && Some(p) != f.pos(role))
        }
        "role_bits" => {
            let role = some_str(c, "role");
            let cur = f.bits(role).unwrap_or(0) & wire(c.get("bit")) != 0;
            match c.yes("on") {
                true => !cur,
                false => cur,
            }
        }
        "role_del" => {
            let role = some_str(c, "role");
            role != EVERYONE && may_lift(f, a, role)
        }
        "assign" => {
            let role = some_str(c, "role");
            to != a && f.mem(to) && !holds(to, role)
        }
        // Taking away a role that a live channel's overwrites restrict widens access there:
        // owners and Manage channels only, oneself included. Deleting it takes it from
        // everyone, so the same holds there.
        "revoke" => {
            let role = some_str(c, "role");
            holds(to, role) && may_lift(f, a, role)
        }
        "code" => c.s("h").is_some() && !closed_room(f),
        "admin" => {
            if !admin_rules(f.rules()) {
                return true;
            }
            match admin_of_content(c, rules_of(f.rules())) {
                None => f.admin(to).is_some(),
                Some(next) => {
                    let old = f.admin(to);
                    to != a
                        && f.mem(to)
                        && !f.owner(to)
                        && old.is_none_or(|old| old.bits != next.bits || old.adm != next.adm)
                }
            }
        }
        "code_revoke" => c.s("code").is_some_and(|code| f.code(code).is_some()),
        "profile" => !same_value(f.profile(a).as_deref(), Some(c)),
        "settings" => !same_value(f.setting().as_deref(), Some(c)),
        "channel" => {
            let Some(id) = c.s("id") else {
                return false;
            };
            let cur = f.channel(id);
            if c.yes("gone") || cur.is_some_and(|cur| !cur.yes("gone")) {
                return true;
            }
            let live = f
                .full()
                .channels
                .values()
                .filter(|x| !x.yes("gone"))
                .count();
            (live as i64) < l.channels
        }
        "chperm" => {
            let (Some(ch), Some(subj)) = (c.s("ch"), c.s("subj")) else {
                return false;
            };
            match f.overwrites_in(ch) {
                None => true,
                Some(ov) => {
                    ov.iter().any(|(s, _)| **s == *subj) || (ov.len() as i64) < l.overwrites
                }
            }
        }
        "device_add" => {
            let d = f.devs(a);
            !d.as_ref().is_some_and(|d| d.contains(&*e.dev))
                && (d.map_or(0, |d| d.len()) as i64) < l.dev_cap
        }
        "device_revoke" => {
            let dk = some_str(c, "dk");
            c.s("ik") == Some(a)
                && (!relayed(e) || e.relay.as_deref().is_some_and(|r| f.mem(r)))
                && f.dev_has(a, dk)
                && c.s("dk") != Some(&*e.dev)
        }
        "primary_rotate" => {
            let d = f.devs(a);
            let keep: Vec<&Value> = match c.get("keep") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(l)) => l.iter().collect(),
                Some(_) => return false,
            };
            let mut all: Vec<&str> = Vec::new();
            for v in &keep {
                let Some(v) = v.as_str() else {
                    return false;
                };
                if !d.as_ref().is_some_and(|d| d.contains(v)) || v == &*e.dev {
                    return false;
                }
                all.push(v);
            }
            all.push(&e.dev);
            all.sort_unstable();
            all.dedup();
            c.s("ik") == Some(a) && !relayed(e) && (all.len() as i64) <= l.dev_cap
        }
        "upgrade" => {
            // A countersignature of each other owner, in the form of the room's rules.
            let sigs = c.get("sigs").and_then(Value::as_object);
            f.owners().iter().filter(|o| ***o != *a).all(|o| {
                let sig = sigs.and_then(|s| s.get(&**o));
                match quantum_rules(f.rules()) {
                    true => sig.is_some_and(Value::is_object),
                    false => sig.is_some_and(Value::is_string),
                }
            })
        }
        "migrate" => f.from().is_some(),
        _ => true,
    }
}

/// Whether a room of rules that read it is closed: its join mode takes in nobody new.
fn closed_room(f: &dyn Facts) -> bool {
    admin_rules(f.rules()) && f.join_mode().is_some_and(|j| j.s("mode") == Some("closed"))
}

/// Whether an `admin` event of a room of rules that read it takes something from its target: it
/// ends their admin, or its mask leaves out part of the one they hold.
fn lowers_admin(e: &AclEv, f: &dyn FactsQ) -> bool {
    let rules = rules_of(f.rules());
    let old = f.admin(some_str(&e.c, "to"));
    match admin_of_content(&e.c, rules) {
        None => true,
        Some(next) => {
            old.is_some_and(|old| admin_mask_of(old, rules) & !admin_mask_of(next, rules) != 0)
        }
    }
}

/// Whether role `r` has an overwrite in a live channel with a deny, or an allow short of
/// ViewChannel and SendMessages: the rows that hold its holders back there.
pub fn restricts(f: &dyn ChanFacts, r: &str) -> bool {
    for (ch, o) in f.rows(&format!("r:{r}")) {
        if !f.channel(&ch).is_some_and(|c| !c.yes("gone")) {
            continue;
        }
        let allow = wire(o.get("allow"));
        if wire(o.get("deny")) != 0 || (allow != 0 && allow & (VIEW | SEND) != VIEW | SEND) {
            return true;
        }
    }
    false
}

fn may_lift(f: &dyn Facts, a: &str, r: &str) -> bool {
    !restricts(f, r) || f.owner(a) || perms_q(f, a) & CHANNELS != 0
}

/// `p`'s canonical mask in channel `ch` under `rules`.
fn mask_in(
    f: &dyn FactsQ,
    chan: &dyn ChanReader,
    p: &str,
    ch: &str,
    rules: i64,
    timed_out: bool,
    everyone: Option<u32>,
) -> Mask {
    let everyone = everyone.unwrap_or_else(|| f.bits(EVERYONE).unwrap_or(0));
    let c = chan.channel(ch);
    let (who, ev) = who_of(f, p, rules, everyone);
    let roles: Vec<C> = f
        .holds(p)
        .iter()
        .filter_map(|r| chan.overwrite(ch, &format!("r:{r}")))
        .collect();
    channel_mask_of(
        who,
        ev,
        &Rows {
            everyone: chan.overwrite(ch, &format!("r:{EVERYONE}")).as_deref(),
            roles: roles.iter().map(|r| &**r).collect(),
            member: chan.overwrite(ch, &format!("u:{p}")).as_deref(),
        },
        Place {
            restrict_view: c.as_ref().is_some_and(|c| c.yes("restrict_view")),
            restrict_send: c.as_ref().is_some_and(|c| c.yes("restrict_send")),
        },
        rules,
        timed_out,
    )
}

/// The wire rows a channel holds for a member: @everyone's, its roles' and its own.
pub struct Rows<'a> {
    pub everyone: Option<&'a Content>,
    pub roles: Vec<&'a Content>,
    pub member: Option<&'a Content>,
}

#[derive(Clone, Copy)]
pub struct Place {
    pub restrict_view: bool,
    pub restrict_send: bool,
}

fn channel_mask_of(
    who: Who,
    everyone: Mask,
    rows: &Rows,
    place: Place,
    rules: i64,
    timed_out: bool,
) -> Mask {
    let row = |o: &Content| Ow {
        allow: from_wire(wire(o.get("allow")), rules),
        deny: from_wire(wire(o.get("deny")), rules),
    };
    let roles: Vec<Ow> = rows.roles.iter().map(|o| row(o)).collect();
    let Some(r) = ruleset(rules) else {
        return 0;
    };
    peval::channel_mask(
        &who,
        everyone,
        &peval::Channel {
            everyone: rows.everyone.map(row),
            restrict_view: place.restrict_view,
            restrict_send: place.restrict_send,
            voice: false,
            roles: &roles,
            member: rows.member.map(|o| (row(o), Mode::Override)),
        },
        timed_out,
        true,
        r,
    )
}

/// What a member holding `bits` (wire; an owner holds every bit) has in a channel or category
/// under its rules for @everyone, the member's roles and the member (wire rows). `timed_out`:
/// the member is timed out, which rules that read timeouts leave with what a timeout keeps.
pub fn mask_under(
    bits: u32,
    owner: bool,
    rows: &Rows,
    place: Place,
    rules: i64,
    timed_out: bool,
) -> Mask {
    let who = match owner {
        true => Who::Owner,
        false => Who::Member {
            roles: from_wire(bits, rules),
        },
    };
    channel_mask_of(who, 0, rows, place, rules, timed_out)
}

/// Whether `p` holds the permission `name` of the shared rules in channel `ch`.
#[allow(clippy::too_many_arguments)]
fn held_by(
    f: &dyn FactsQ,
    chan: &dyn ChanReader,
    p: &str,
    ch: Option<&Value>,
    name: &str,
    rules: i64,
    timed_out: bool,
) -> bool {
    let ch = ch.and_then(Value::as_str).unwrap_or("");
    mask_in(f, chan, p, ch, rules, timed_out, None) & bit(name) != 0
}

pub fn holds_in(
    f: &dyn ChanFacts,
    p: &str,
    ch: &str,
    name: &str,
    rules: Option<i64>,
    timed_out: bool,
) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    mask_in(f, f, p, ch, rules, timed_out, None) & bit(name) != 0
}

/// What content of `p` in channel `ch` relies on besides sending. Up to rules 4, Manage messages
/// pins and deletes, and with Manage channels it leaves slow mode out; from rules 5 each has its
/// own permission in the channel.
pub fn may_pin(f: &dyn ChanFacts, p: &str, ch: &str, rules: Option<i64>) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    match rules < RULES_NEXT {
        true => perms_q(f, p) & MESSAGES != 0,
        false => holds_in(f, p, ch, "PinMessages", Some(rules), false),
    }
}
/// Deleting someone else's message is acting: `timed_out` says whether `p` is timed out then,
/// which leaves `p` what a timeout keeps, as on a hosted server.
pub fn may_delete(
    f: &dyn ChanFacts,
    p: &str,
    ch: &str,
    timed_out: bool,
    rules: Option<i64>,
) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    match rules < RULES_NEXT {
        true => perms_q(f, p) & MESSAGES != 0,
        false => holds_in(f, p, ch, "DeleteMessages", Some(rules), timed_out),
    }
}
pub fn may_mention_everyone(f: &dyn ChanFacts, p: &str, ch: &str, rules: Option<i64>) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    match rules < RULES_NEXT {
        true => perms_q(f, p) & MENTION != 0,
        false => holds_in(f, p, ch, "MentionEveryone", Some(rules), false),
    }
}
pub fn skips_slow_mode(f: &dyn ChanFacts, p: &str, ch: &str, rules: Option<i64>) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    match rules < RULES_NEXT {
        true => channel_perms(f, p, ch, Some(rules), false) & (CHANNELS | MESSAGES) != 0,
        false => holds_in(f, p, ch, "BypassSlowmode", Some(rules), false),
    }
}

/// What a content event lacks of the permissions it needs in its channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lack {
    Send,
    React,
    Pin,
    Attach,
    Poll,
}

impl Lack {
    pub fn name(self) -> &'static str {
        match self {
            Lack::Send => "send",
            Lack::React => "react",
            Lack::Pin => "pin",
            Lack::Attach => "attach",
            Lack::Poll => "poll",
        }
    }
}

/// What a content event of kind `t` with content `c` (none: held without it) needs its author to
/// hold in its channel from rules 5 on: a reaction Add reactions (taking one back only View), a
/// deletion View, a pin Pin messages and Send messages, a message with files Attach files with
/// Send messages, anything else Send messages. The answer names the first one missing.
pub fn content_lack(
    f: &dyn ChanFacts,
    p: &str,
    ch: &str,
    t: &str,
    c: Option<&Content>,
    rules: Option<i64>,
    timed_out: bool,
) -> Option<Lack> {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    let holds = |name: &str| holds_in(f, p, ch, name, Some(rules), timed_out);
    if t == "react" {
        if c.is_some_and(|c| c.yes("on")) {
            return (!holds("AddReactions")).then_some(Lack::React);
        }
        return (!holds("ViewChannels")).then_some(Lack::React);
    }
    if t == "redact" {
        return (!holds("ViewChannels")).then_some(Lack::Send);
    }
    if !holds("SendMessages") {
        return Some(Lack::Send);
    }
    if t == "pin" {
        return (!holds("PinMessages")).then_some(Lack::Pin);
    }
    if rules >= RULES_POLLS
        && t == "msg"
        && c.is_some_and(|c| c.has("poll"))
        && !holds("CreatePolls")
    {
        return Some(Lack::Poll);
    }
    let files = c.is_some_and(|c| {
        c.has("att")
            || c.get("fwd")
                .and_then(Value::as_object)
                .is_some_and(|f| f.has("att"))
    });
    (t == "msg" && files && !holds("AttachFiles")).then_some(Lack::Attach)
}

/// `p`'s permissions in channel `ch`. Below rules 5, owners and holders of Manage channels have
/// every bit. From rules 5, Manage channels passes the base bits, owners keep their moderation
/// bits, and nobody holds anything without ViewChannel.
pub fn channel_perms(
    f: &dyn ChanFacts,
    p: &str,
    ch: &str,
    rules: Option<i64>,
    timed_out: bool,
) -> u32 {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    let mask = mask_in(f, f, p, ch, rules, timed_out, None);
    let every = rules < RULES_NEXT && (f.owner(p) || perms_q(f, p) & CHANNELS != 0);
    match every {
        true => ALL,
        false => to_wire(mask, rules, 0),
    }
}
/// Room moderation requires a room-specific message grant or server management.
pub fn schedules_stage(at: &dyn ChanFacts, who: &str, ch: &str) -> bool {
    if at.owner(who) || perms_q(at, who) & (CHANNELS | KICK) != 0 {
        return true;
    }
    let allows = |subj: &str| {
        at.overwrite(ch, subj)
            .is_some_and(|row| js::wire(row.get("allow")) & MESSAGES != 0)
    };
    channel_perms(at, who, ch, None, false) & MESSAGES != 0
        && (allows(&format!("u:{who}"))
            || allows(&format!("r:{EVERYONE}"))
            || at
                .holds(who)
                .iter()
                .any(|role| allows(&format!("r:{role}"))))
}

/// Whether `p` is sent everything of channel `ch`, also what was said before they joined. Up to
/// rules 5 the room's history setting decides for everyone (`joined`: nobody is). From
/// [`RULES_HISTORY`] on it is Read history in the channel, which @everyone holds only while the
/// setting is shared; a role or an overwrite gives it back.
pub fn reads_history(
    f: &dyn ChanFacts,
    p: &str,
    ch: &str,
    joined: bool,
    rules: Option<i64>,
) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    if rules < RULES_HISTORY {
        return !joined;
    }
    if f.owner(p) {
        return true;
    }
    let history = to_wire(bit("ReadHistory"), rules, 0);
    let everyone = f.bits(EVERYONE).unwrap_or(0)
        & match joined {
            true => !history,
            false => ALL,
        };
    let mask = mask_in(f, f, p, ch, rules, false, Some(everyone));
    to_wire(mask, rules, 0) & history != 0
}
/// Whether `p` is sent everything of every live channel.
pub fn reads_all_history(f: &dyn ChanFacts, p: &str, joined: bool, rules: Option<i64>) -> bool {
    let rules = rules.unwrap_or_else(|| rules_of(f.rules()));
    if rules < RULES_HISTORY {
        return !joined;
    }
    f.channel_list()
        .iter()
        .all(|(id, c)| c.yes("gone") || reads_history(f, p, id, joined, Some(rules)))
}
pub fn can_view(f: &dyn ChanFacts, p: &str, ch: &str, rules: Option<i64>) -> bool {
    channel_perms(f, p, ch, rules, false) & VIEW != 0
}
/// Whether everyone in the server sees channel `ch`: a member without roles may view it (no key
/// is the empty string), and no overwrite denies ViewChannel to anyone.
pub fn everyone_sees(f: &dyn ChanFacts, ch: &str) -> bool {
    can_view(f, "", ch, None)
        && !f
            .overwrites_in(ch)
            .iter()
            .flat_map(|l| l.iter())
            .any(|(_, o)| wire(o.get("deny")) & VIEW != 0)
}
/// What someone outside the server is shown of channel `ch` through a bridge: what a member
/// without roles holds there.
pub fn visitor_sees(f: &dyn ChanFacts, ch: &str) -> bool {
    can_view(f, "", ch, None)
}
/// Whether a guest may send in channel `ch`: a member without roles may.
pub fn visitor_sends(f: &dyn ChanFacts, ch: &str) -> bool {
    can_send(f, "", ch, None)
}
/// Whether a guest may join voice channel `ch`, and whether its audio counts there.
pub fn visitor_voice(f: &dyn ChanFacts, ch: &str) -> (bool, bool) {
    let rules = rules_of(f.rules());
    let view = can_view(f, "", ch, Some(rules));
    if rules < RULES_NEXT {
        return (view, view);
    }
    (
        view && holds_in(f, "", ch, "Connect", Some(rules), false),
        view && holds_in(f, "", ch, "Speak", Some(rules), false),
    )
}
/// Whether a visitor is shown what was said in `ch` before they came.
pub fn visitor_reads_history(f: &dyn ChanFacts, ch: &str, joined: bool) -> bool {
    reads_history(f, "", ch, joined, None)
}
/// Sending needs ViewChannel and SendMessages.
pub fn can_send(f: &dyn ChanFacts, p: &str, ch: &str, rules: Option<i64>) -> bool {
    channel_perms(f, p, ch, rules, false) & (VIEW | SEND) == VIEW | SEND
}

/// The signing device is live for its identity (a relayer's, for a relayed record); join,
/// device_add and primary_rotate establish their own device.
pub fn device_ok(e: &AclEv, f: &dyn FactsQ) -> bool {
    if relayed(e) {
        return e.relay.as_deref().is_some_and(|r| f.dev_has(r, &e.dev));
    }
    match &*e.t {
        "join" | "device_add" | "primary_rotate" => !f.revoked(&e.dev),
        _ => f.dev_has(&e.a, &e.dev),
    }
}
pub fn authorize_full(e: &AclEv, f: &dyn FactsQ) -> bool {
    device_ok(e, f) && authority(e, f)
}
pub fn admissible(e: &AclEv, f: &dyn Facts, l: &Agreed) -> bool {
    authorize_full(e, f) && guards(e, f, l)
}

/// Whether a holder of the wire permissions `wire` at rank `me` manages a role at rank `role`.
pub fn manages_at(wire: u32, me: &Rank, role: &Rank, rules: i64) -> bool {
    hier::manages_role(
        &Actor {
            rank: tiered(me),
            bits: from_wire(wire, rules),
        },
        &tiered(role),
        None,
    )
}

/// Whether `a` outranks `b` in state `f`.
pub fn outranks_in(f: &dyn FactsQ, a: &str, b: &str) -> bool {
    hier::outranks(&tiered(&rank(f, a)), &tiered(&rank(f, b)))
}

/// `role_meta` has no case in [`auth_core`], [`guards`] or [`classify`]: it is admitted, cut and
/// live by the generic rule. Its authority is read only inside RoleMeta(R): a write counts when it
/// is well formed and its author, in St(w), has Manage roles, Role(R) holds and the author
/// outranks R.
pub fn role_meta_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    let c = &*e.c;
    let Some(role) = c.s("role") else {
        return false;
    };
    c.get("name").is_none_or(Value::is_string)
        && c.get("color").is_none_or(|v| {
            rchat_p2p_proto::canonical::int_of(v).is_some_and(|n| (0..=0xff_ffff).contains(&n))
        })
        && st.role(role)
        && (st.owner(&e.a)
            || (st.mem(&e.a)
                && manages_at(
                    perms_q(st, &e.a),
                    &rank(st, &e.a),
                    &rank_of(st, role),
                    rules_of(st.rules()),
                )))
}

/// `profile_mode`: a write counts when its mode is one of the three and its author, in St(w), is
/// an owner or holds Manage server.
pub fn profile_mode_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    matches!(e.c.s("mode"), Some("all" | "no_names" | "off")) && about_ok(e, st)
}

/// `profile_reset`, keyed by the member it names (`to`): a write counts when it names a member
/// other than its author who is not an owner, and its author, in St(w), is an owner or holds
/// `bit` ([`reset_bit`]) and outranks that member.
pub fn profile_reset_ok(e: &AclEv, st: &dyn FactsQ, bit: u32) -> bool {
    let Some(to) = e.c.s("to") else {
        return false;
    };
    to != &*e.a
        && st.mem(to)
        && !st.owner(to)
        && (st.owner(&e.a)
            || (st.mem(&e.a) && perms_q(st, &e.a) & bit != 0 && outranks_in(st, &e.a, to)))
}

/// `about`, `member_list`, `colors`, `features`, `join_mode`, `joins`, `files`, `visitors` and
/// `frame`: a write counts when its author, in St(w), is an owner or holds Manage server.
pub fn about_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    st.owner(&e.a) || (st.mem(&e.a) && perms_q(st, &e.a) & SERVER != 0)
}
pub use about_ok as member_list_ok;
pub use about_ok as colors_ok;
pub use about_ok as features_ok;
pub use about_ok as join_mode_ok;
pub use about_ok as joins_ok;
pub use about_ok as files_ok;
pub use about_ok as visitors_ok;
pub use about_ok as frame_ok;

/// `auto_state`: a write counts when its author, in St(w), may manage automations.
pub fn auto_state_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    st.owner(&e.a) || (st.mem(&e.a) && manages_automations(st, &e.a))
}

/// `guest_mod`: a write counts when its author, in St(w), is an owner or holds Timeout members or
/// Kick; its pause and mute count with Timeout members, its voice ban with Kick.
pub fn guest_mod_bits(e: &AclEv, st: &dyn FactsQ) -> u32 {
    if st.owner(&e.a) {
        TIMEOUT | KICK
    } else if st.mem(&e.a) {
        perms_q(st, &e.a) & (TIMEOUT | KICK)
    } else {
        0
    }
}
pub fn guest_mod_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    guest_mod_bits(e, st) != 0
}

const SHORT_ID_MAX: usize = 64;
fn short_id(x: Option<&Value>) -> bool {
    x.and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty() && s.encode_utf16().count() <= SHORT_ID_MAX)
}

/// `category`, `chcat`, `chsep`, `chfeatures`, `intake` and `annc`: a write counts when it is well
/// formed and its author, in St(w), is an owner or a member who holds Manage channels.
pub fn channel_meta_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    let c = &*e.c;
    let shaped = match &*e.t {
        "category" => {
            short_id(c.get("id"))
                && (c.yes("gone")
                    || (c.s("name").is_some()
                        && c.get("pos")
                            .and_then(rchat_p2p_proto::canonical::int_of)
                            .is_some()))
        }
        "chsep" => {
            short_id(c.get("id"))
                && (c.yes("gone")
                    || (c.s("label").is_some() && c.n("pos").is_some_and(f64::is_finite)))
        }
        "chfeatures" => short_id(c.get("ch")),
        "intake" => short_id(c.get("ch")) && rchat_p2p_proto::registers::valid_intake(c),
        "annc" => short_id(c.get("ch")) && rchat_p2p_proto::registers::valid_announcement(c),
        "chcat" => {
            short_id(c.get("ch"))
                && (c.get("cat") == Some(&Value::Null) || short_id(c.get("cat")))
                && c.b("sync").is_some()
        }
        _ => false,
    };
    shaped && (st.owner(&e.a) || (st.mem(&e.a) && perms_q(st, &e.a) & CHANNELS != 0))
}

/// `store`: a write counts when `on` is a boolean, `earlier` is absent or a boolean, and its
/// author, in St(w), is an owner or a member with Manage server.
pub fn store_ok(e: &AclEv, st: &dyn FactsQ) -> bool {
    e.c.b("on").is_some()
        && e.c.get("earlier").is_none_or(Value::is_boolean)
        && (st.owner(&e.a) || (st.mem(&e.a) && perms_q(st, &e.a) & SERVER != 0))
}

pub fn classify(e: &AclEv, f: &dyn FactsQ) -> (Cls, bool) {
    let c = &*e.c;
    match &*e.t {
        "kick" | "ban" | "role_del" | "uninvite" | "code_revoke" => (Cls::D, false),
        "leave" | "device_revoke" | "primary_rotate" => (Cls::D, true),
        "revoke" => (Cls::D, c.s("to") == Some(&*e.a)),
        "role_move" => {
            let pos = c.n("pos").unwrap_or(f64::NAN);
            let cur = f.pos(some_str(c, "role")).unwrap_or(-1.0);
            match pos < cur {
                true => (Cls::D, false),
                false => (Cls::G, false),
            }
        }
        "role_bits" => match c.yes("on") {
            true => (Cls::G, false),
            false => (Cls::D, false),
        },
        "timeout" => {
            let cls = if !at_next(f.rules()) {
                Cls::A
            } else if timeout_ends(e.ts, c) {
                Cls::G
            } else {
                Cls::D
            };
            (cls, false)
        }
        "admin" => {
            if !admin_rules(f.rules()) {
                return (Cls::A, false);
            }
            match lowers_admin(e, f) {
                true => (Cls::D, c.s("to") == Some(&*e.a)),
                false => (Cls::G, false),
            }
        }
        "profile" | "settings" | "channel" | "chperm" => (Cls::R, false),
        "genesis" | "add" | "join" | "unban" | "role_create" | "assign" | "code" | "device_add"
        | "migrate" => (Cls::G, false),
        _ => (Cls::A, false),
    }
}

/// What a deny acts on, for protection: the principal whose rank protects it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Member(Id),
    Role(Id),
    SelfOnly(Id),
    None,
}

pub fn target(e: &AclEv, f: &dyn FactsQ) -> Target {
    let c = &*e.c;
    let to = || js::id(some_str(c, "to"));
    match &*e.t {
        "kick" | "ban" | "uninvite" => Target::Member(to()),
        "timeout" => match (at_next(f.rules()), c.s("to")) {
            (true, Some(t)) => Target::Member(js::id(t)),
            _ => Target::SelfOnly(e.a.clone()),
        },
        "revoke" => match c.s("to") == Some(&*e.a) {
            true => Target::SelfOnly(e.a.clone()),
            false => Target::Member(to()),
        },
        "admin" => match (admin_rules(f.rules()), c.s("to")) {
            (true, Some(t)) if t != &*e.a => Target::Member(js::id(t)),
            _ => Target::SelfOnly(e.a.clone()),
        },
        "role_move" | "role_bits" | "role_del" => Target::Role(js::id(some_str(c, "role"))),
        "code_revoke" => match c.s("code").and_then(|code| f.code_issuer(code)) {
            Some(iss) if iss != e.a => Target::Member(iss),
            _ => Target::None,
        },
        _ => Target::SelfOnly(e.a.clone()),
    }
}

pub fn protected_p(f: &dyn FactsQ, p: &str, k: &Rank) -> bool {
    f.owner(p) || gt(&rank(f, p), k)
}

/// Whether a deny's target is protected at stratum `kk` in `v`. A target that was not a member
/// in `st` and joined concurrently is protected already at equal rank.
pub fn protected_target(e: &AclEv, st: &dyn FactsQ, v: &dyn FactsQ, kk: &Rank) -> bool {
    match target(e, st) {
        Target::Member(who) => {
            if v.owner(&who) {
                return true;
            }
            if !st.mem(&who) {
                return cmp(&rank(v, &who), kk) != Ordering::Less;
            }
            gt(&rank(v, &who), kk)
        }
        Target::Role(who) => gt(&rank_of(v, &who), kk),
        Target::SelfOnly(_) | Target::None => false,
    }
}

/// exposed(p, γ): `p`'s author is not protected against cause γ at stratum `kk`, read in `v`.
/// `g_facts` is the admission state of γ.
pub fn exposed_to(p: &AclEv, g: &AclEv, g_facts: &dyn FactsQ, v: &dyn FactsQ, kk: &Rank) -> bool {
    let who: &str = &p.a;
    if v.owner(who) {
        return false;
    }
    let r = rank(v, who);
    if is_revocation_t(&g.t) {
        return !gt(&r, kk);
    }
    if &*p.t == "join" {
        if is_withdrawal_t(&g.t) && perms_q(g_facts, &g.a) & KICK == 0 {
            return false;
        }
        return cmp(&r, kk) == Ordering::Less;
    }
    !gt(&r, kk)
}

/// Whether a room of these rules reads the end, reason and wipe window of a ban.
pub fn timed_bans(rules: Option<i64>) -> bool {
    at_next(rules)
}

fn reason_fits(x: Option<&Value>) -> bool {
    x.is_none_or(|r| {
        r.as_str()
            .is_some_and(|r| r.chars().count() <= BAN_REASON_MAX)
    })
}

/// The fields a ban carries from [`RULES_NEXT`] on, each with its type and range.
fn ban_fields_ok(c: &Content) -> bool {
    c.get("until")
        .is_none_or(|u| rchat_p2p_proto::canonical::int_of(u).is_some_and(|u| u > 0))
        && reason_fits(c.get("reason"))
        && c.get("purge_h").is_none_or(|p| {
            rchat_p2p_proto::canonical::int_of(p)
                .is_some_and(|p| (0..=BAN_PURGE_H_MAX).contains(&p))
        })
}

#[derive(Clone, Debug, PartialEq)]
pub struct BanTerms {
    /// When the ban ends (ms), none for a ban without an end.
    pub until: Option<f64>,
    pub reason: Option<String>,
    /// The hours before the ban its `wipe` reaches back, none for everything.
    pub purge_h: Option<f64>,
}

/// The reason a ban gives, read at display in rooms of every rules.
fn reason_of(c: &Content) -> Option<String> {
    c.s("reason")
        .filter(|r| !r.is_empty())
        .map(|r| r.chars().take(BAN_REASON_MAX).collect())
}

/// What a ban says about its end, reason and wipe window, read at display. Rooms on earlier
/// rules keep the end and the window unread.
pub fn ban_terms(rules: Option<i64>, c: &Content) -> BanTerms {
    let reason = reason_of(c);
    if !at_next(rules) || !ban_fields_ok(c) {
        return BanTerms {
            until: None,
            reason,
            purge_h: None,
        };
    }
    BanTerms {
        until: c.n("until"),
        reason,
        purge_h: c.n("purge_h"),
    }
}

/// Whether a timed ban's end has passed at `now`, in a room that reads it.
pub fn ban_over(rules: Option<i64>, c: &Content, now: f64) -> bool {
    at_next(rules) && c.i("until").is_some_and(|u| (u as f64) <= now)
}

#[derive(Clone, Debug, PartialEq)]
pub struct BanEnd {
    pub until: f64,
    pub by: Id,
    pub reason: Option<String>,
}

/// When the standing bans of one member end: the latest end, with who made that ban and its
/// reason. None when there is none or any of them has no end.
pub fn ban_end(bans: &[(BanTerms, Id)]) -> Option<BanEnd> {
    let mut last: Option<BanEnd> = None;
    for (b, by) in bans {
        let until = b.until?;
        if last.as_ref().is_none_or(|l| until > l.until) {
            last = Some(BanEnd {
                until,
                by: by.clone(),
                reason: b.reason.clone(),
            });
        }
    }
    last
}

/// The reason shown with the standing bans of one member: that of the ban that ends last, or,
/// while one of them has no end, that of the newest.
pub fn ban_reason(bans: &[(BanTerms, Id, f64)]) -> Option<String> {
    let ends: Vec<(BanTerms, Id)> = bans
        .iter()
        .map(|(t, by, _)| (t.clone(), by.clone()))
        .collect();
    if let Some(end) = ban_end(&ends) {
        return end.reason;
    }
    let mut last: Option<&(BanTerms, Id, f64)> = None;
    for b in bans {
        if last.is_none_or(|l| b.2 > l.2) {
            last = Some(b);
        }
    }
    last.and_then(|l| l.0.reason.clone())
}

/// Whether a wiping ban hides a message its target sent at `ts` (with no `ts`: any message).
/// Once an unban lifted it, only a wipe window of the rules that read it keeps hiding the
/// messages it reached up to the ban; any other wipe shows them again.
pub fn ban_wipes(
    rules: Option<i64>,
    ban_ts: f64,
    ban_c: &Content,
    ts: Option<f64>,
    lifted: bool,
) -> bool {
    let terms = ban_terms(rules, ban_c);
    let from = terms
        .purge_h
        .map_or(f64::NEG_INFINITY, |h| ban_ts - h * 3_600_000.0);
    if lifted {
        return terms.purge_h.is_some() && ts.is_none_or(|ts| ts >= from && ts <= ban_ts);
    }
    ts.is_none_or(|ts| ts >= from)
}

/// The longest a timeout lasts from its own time: 28 days, as on hosted servers.
pub const TIMEOUT_MAX_MS: i64 = 28 * 86_400_000;
/// When a timeout ends: its `until`, at most 28 days after its own time.
pub fn timeout_end(ts: i64, c: &Content) -> f64 {
    match c.n("until") {
        Some(u) => u.min((ts + TIMEOUT_MAX_MS) as f64),
        None => f64::NAN,
    }
}
/// Whether a room of these rules reads timeouts.
pub fn timeouts(rules: Option<i64>) -> bool {
    at_next(rules)
}
/// A timeout whose end is at or before its own time ends the member's timeout.
pub fn timeout_ends(ts: i64, c: &Content) -> bool {
    c.i("until").is_none_or(|u| u <= ts)
}
/// An event of type `t` that ends a member's timeout.
pub fn ends_timeout(t: &str, ts: i64, c: &Content) -> bool {
    t == "timeout" && timeout_ends(ts, c)
}
/// The reason a timeout gives, read at display.
pub fn timeout_reason(c: &Content) -> Option<String> {
    reason_of(c)
}
