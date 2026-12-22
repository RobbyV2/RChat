//! The state of a set of ACL events: facts derived from live grants and effective denies. Facts
//! are computed per key from that key's event list (keyed lazy views), never by a pass over the
//! set.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use rchat_content::timers::{post_timer, valid_setting};
use rchat_p2p_proto::canonical::int_of;
use rchat_p2p_proto::registers::{
    self as reg, Write, kept_follows, kept_frames, kept_guest_mods, kept_hooks, kept_out_hooks,
};
use rchat_place::profile::RESET_FIELDS;
use rchat_place::voice::{USER_LIMIT_MAX, user_limit_ok};
use rustc_hash::FxBuildHasher;
use serde_json::{Value, json};

use crate::js::{self, C, Content, Fields, Id};
use crate::limits::EvalLimits;
use crate::profile::{
    ResetFact, RoomExtras, changed_parts, part_of, reset_content_ok, reset_fields, reset_until,
    room_extras,
};
use crate::reach::{EMPTY, Ix, Map, Set, add_s, first_true};
use crate::rules::{
    self, ADMIN_POS, ALL, AclEv, AdminFact, CHANNELS, Ctx, EVERYONE, INVITE, KICK, MENTION, Rank,
    SERVER, TIMEOUT, about_ok, admin_of_content, admin_rank, admin_rules, auto_state_ok,
    automation_manager_bits, bot, can_view, changes_profile, channel_meta_ok, cmp, colors_ok,
    features_ok, files_ok, follow_manager_bits, frame_ok, gt, guest_mod_bits, guest_mod_ok,
    hook_manager_bits, introduces, join_mode_ok, joins_ok, manages_at, manages_follows,
    manages_hooks, member_list_ok, neg, perms_q, profile_mode_ok, profile_reset_ok, rank,
    reset_bit, role_meta_ok, rules_of, store_ok, text_only_rules, timeout_end, timeout_ends,
    timeouts, top, visitors_ok,
};
use crate::switches::{read_switches, switch_map};

type FxMap<K, V> = HashMap<K, V, FxBuildHasher>;
/// Whether a register write's author may make it, in the write's own admission state.
type Authority = fn(&AclEv, &dyn FactsQ) -> bool;

/// The roles a member holds, or the devices of an identity.
pub type Held = Rc<Set<Id>>;

pub fn no_held() -> Held {
    thread_local! {
        static NONE: Held = Rc::new(Set::default());
    }
    NONE.with(Rc::clone)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pend {
    pub id: Id,
    pub a: Id,
    pub dev: Id,
    pub k: Rank,
    pub code: Option<Id>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeFact {
    pub id: Id,
    pub a: Id,
    pub dev: Id,
    pub k: Rank,
}

/// The write the evaluator chose for a follow or an announcement: a source proof and the
/// starting point of a subscription name it. Raw event fields never supply these stamps.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowStamp {
    pub event: Id,
    pub at: i64,
    pub gone: bool,
}

/// What authority, rank and protection read.
pub trait FactsQ {
    /// The rules version of the room's genesis.
    fn rules(&self) -> Option<i64>;
    fn owner(&self, p: &str) -> bool;
    fn mem(&self, t: &str) -> bool;
    fn ban(&self, t: &str) -> bool;
    fn eff_ban_k(&self, t: &str) -> Option<Rc<Vec<Rank>>>;
    fn invited(&self, t: &str) -> Option<Rc<Vec<Pend>>>;
    fn role(&self, r: &str) -> bool;
    fn pos(&self, r: &str) -> Option<f64>;
    fn bits(&self, r: &str) -> Option<u32>;
    fn holds(&self, t: &str) -> Held;
    fn dev_has(&self, a: &str, v: &str) -> bool;
    fn revoked(&self, v: &str) -> bool;
    fn code_issuer(&self, c: &str) -> Option<Id>;
    fn adds_to(&self, t: &str) -> Option<Rc<Vec<Pend>>>;
    fn consumed(&self, g: &str) -> bool;
    fn code_ok(&self, c: &str) -> bool;
    fn code_dead(&self, c: &str) -> bool;
    /// When each member's timeout ends (ms), while one is in force.
    fn timeout(&self, t: &str) -> Option<f64>;
    /// The room's admins, in rooms whose rules have them.
    fn admin(&self, _t: &str) -> Option<AdminFact> {
        None
    }
    /// The channels and overwrites of the state, when it has them.
    fn reader(&self) -> Option<&dyn ChanReader> {
        None
    }
}

/// The channels and overwrites of one state.
pub trait ChanReader {
    fn channel(&self, ch: &str) -> Option<C>;
    fn overwrite(&self, ch: &str, subj: &str) -> Option<C>;
    /// The overwrites of `subj`, each with its channel.
    fn rows(&self, subj: &str) -> Vec<(Id, C)>;
}

/// A reader of no channels.
pub struct NoChannels;
pub static NO_CHANNELS: NoChannels = NoChannels;

impl ChanReader for NoChannels {
    fn channel(&self, _ch: &str) -> Option<C> {
        None
    }
    fn overwrite(&self, _ch: &str, _subj: &str) -> Option<C> {
        None
    }
    fn rows(&self, _subj: &str) -> Vec<(Id, C)> {
        Vec::new()
    }
}

/// What channel permissions read.
pub trait ChanFacts: FactsQ + ChanReader {
    fn channel_list(&self) -> Vec<(Id, C)>;
    /// The overwrites of channel `ch` by subject, when it has any.
    fn overwrites_in(&self, ch: &str) -> Option<Vec<(Id, C)>>;
}

/// The whole state, with the registers. Enumerations read [`Facts::full`].
pub trait Facts: ChanFacts {
    fn full(&self) -> Rc<FullFacts>;
    fn owners(&self) -> Vec<Id>;
    fn upgraded(&self) -> Vec<Id>;
    fn pending(&self, t: &str) -> Option<Rc<Vec<Pend>>>;
    fn code(&self, c: &str) -> Option<CodeFact>;
    fn devs(&self, a: &str) -> Option<Held>;
    fn profile(&self, t: &str) -> Option<C>;
    fn setting(&self) -> Option<C>;
    fn role_meta(&self, r: &str) -> Option<C>;
    fn profile_mode(&self) -> Option<C>;
    fn profile_reset(&self, t: &str) -> Option<ResetFact>;
    fn about(&self) -> Option<C>;
    fn member_list(&self) -> Option<C>;
    fn colors(&self) -> Option<C>;
    fn features(&self) -> Option<C>;
    /// The current forum configuration by channel, when forum support is enabled.
    fn forum(&self, _ch: &str) -> Option<C> {
        None
    }
    fn channel_features(&self, ch: &str) -> Option<C>;
    fn intake(&self, ch: &str) -> Option<C>;
    fn annc(&self, ch: &str) -> Option<C>;
    fn follow_writes(&self) -> Rc<Map<Id, FollowStamp>>;
    fn fol(&self) -> Rc<Map<Id, C>>;
    fn fwr(&self) -> Rc<Map<Id, C>>;
    fn hooks(&self) -> Rc<Map<Id, C>>;
    fn hooks_out(&self) -> Rc<Map<Id, C>>;
    fn frames(&self) -> Rc<Map<Id, C>>;
    fn guest_mods(&self) -> Rc<Map<Id, C>>;
    fn join_mode(&self) -> Option<C>;
    fn joins(&self) -> Option<C>;
    fn files(&self) -> Option<C>;
    fn auto_state(&self) -> Option<C>;
    fn visitors(&self) -> Option<C>;
    fn category(&self, id: &str) -> Option<C>;
    fn chcat(&self, ch: &str) -> Option<C>;
    fn chsep(&self, id: &str) -> Option<C>;
    fn store(&self) -> Option<C>;
    fn store_writes(&self) -> Rc<Set<Id>>;
    fn from(&self) -> Option<Id>;
}

/// The whole state, every key built.
#[derive(Clone, Default, Debug)]
pub struct FullFacts {
    pub rules: Option<i64>,
    pub owners: Set<Id>,
    pub upgraded: Vec<Id>,
    pub mem: Set<Id>,
    pub ban: Set<Id>,
    pub eff_ban_k: Map<Id, Rc<Vec<Rank>>>,
    pub invited: Map<Id, Rc<Vec<Pend>>>,
    pub pending: Map<Id, Rc<Vec<Pend>>>,
    pub roles: Set<Id>,
    pub pos: Map<Id, f64>,
    pub bits: Map<Id, u32>,
    pub holds: Map<Id, Held>,
    pub devs: Map<Id, Held>,
    pub revoked: Set<Id>,
    pub codes: Map<Id, CodeFact>,
    pub code_issuer: Map<Id, Id>,
    pub profile: Map<Id, C>,
    pub setting: Option<C>,
    pub channels: Map<Id, C>,
    pub overwrites: Map<Id, Map<Id, C>>,
    /// A role's name and color (`role_meta`, a cosmetic register).
    pub role_meta: Map<Id, C>,
    /// What members may set in their room profile (`profile_mode`).
    pub profile_mode: Option<C>,
    /// The resets that count for a member's room profile (`profile_reset`).
    pub profile_reset: Map<Id, ResetFact>,
    pub about: Option<C>,
    pub member_list: Option<C>,
    pub colors: Option<C>,
    pub features: Option<C>,
    pub forums: Map<Id, C>,
    pub channel_features: Map<Id, C>,
    pub intake: Map<Id, C>,
    pub annc: Map<Id, C>,
    pub follow_writes: Rc<Map<Id, FollowStamp>>,
    pub fol: Rc<Map<Id, C>>,
    pub fwr: Rc<Map<Id, C>>,
    pub hooks: Rc<Map<Id, C>>,
    pub hooks_out: Rc<Map<Id, C>>,
    pub frames: Rc<Map<Id, C>>,
    pub guest_mods: Rc<Map<Id, C>>,
    pub join_mode: Option<C>,
    pub joins: Option<C>,
    pub files: Option<C>,
    pub auto_state: Option<C>,
    pub visitors: Option<C>,
    pub categories: Map<Id, C>,
    pub chcats: Map<Id, C>,
    pub store: Option<C>,
    pub store_writes: Rc<Set<Id>>,
    pub chseps: Map<Id, C>,
    pub adds_to: Map<Id, Rc<Vec<Pend>>>,
    pub consumed: Set<Id>,
    pub code_ok: Set<Id>,
    pub code_dead: Set<Id>,
    pub timeouts: Map<Id, f64>,
    pub admins: Map<Id, AdminFact>,
    pub from: Option<Id>,
}

impl FactsQ for FullFacts {
    fn rules(&self) -> Option<i64> {
        self.rules
    }
    fn owner(&self, p: &str) -> bool {
        self.owners.contains(p)
    }
    fn mem(&self, t: &str) -> bool {
        self.mem.contains(t)
    }
    fn ban(&self, t: &str) -> bool {
        self.ban.contains(t)
    }
    fn eff_ban_k(&self, t: &str) -> Option<Rc<Vec<Rank>>> {
        self.eff_ban_k.get(t).cloned()
    }
    fn invited(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        self.invited.get(t).cloned()
    }
    fn role(&self, r: &str) -> bool {
        self.roles.contains(r)
    }
    fn pos(&self, r: &str) -> Option<f64> {
        self.pos.get(r).copied()
    }
    fn bits(&self, r: &str) -> Option<u32> {
        self.bits.get(r).copied()
    }
    fn holds(&self, t: &str) -> Held {
        self.holds.get(t).cloned().unwrap_or_else(no_held)
    }
    fn dev_has(&self, a: &str, v: &str) -> bool {
        self.devs.get(a).is_some_and(|d| d.contains(v))
    }
    fn revoked(&self, v: &str) -> bool {
        self.revoked.contains(v)
    }
    fn code_issuer(&self, c: &str) -> Option<Id> {
        self.code_issuer.get(c).cloned()
    }
    fn adds_to(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        self.adds_to.get(t).cloned()
    }
    fn consumed(&self, g: &str) -> bool {
        self.consumed.contains(g)
    }
    fn code_ok(&self, c: &str) -> bool {
        self.code_ok.contains(c)
    }
    fn code_dead(&self, c: &str) -> bool {
        self.code_dead.contains(c)
    }
    fn timeout(&self, t: &str) -> Option<f64> {
        self.timeouts.get(t).copied()
    }
    fn admin(&self, t: &str) -> Option<AdminFact> {
        self.admins.get(t).copied()
    }
    fn reader(&self) -> Option<&dyn ChanReader> {
        Some(self)
    }
}

impl ChanReader for FullFacts {
    fn channel(&self, ch: &str) -> Option<C> {
        self.channels.get(ch).cloned()
    }
    fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
        self.overwrites.get(ch).and_then(|o| o.get(subj)).cloned()
    }
    fn rows(&self, subj: &str) -> Vec<(Id, C)> {
        self.overwrites
            .iter()
            .filter_map(|(ch, rows)| rows.get(subj).map(|o| (ch.clone(), o.clone())))
            .collect()
    }
}

impl ChanFacts for FullFacts {
    fn channel_list(&self) -> Vec<(Id, C)> {
        self.channels
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }
    fn overwrites_in(&self, ch: &str) -> Option<Vec<(Id, C)>> {
        self.overwrites
            .get(ch)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }
}

/// Whole facts as [`Facts`].
#[derive(Clone)]
pub struct Whole(pub Rc<FullFacts>);

impl std::ops::Deref for Whole {
    type Target = FullFacts;
    fn deref(&self) -> &FullFacts {
        &self.0
    }
}

macro_rules! via_full {
    ($t:ty) => {
        impl FactsQ for $t {
            fn rules(&self) -> Option<i64> {
                self.0.rules()
            }
            fn owner(&self, p: &str) -> bool {
                self.0.owner(p)
            }
            fn mem(&self, t: &str) -> bool {
                self.0.mem(t)
            }
            fn ban(&self, t: &str) -> bool {
                self.0.ban(t)
            }
            fn eff_ban_k(&self, t: &str) -> Option<Rc<Vec<Rank>>> {
                self.0.eff_ban_k(t)
            }
            fn invited(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
                FactsQ::invited(&*self.0, t)
            }
            fn role(&self, r: &str) -> bool {
                self.0.role(r)
            }
            fn pos(&self, r: &str) -> Option<f64> {
                FactsQ::pos(&*self.0, r)
            }
            fn bits(&self, r: &str) -> Option<u32> {
                FactsQ::bits(&*self.0, r)
            }
            fn holds(&self, t: &str) -> Held {
                FactsQ::holds(&*self.0, t)
            }
            fn dev_has(&self, a: &str, v: &str) -> bool {
                self.0.dev_has(a, v)
            }
            fn revoked(&self, v: &str) -> bool {
                FactsQ::revoked(&*self.0, v)
            }
            fn code_issuer(&self, c: &str) -> Option<Id> {
                FactsQ::code_issuer(&*self.0, c)
            }
            fn adds_to(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
                FactsQ::adds_to(&*self.0, t)
            }
            fn consumed(&self, g: &str) -> bool {
                FactsQ::consumed(&*self.0, g)
            }
            fn code_ok(&self, c: &str) -> bool {
                FactsQ::code_ok(&*self.0, c)
            }
            fn code_dead(&self, c: &str) -> bool {
                FactsQ::code_dead(&*self.0, c)
            }
            fn timeout(&self, t: &str) -> Option<f64> {
                self.0.timeout(t)
            }
            fn admin(&self, t: &str) -> Option<AdminFact> {
                self.0.admin(t)
            }
            fn reader(&self) -> Option<&dyn ChanReader> {
                Some(self)
            }
        }
        impl ChanReader for $t {
            fn channel(&self, ch: &str) -> Option<C> {
                self.0.channel(ch)
            }
            fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
                self.0.overwrite(ch, subj)
            }
            fn rows(&self, subj: &str) -> Vec<(Id, C)> {
                self.0.rows(subj)
            }
        }
        impl ChanFacts for $t {
            fn channel_list(&self) -> Vec<(Id, C)> {
                self.0.channel_list()
            }
            fn overwrites_in(&self, ch: &str) -> Option<Vec<(Id, C)>> {
                self.0.overwrites_in(ch)
            }
        }
    };
}

via_full!(Whole);

impl Facts for Whole {
    fn full(&self) -> Rc<FullFacts> {
        self.0.clone()
    }
    fn owners(&self) -> Vec<Id> {
        self.0.owners.iter().cloned().collect()
    }
    fn upgraded(&self) -> Vec<Id> {
        self.0.upgraded.clone()
    }
    fn pending(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        self.0.pending.get(t).cloned()
    }
    fn code(&self, c: &str) -> Option<CodeFact> {
        self.0.codes.get(c).cloned()
    }
    fn devs(&self, a: &str) -> Option<Held> {
        self.0.devs.get(a).cloned()
    }
    fn profile(&self, t: &str) -> Option<C> {
        self.0.profile.get(t).cloned()
    }
    fn setting(&self) -> Option<C> {
        self.0.setting.clone()
    }
    fn role_meta(&self, r: &str) -> Option<C> {
        self.0.role_meta.get(r).cloned()
    }
    fn profile_mode(&self) -> Option<C> {
        self.0.profile_mode.clone()
    }
    fn profile_reset(&self, t: &str) -> Option<ResetFact> {
        self.0.profile_reset.get(t).cloned()
    }
    fn about(&self) -> Option<C> {
        self.0.about.clone()
    }
    fn member_list(&self) -> Option<C> {
        self.0.member_list.clone()
    }
    fn colors(&self) -> Option<C> {
        self.0.colors.clone()
    }
    fn features(&self) -> Option<C> {
        self.0.features.clone()
    }
    fn forum(&self, ch: &str) -> Option<C> {
        self.0.forums.get(ch).cloned()
    }
    fn channel_features(&self, ch: &str) -> Option<C> {
        self.0.channel_features.get(ch).cloned()
    }
    fn intake(&self, ch: &str) -> Option<C> {
        self.0.intake.get(ch).cloned()
    }
    fn annc(&self, ch: &str) -> Option<C> {
        self.0.annc.get(ch).cloned()
    }
    fn follow_writes(&self) -> Rc<Map<Id, FollowStamp>> {
        self.0.follow_writes.clone()
    }
    fn fol(&self) -> Rc<Map<Id, C>> {
        self.0.fol.clone()
    }
    fn fwr(&self) -> Rc<Map<Id, C>> {
        self.0.fwr.clone()
    }
    fn hooks(&self) -> Rc<Map<Id, C>> {
        self.0.hooks.clone()
    }
    fn hooks_out(&self) -> Rc<Map<Id, C>> {
        self.0.hooks_out.clone()
    }
    fn frames(&self) -> Rc<Map<Id, C>> {
        self.0.frames.clone()
    }
    fn guest_mods(&self) -> Rc<Map<Id, C>> {
        self.0.guest_mods.clone()
    }
    fn join_mode(&self) -> Option<C> {
        self.0.join_mode.clone()
    }
    fn joins(&self) -> Option<C> {
        self.0.joins.clone()
    }
    fn files(&self) -> Option<C> {
        self.0.files.clone()
    }
    fn auto_state(&self) -> Option<C> {
        self.0.auto_state.clone()
    }
    fn visitors(&self) -> Option<C> {
        self.0.visitors.clone()
    }
    fn category(&self, id: &str) -> Option<C> {
        self.0.categories.get(id).cloned()
    }
    fn chcat(&self, ch: &str) -> Option<C> {
        self.0.chcats.get(ch).cloned()
    }
    fn chsep(&self, id: &str) -> Option<C> {
        self.0.chseps.get(id).cloned()
    }
    fn store(&self) -> Option<C> {
        self.0.store.clone()
    }
    fn store_writes(&self) -> Rc<Set<Id>> {
        self.0.store_writes.clone()
    }
    fn from(&self) -> Option<Id> {
        self.0.from.clone()
    }
}

pub use crate::state::{EvalResult, empty_result};

/// The admission state of event `x` of the index.
pub fn local_facts(ix: &Ix, x: usize) -> Rc<dyn Facts + '_> {
    ix.rec[x].local.get(ix).facts(ix)
}

/// Two exact computations of one value, each giving up (none) past a number of steps: the first,
/// then the second, with budgets growing fourfold, so the cost is within a constant of the
/// cheaper one's.
fn race<T>(a: impl Fn(i64) -> Option<T>, b: impl Fn(i64) -> Option<T>) -> T {
    let l = EvalLimits::start();
    let mut limit = l.acl.race_steps as i64;
    loop {
        if let Some(x) = a(limit) {
            return x;
        }
        if let Some(y) = b(limit) {
            return y;
        }
        limit *= l.acl.race_growth as i64;
    }
}

/// The maximal writes of a register among `live` and the winner: the most senior k(w), then the
/// lowest id.
pub fn register_of(ix: &Ix, live: &[usize]) -> Option<(usize, Vec<usize>)> {
    let maxes: Vec<usize> = live
        .iter()
        .copied()
        .filter(|&w| !live.iter().any(|&w2| w2 != w && ix.before(w, w2)))
        .collect();
    let mut win: Option<usize> = None;
    for &w in &maxes {
        let Some(cur) = win else {
            win = Some(w);
            continue;
        };
        let c = cmp(ix.k(w), ix.k(cur));
        if c == Ordering::Greater || (c == Ordering::Equal && js::lt(&ix.ids[w], &ix.ids[cur])) {
            win = Some(w);
        }
    }
    win.map(|w| (w, maxes))
}

fn list<'a>(m: &'a Map<Id, Vec<usize>>, k: &str) -> &'a [usize] {
    m.get(k).map_or(EMPTY, Vec::as_slice)
}

/// The timeout of `t` in force, in rooms whose rules read timeouts: the winner of the register
/// over the effective timeouts of `t` and the live writes that end one, unless it ends one.
pub fn timeout_write(
    ix: &Ix,
    t: &str,
    live: &dyn Fn(usize) -> bool,
    eff: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    if !timeouts(ix.rules()) {
        return None;
    }
    let ws: Vec<usize> = list(&ix.timeout_ev, t)
        .iter()
        .copied()
        .filter(|&x| if ix.is_d[x] { eff(x) } else { live(x) })
        .collect();
    let (win, _) = register_of(ix, &ws)?;
    (!timeout_ends(ix.ev[win].ts, &ix.ev[win].c)).then_some(win)
}

/// `t`'s admin, in rooms whose rules have admins: the winner of the register over the effective
/// `admin` writes that take something and the live ones that give, while it gives `t` a mask and
/// no effective removal of `t` came after it.
pub fn admin_write(
    ix: &Ix,
    t: &str,
    live: &dyn Fn(usize) -> bool,
    eff: &dyn Fn(usize) -> bool,
) -> Option<AdminFact> {
    let rules = ix.rules();
    if !admin_rules(rules) {
        return None;
    }
    let ws: Vec<usize> = list(&ix.admin_ev, t)
        .iter()
        .copied()
        .filter(|&x| if ix.is_d[x] { eff(x) } else { live(x) })
        .collect();
    let (win, _) = register_of(ix, &ws)?;
    if list(&ix.rem_ev, t)
        .iter()
        .any(|&d| eff(d) && !ix.before(d, win))
    {
        return None;
    }
    admin_of_content(&ix.ev[win].c, rules_of(rules))
}

/// What a member holds after the concurrent denies that act on their roles: the shared
/// permission facts for them, with the channels of the state they were read in.
pub struct AfterDenies<'a> {
    st: Rc<dyn Facts + 'a>,
    kept: Held,
    off: FxMap<Id, u32>,
    admin: Option<AdminFact>,
}

impl FactsQ for AfterDenies<'_> {
    fn rules(&self) -> Option<i64> {
        self.st.rules()
    }
    fn owner(&self, _p: &str) -> bool {
        false
    }
    fn mem(&self, _t: &str) -> bool {
        false
    }
    fn ban(&self, _t: &str) -> bool {
        false
    }
    fn eff_ban_k(&self, _t: &str) -> Option<Rc<Vec<Rank>>> {
        None
    }
    fn invited(&self, _t: &str) -> Option<Rc<Vec<Pend>>> {
        None
    }
    fn role(&self, _r: &str) -> bool {
        false
    }
    fn pos(&self, _r: &str) -> Option<f64> {
        None
    }
    fn bits(&self, r: &str) -> Option<u32> {
        Some(self.st.bits(r).unwrap_or(0) & !self.off.get(r).copied().unwrap_or(0))
    }
    fn holds(&self, _t: &str) -> Held {
        self.kept.clone()
    }
    fn dev_has(&self, _a: &str, _v: &str) -> bool {
        false
    }
    fn revoked(&self, _v: &str) -> bool {
        false
    }
    fn code_issuer(&self, _c: &str) -> Option<Id> {
        None
    }
    fn adds_to(&self, _t: &str) -> Option<Rc<Vec<Pend>>> {
        None
    }
    fn consumed(&self, _g: &str) -> bool {
        false
    }
    fn code_ok(&self, _c: &str) -> bool {
        false
    }
    fn code_dead(&self, _c: &str) -> bool {
        false
    }
    fn timeout(&self, _t: &str) -> Option<f64> {
        None
    }
    fn admin(&self, _t: &str) -> Option<AdminFact> {
        self.admin
    }
    fn reader(&self) -> Option<&dyn ChanReader> {
        Some(self)
    }
}

impl ChanReader for AfterDenies<'_> {
    fn channel(&self, ch: &str) -> Option<C> {
        self.st.channel(ch)
    }
    fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
        self.st.overwrite(ch, subj)
    }
    fn rows(&self, subj: &str) -> Vec<(Id, C)> {
        self.st.rows(subj)
    }
}

impl ChanFacts for AfterDenies<'_> {
    fn channel_list(&self) -> Vec<(Id, C)> {
        self.st.channel_list()
    }
    fn overwrites_in(&self, ch: &str) -> Option<Vec<(Id, C)>> {
        self.st.overwrites_in(ch)
    }
}

/// What the author of a write holds after the concurrent denies: the facts, the rank and the
/// permissions.
pub struct Held2<'a> {
    pub facts: AfterDenies<'a>,
    pub me: Rank,
    pub perms: u32,
}

/// Apply concurrent role removals once, for both ACL registers and content at its signed
/// position.
pub fn after_role_denies<'a>(
    ix: &Ix,
    st: Rc<dyn Facts + 'a>,
    author: &str,
    conc: &dyn Fn(usize) -> bool,
) -> Held2<'a> {
    let held: Vec<Id> = st.holds(author).iter().cloned().collect();
    let mut lost: Vec<Id> = Vec::new();
    let mut off: FxMap<Id, u32> = FxMap::default();
    let mut down: FxMap<Id, f64> = FxMap::default();
    let everyone = js::id(EVERYONE);
    for x in held.iter().chain(std::iter::once(&everyone)) {
        for &d in list(&ix.role_named, x) {
            if !conc(d) {
                continue;
            }
            let de = &ix.ev[d];
            match &*de.t {
                "role_del" => lost.push(x.clone()),
                "role_bits" if !de.c.yes("on") => {
                    *off.entry(x.clone()).or_default() |= js::wire(de.c.get("bit"));
                }
                "role_move" if ix.is_d[d] => {
                    let pos = de.c.n("pos").unwrap_or(f64::NAN);
                    let cur = down.get(x).copied().unwrap_or(f64::INFINITY);
                    down.insert(x.clone(), js_min(cur, pos));
                }
                _ => {}
            }
        }
        for &d in list(&ix.revoke_ev, &format!("{author}|{x}")) {
            if conc(d) {
                lost.push(x.clone());
            }
        }
    }
    let kept: Set<Id> = held.into_iter().filter(|x| !lost.contains(x)).collect();
    let mut me = bot();
    for x in &kept {
        let pos = js_min(
            st.pos(x).unwrap_or(-1.0),
            down.get(x).copied().unwrap_or(f64::INFINITY),
        );
        let r = Rank(pos, x.clone());
        if gt(&r, &me) {
            me = r;
        }
    }
    let admin = st.admin(author);
    let kept_admin = admin.filter(|_| {
        !list(&ix.admin_ev, author)
            .iter()
            .any(|&d| ix.is_d[d] && conc(d))
    });
    let facts = AfterDenies {
        st,
        kept: Rc::new(kept),
        off,
        admin: kept_admin,
    };
    let perms = perms_q(&facts, author);
    Held2 {
        facts,
        me: match kept_admin {
            Some(_) => admin_rank(),
            None => me,
        },
        perms,
    }
}

/// JavaScript's `Math.min` of two numbers: NaN wins.
fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// What makes a view: its event set E, its void set and its effective denies, as predicates over
/// event indices.
pub trait Sets {
    fn in_e(&self, x: usize) -> bool;
    /// x ∈ void (only asked for x ∈ E)
    fn is_void(&self, x: usize) -> bool;
    /// x ∈ eff (only asked for x ∈ E)
    fn is_eff(&self, x: usize) -> bool;
    /// x ∈ X of the state this view belongs to (a rotation drops only devices a non-X event
    /// introduces)
    fn is_xv(&self, x: usize) -> bool;
    /// E's downset part (every event's past in it); the rest of E is `extra_e`.
    fn in_d(&self, x: usize) -> bool {
        self.in_e(x)
    }
    /// E holds no event of its downset part at or above `hi_e`.
    fn hi_e(&self, ix: &Ix) -> usize {
        ix.n
    }
    fn extra_e(&self) -> Vec<usize> {
        Vec::new()
    }
    /// The position a write sets.
    fn pos_at(&self, ix: &Ix, x: usize) -> f64 {
        ix.ev[x].c.n("pos").unwrap_or(f64::NAN)
    }
}

/// What a view has worked out, by key. A recorded state keeps its views' memo, so reading its
/// facts again reads what was worked out before.
#[derive(Default)]
pub struct Memo {
    ban: RefCell<FxMap<Id, bool>>,
    mem: RefCell<FxMap<Id, bool>>,
    role: RefCell<FxMap<Id, bool>>,
    bits: RefCell<FxMap<Id, Option<u32>>>,
    pos: RefCell<FxMap<Id, Option<f64>>>,
    holds: RefCell<FxMap<Id, Held>>,
    rev_c: RefCell<FxMap<Id, bool>>,
    dead: RefCell<FxMap<Id, bool>>,
    code_ok: RefCell<FxMap<Id, bool>>,
    adds: RefCell<FxMap<Id, Rc<Vec<Pend>>>>,
    cons: RefCell<FxMap<usize, bool>>,
    inv: RefCell<FxMap<Id, Rc<Vec<Pend>>>>,
    revoked: RefCell<FxMap<Id, bool>>,
}

fn memo<K, V: Clone>(m: &RefCell<FxMap<K, V>>, k: &str, make: impl FnOnce() -> V) -> V
where
    K: std::hash::Hash + Eq + std::borrow::Borrow<str> + From<Rc<str>>,
{
    if let Some(v) = m.borrow().get(k) {
        return v.clone();
    }
    let v = make();
    m.borrow_mut().insert(K::from(js::id(k)), v.clone());
    v
}

/// A view: an event set E, its void set and its effective denies over an index. Every fact is
/// computed from its key's event list and memoized for the view's life.
pub struct View<'a, S: Sets> {
    pub ix: &'a Ix,
    pub s: S,
    m: Rc<Memo>,
}

impl<'a, S: Sets> View<'a, S> {
    pub fn new(ix: &'a Ix, s: S) -> View<'a, S> {
        View::with_memo(ix, s, Rc::default())
    }

    /// A view that reads and adds to `m`, the memo of earlier views of the same sets.
    pub fn with_memo(ix: &'a Ix, s: S, m: Rc<Memo>) -> View<'a, S> {
        View { ix, s, m }
    }

    pub fn live(&self, x: usize) -> bool {
        self.s.in_e(x) && !self.s.is_void(x)
    }
    pub fn eff_in(&self, x: usize) -> bool {
        self.s.in_e(x) && self.s.is_eff(x)
    }
    fn lf(&self, x: usize) -> Rc<dyn Facts + 'a> {
        local_facts(self.ix, x)
    }

    pub fn ban(&self, t: &str) -> bool {
        memo(&self.m.ban, t, || {
            let ix = self.ix;
            list(&ix.ban_ev, t).iter().any(|&b| {
                if !self.eff_in(b) {
                    return false;
                }
                let kb = ix.k(b);
                !list(&ix.unban_ev, t)
                    .iter()
                    .any(|&u| self.live(u) && ix.before(b, u) && cmp(ix.k(u), kb) != Ordering::Less)
            })
        })
    }
    pub fn eff_ban_k(&self, t: &str) -> Option<Vec<Rank>> {
        let l = self.ix.ban_ev.get(t)?;
        let out: Vec<Rank> = l
            .iter()
            .filter(|&&b| self.eff_in(b))
            .map(|&b| self.ix.k(b).clone())
            .collect();
        (!out.is_empty()).then_some(out)
    }
    pub fn mem(&self, t: &str) -> bool {
        memo(&self.m.mem, t, || {
            if self.ban(t) {
                return false;
            }
            let ix = self.ix;
            let rem = list(&ix.rem_ev, t);
            list(&ix.mem_ev, t)
                .iter()
                .any(|&g| self.live(g) && rem.iter().all(|&r| !self.eff_in(r) || ix.before(r, g)))
        })
    }
    pub fn role(&self, r: &str) -> bool {
        memo(&self.m.role, r, || {
            self.ix.role_create.get(r).is_some_and(|&rc| self.live(rc))
                && !list(&self.ix.role_del, r).iter().any(|&d| self.eff_in(d))
        })
    }
    /// Bit(R, ·): per bit, clear-wins; defined for everyone and live roles only.
    pub fn bits(&self, r: &str) -> Option<u32> {
        memo(&self.m.bits, r, || {
            if r != EVERYONE && !self.role(r) {
                return None;
            }
            let mut v = 0;
            if let Some(m) = self.ix.bit_w.get(r) {
                for (b, l) in m {
                    if self.bit(l) {
                        v |= b;
                    }
                }
            }
            Some(v)
        })
    }
    /// Bit(R, b): the bit holds iff a live setter has every effective clear in its past. Two
    /// exact reads run step by step and the first to finish answers.
    fn bit(&self, l: &crate::reach::BitW) -> bool {
        race(|n| self.bit_top(l, n), |n| self.bit_chains(l, n))
    }
    fn is_clear(&self, x: usize) -> bool {
        let e = &self.ix.ev[x];
        &*e.t == "role_bits" && !e.c.yes("on")
    }
    /// Per chain: on each chain of its writes the latest live setter and the latest effective
    /// clear in E; the bit holds iff some setter has every clear in its past.
    fn bit_chains(&self, l: &crate::reach::BitW, mut limit: i64) -> Option<bool> {
        let ix = self.ix;
        let ch = ix.bit_chains(l);
        let runs = &ch.runs;
        let genesis = ix.genesis;
        let mut s: Vec<Option<usize>> = vec![None; runs.len()];
        let mut c: Vec<Option<usize>> = vec![None; runs.len()];
        for (r, run) in runs.iter().enumerate() {
            let p = first_true(0, run.len(), |j| !self.s.in_d(run[j]));
            let mut k = p;
            while k > 0 && (s[r].is_none() || c[r].is_none()) {
                k -= 1;
                let x = run[k];
                if self.is_clear(x) {
                    if c[r].is_none() && self.s.is_eff(x) {
                        c[r] = Some(x);
                    }
                } else if s[r].is_none() && (Some(x) == genesis || !self.s.is_void(x)) {
                    s[r] = Some(x);
                }
                limit -= 1;
                if limit < 0 {
                    return None;
                }
            }
            if p == 0 && Some(run[0]) == genesis && s[r].is_none() {
                s[r] = genesis;
            }
        }
        for x in self.s.extra_e() {
            let Some(&r) = ch.of.get(&x) else { continue };
            if self.s.in_d(x) {
                continue;
            }
            if self.is_clear(x) {
                if self.s.is_eff(x) && c[r].is_none_or(|c| x > c) {
                    c[r] = Some(x);
                }
            } else if !self.s.is_void(x) && s[r].is_none_or(|s| x > s) {
                s[r] = Some(x);
            }
        }
        Some(
            s.iter()
                .flatten()
                .any(|&sk| c.iter().flatten().all(|&cr| ix.has(sk, cr))),
        )
    }
    /// From the top down: before the newest effective clear, the live setters, stopping at a
    /// covering one (the bit is set); from that clear on, the maximal effective clears, stopping
    /// at a covering one; then the bit holds iff a collected setter has every collected clear in
    /// its past.
    fn bit_top(&self, l: &crate::reach::BitW, mut limit: i64) -> Option<bool> {
        let ix = self.ix;
        let ws = &l.w;
        let cov = ix.bit_cov(l);
        let hi = self.s.hi_e(ix);
        let mut t = Top::default();
        let a = first_true(0, ws.len(), |j| ws[j] >= hi);
        if a < ws.len() {
            let mut ex: Vec<usize> = self.s.extra_e().into_iter().filter(|&x| x >= hi).collect();
            ex.sort_unstable_by(|p, q| q.cmp(p));
            for x in ex {
                let k = first_true(a, ws.len(), |j| ws[j] >= x);
                if k < ws.len() && ws[k] == x {
                    self.visit(&mut t, x, cov[k]);
                }
                if t.stop {
                    break;
                }
            }
        }
        let mut k = a;
        while k > 0 && !t.stop {
            k -= 1;
            self.visit(&mut t, ws[k], cov[k]);
            limit -= 1;
            if limit < 0 && !t.stop {
                return None;
            }
        }
        if !t.stop && a == 0 && !ws.is_empty() && Some(ws[0]) == ix.genesis {
            self.visit(&mut t, ws[0], cov[0]);
        }
        if let Some(r) = t.res {
            return Some(r);
        }
        if !t.late {
            return Some(!t.sets.is_empty());
        }
        Some(t.sets.iter().any(|&x| t.clrs.iter().all(|&c| ix.has(x, c))))
    }
    fn visit(&self, t: &mut Top, x: usize, covers: bool) {
        let ix = self.ix;
        if self.is_clear(x) {
            if !self.eff_in(x) {
                return;
            }
            if !t.late {
                t.late = true;
                if t.sets.is_empty() {
                    t.res = Some(false);
                    t.stop = true;
                    return;
                }
            }
            if !t.clrs.iter().any(|&y| ix.has(y, x)) {
                t.clrs.push(x);
            }
            if covers {
                t.stop = true;
            }
        } else if !t.late && (&*ix.ev[x].t == "genesis" || self.live(x)) {
            t.sets.push(x);
            if covers {
                t.res = Some(true);
                t.stop = true;
            }
        }
    }
    /// A position write of `r` in this view: a live create, a live G move, an effective move.
    pub fn is_pos_write(&self, x: usize, r: &str) -> bool {
        let e = &self.ix.ev[x];
        if !self.s.in_e(x) {
            return false;
        }
        if &*e.t == "role_create" {
            return &*e.id == r && !self.s.is_void(x);
        }
        self.s.is_eff(x) || (!self.s.is_void(x) && self.ix.rec[x].cls == rules::Cls::G)
    }
    /// Pos(R): the best of the register's maximal counted writes. Raced as Bit is.
    pub fn pos(&self, r: &str) -> Option<f64> {
        memo(&self.m.pos, r, || {
            let ix = self.ix;
            if ix.pos_w.get(r).is_none_or(Vec::is_empty) {
                return None;
            }
            let best = race(|n| self.pos_top(r, n), |n| self.pos_chains(r, n));
            best.map(|b| self.s.pos_at(ix, b))
        })
    }
    /// Per chain: on each chain of R's position writes the latest one counted in this view; the
    /// maximal of those are the register's maximal writes.
    fn pos_chains(&self, r: &str, mut limit: i64) -> Option<Option<usize>> {
        let ix = self.ix;
        let ch = ix.pos_chains(r);
        let runs = &ch.runs;
        let mut m: Vec<Option<usize>> = vec![None; runs.len()];
        for (q, run) in runs.iter().enumerate() {
            let p = first_true(0, run.len(), |j| !self.s.in_d(run[j]));
            let mut k = p;
            while k > 0 {
                k -= 1;
                if self.is_pos_write(run[k], r) {
                    m[q] = Some(run[k]);
                    break;
                }
                limit -= 1;
                if limit < 0 {
                    return None;
                }
            }
        }
        for x in self.s.extra_e() {
            if let Some(&q) = ch.of.get(&x)
                && !self.s.in_d(x)
                && m[q].is_none_or(|w| x > w)
                && self.is_pos_write(x, r)
            {
                m[q] = Some(x);
            }
        }
        let mut best: Option<usize> = None;
        for (q, w) in m.iter().enumerate() {
            let Some(w) = *w else { continue };
            let max = !m
                .iter()
                .enumerate()
                .any(|(o, x)| o != q && x.is_some_and(|x| ix.has(x, w)));
            if max && best.is_none_or(|b| self.beats(w, b)) {
                best = Some(w);
            }
        }
        Some(best)
    }
    /// From the top down, stopping at the first maximal write that has every earlier write of R
    /// in its past.
    fn pos_top(&self, r: &str, mut limit: i64) -> Option<Option<usize>> {
        let ix = self.ix;
        let ws = list(&ix.pos_w, r);
        let cov = ix.pos_cov(r);
        let hi = self.s.hi_e(ix);
        let mut maxes: Vec<usize> = Vec::new();
        let mut best: Option<usize> = None;
        let mut consider = |w: usize, maxes: &mut Vec<usize>| {
            if maxes.iter().any(|&m| ix.has(m, w)) {
                return false;
            }
            maxes.push(w);
            if best.is_none_or(|b| self.beats(w, b)) {
                best = Some(w);
            }
            true
        };
        let a = first_true(0, ws.len(), |j| ws[j] >= hi);
        let mut stop = false;
        if a < ws.len() {
            let mut ex: Vec<usize> = self.s.extra_e().into_iter().filter(|&x| x >= hi).collect();
            ex.sort_unstable_by(|p, q| q.cmp(p));
            for x in ex {
                let k = first_true(a, ws.len(), |j| ws[j] >= x);
                if k < ws.len()
                    && ws[k] == x
                    && self.is_pos_write(x, r)
                    && consider(x, &mut maxes)
                    && cov[k]
                {
                    stop = true;
                    break;
                }
            }
        }
        let mut k = a;
        while k > 0 && !stop {
            k -= 1;
            if self.is_pos_write(ws[k], r) && consider(ws[k], &mut maxes) && cov[k] {
                stop = true;
            }
            limit -= 1;
            if limit < 0 && !stop {
                return None;
            }
        }
        Some(best)
    }
    fn beats(&self, w: usize, w2: usize) -> bool {
        let ix = self.ix;
        let c = cmp(ix.k(w), ix.k(w2));
        if c != Ordering::Equal {
            return c == Ordering::Greater;
        }
        let p = self.s.pos_at(ix, w);
        let p2 = self.s.pos_at(ix, w2);
        p < p2 || (p == p2 && js::lt(&ix.ids[w], &ix.ids[w2]))
    }
    /// Forgets Pos(R) (a probe changed the position of its extra write).
    pub fn reset_pos(&self, r: &str) {
        self.m.pos.borrow_mut().remove(r);
    }
    pub fn holds(&self, t: &str) -> Held {
        memo(&self.m.holds, t, || {
            let mut v: Set<Id> = Set::default();
            if self.mem(t) {
                let ix = self.ix;
                let rem = list(&ix.rem_ev, t);
                if let Some(ever) = ix.ever_held.get(t) {
                    for r in ever {
                        if !self.role(r) {
                            continue;
                        }
                        let key = format!("{t}|{r}");
                        let revs = list(&ix.revoke_ev, &key);
                        let held = list(&ix.assign_ev, &key).iter().any(|&g| {
                            self.live(g)
                                && revs.iter().all(|&x| !self.eff_in(x) || ix.before(x, g))
                                && rem.iter().all(|&x| !self.eff_in(x) || ix.before(x, g))
                        });
                        if held {
                            v.insert(r.clone());
                        }
                    }
                }
            }
            Rc::new(v)
        })
    }
    pub fn perms(&self, p: &str) -> u32 {
        if self.ix.owners.contains(p) {
            return ALL;
        }
        if self.admin_of(p).is_some() {
            return perms_q(self, p);
        }
        let mut m = self.bits(EVERYONE).unwrap_or(0);
        for r in self.holds(p).iter() {
            m |= self.bits(r).unwrap_or(0);
        }
        m
    }
    pub fn rank_of(&self, r: &str) -> Rank {
        match r == EVERYONE {
            true => bot(),
            false => Rank(self.pos(r).unwrap_or(-1.0), js::id(r)),
        }
    }
    pub fn rank(&self, p: &str) -> Rank {
        if self.ix.owners.contains(p) {
            return top();
        }
        if !self.mem(p) {
            return neg();
        }
        if self.admin_of(p).is_some() {
            return admin_rank();
        }
        let mut r = bot();
        for role in self.holds(p).iter() {
            let q = self.rank_of(role);
            if gt(&q, &r) {
                r = q;
            }
        }
        r
    }
    pub fn code_issuer(&self, c: &str) -> Option<Id> {
        let &x = self.ix.code_ev.get(c)?;
        self.s.in_e(x).then(|| self.ix.ev[x].a.clone())
    }
    pub fn revoked_c(&self, c: &str) -> bool {
        memo(&self.m.rev_c, c, || {
            list(&self.ix.code_rev, c).iter().any(|&r| self.eff_in(r))
        })
    }
    pub fn code_dead(&self, c: &str) -> bool {
        memo(&self.m.dead, c, || {
            self.ix.code_ev.get(c).is_some_and(|&x| {
                self.live(x) && self.ix.death_list(c).iter().any(|&y| self.live(y))
            })
        })
    }
    pub fn code_ok(&self, c: &str) -> bool {
        memo(&self.m.code_ok, c, || {
            let Some(&x) = self.ix.code_ev.get(c) else {
                return false;
            };
            if !self.live(x) || self.revoked_c(c) {
                return false;
            }
            let iss = self.ix.ev[x].a.clone();
            self.mem(&iss) && self.perms(&iss) & INVITE != 0
        })
    }
    pub fn has_code(&self, c: &str) -> bool {
        self.code_ok(c) && !self.code_dead(c)
    }
    pub fn adds_to(&self, t: &str) -> Rc<Vec<Pend>> {
        memo(&self.m.adds, t, || {
            let ix = self.ix;
            let un = list(&ix.uninv_ev, t);
            let mut v = Vec::new();
            for &g in list(&ix.add_ev, t) {
                if !self.live(g) {
                    continue;
                }
                if !un.iter().all(|&u| !self.eff_in(u) || ix.before(u, g)) {
                    continue;
                }
                let e = &ix.ev[g];
                v.push(Pend {
                    id: e.id.clone(),
                    a: e.a.clone(),
                    dev: e.dev.clone(),
                    k: ix.k(g).clone(),
                    code: e.c.s("code").map(js::id),
                });
            }
            Rc::new(v)
        })
    }
    /// Add g (to T) is consumed: it passes the uninvite filter and a live join by T has it in
    /// its past.
    pub fn consumed_idx(&self, g: usize) -> bool {
        if let Some(v) = self.m.cons.borrow().get(&g) {
            return *v;
        }
        let ix = self.ix;
        let t = ix.ev[g].c.s("to").unwrap_or("").to_string();
        let v = self.adds_to(&t).iter().any(|p| p.id == ix.ids[g])
            && list(&ix.join_ev, &t)
                .iter()
                .any(|&j| self.live(j) && ix.before(g, j));
        self.m.cons.borrow_mut().insert(g, v);
        v
    }
    pub fn invited(&self, t: &str) -> Rc<Vec<Pend>> {
        memo(&self.m.inv, t, || {
            let mut v = Vec::new();
            for p in self.adds_to(t).iter() {
                let at = *self.ix.at.get(&p.id).expect("adds are indexed");
                if self.consumed_idx(at) {
                    continue;
                }
                if p.code.as_deref().is_some_and(|c| !self.has_code(c)) {
                    continue;
                }
                v.push(p.clone());
            }
            Rc::new(v)
        })
    }
    /// v ∈ revoked: an effective device_revoke of v, or an effective primary_rotate that drops v.
    pub fn revoked(&self, v: &str) -> bool {
        memo(&self.m.revoked, v, || {
            let ix = self.ix;
            if list(&ix.dev_rev_ev, v).iter().any(|&d| self.eff_in(d)) {
                return true;
            }
            for &x in list(&ix.intro_ev, v) {
                if !self.s.in_e(x) || self.s.is_xv(x) {
                    continue;
                }
                let xa = &ix.ev[x].a;
                for &rr in list(&ix.rot_by, xa) {
                    if rr == x || !self.eff_in(rr) || ix.before(rr, x) {
                        continue;
                    }
                    if introduces(&ix.ev[rr]).iter().any(|d| &**d == v) {
                        continue;
                    }
                    return true;
                }
            }
            false
        })
    }
    pub fn dev_has(&self, a: &str, v: &str) -> bool {
        list(&self.ix.intro_ev, v)
            .iter()
            .any(|&x| &*self.ix.ev[x].a == a && self.live(x))
            && !self.revoked(v)
    }

    /// The maximal live writes of a register and the winner: the most senior k(w), then the
    /// lowest id.
    pub fn register(&self, ws: &[usize]) -> Option<(usize, Vec<usize>)> {
        let live: Vec<usize> = ws.iter().copied().filter(|&x| self.live(x)).collect();
        register_of(self.ix, &live)
    }
    pub fn rules(&self) -> Option<i64> {
        self.ix.rules()
    }
    /// When `t`'s timeout in force ends.
    pub fn timeout_of(&self, t: &str) -> Option<f64> {
        let w = timeout_write(self.ix, t, &|x| self.live(x), &|x| self.eff_in(x))?;
        Some(timeout_end(self.ix.ev[w].ts, &self.ix.ev[w].c))
    }
    /// `t`'s admin, while `t` is a member.
    pub fn admin_of(&self, t: &str) -> Option<AdminFact> {
        if !self.mem(t) {
            return None;
        }
        admin_write(self.ix, t, &|x| self.live(x), &|x| self.eff_in(x))
    }
    /// `t`'s latest profile write. One whose author, in its own admission state, may not set a
    /// room profile under the room's rules shows nothing set for the room: it reads as a write of
    /// no membership.
    pub fn profile_of(&self, t: &str) -> Option<C> {
        let ix = self.ix;
        let (win, _) = self.register(list(&ix.profile_by, t))?;
        let c = ix.ev[win].c.clone();
        if changes_profile(ix.rules(), &*self.lf(win), t) {
            return Some(c);
        }
        let mut rest = (*c).clone();
        rest.remove("in");
        Some(Rc::new(rest))
    }
    pub fn setting(&self) -> Option<C> {
        let ix = self.ix;
        let (win, maxes) = self.register(&ix.settings_ev)?;
        let c = ix.ev[win].c.clone();
        let joined = |h: Option<&Value>| h.is_some_and(|h| h.as_str() != Some("shared"));
        if maxes.iter().any(|&x| joined(ix.ev[x].c.get("history"))) {
            let mut out = (*c).clone();
            out.insert("history".into(), Value::String("joined".into()));
            return Some(Rc::new(out));
        }
        Some(c)
    }
    /// A separate register. Concurrent writes cannot turn off or lengthen a shorter live timer,
    /// and a malformed extension field has no effect.
    fn with_timer(&self, c: Content, writes: &[usize]) -> Content {
        let ix = self.ix;
        let read = |x: usize| ix.ev[x].c.get("disappear_seconds").and_then(Value::as_f64);
        let valid: Vec<usize> = writes
            .iter()
            .copied()
            .filter(|&x| read(x).is_some_and(valid_setting))
            .collect();
        let seconds = self.register(&valid).map_or(0, |(_, maxes)| {
            post_timer(Some(0.0), maxes.iter().map(|&x| read(x)))
        });
        let mut c = c;
        if seconds != 0 {
            c.insert("disappear_seconds".into(), Value::from(seconds));
            return c;
        }
        c.remove("disappear_seconds");
        c
    }
    pub fn channel(&self, id: &str) -> Option<C> {
        let ix = self.ix;
        let writes = list(&ix.channel_ev, id);
        let (win, maxes) = self.register(writes)?;
        let cs: Vec<&Content> = maxes.iter().map(|&x| &*ix.ev[x].c).collect();
        let mut out: Content = (*ix.ev[win].c).clone();
        for f in ["restrict_view", "restrict_send", "gone", "sensitive"] {
            if cs.iter().any(|c| c.yes(f)) {
                out.insert(f.into(), Value::Bool(true));
            }
        }
        if text_only_rules(ix.rules()) && cs.iter().any(|c| c.yes("text_only")) {
            out.insert("text_only".into(), Value::Bool(true));
        }
        let slow = cs
            .iter()
            .map(|c| c.get("slow").and_then(int_of).unwrap_or(0))
            .fold(0, i64::max);
        if slow > 0 {
            out.insert("slow".into(), Value::from(slow));
        }
        out.remove("userLimit");
        if out.get("kind").and_then(Value::as_str) == Some("voice") {
            let limit_ok = |c: &Content| {
                c.s("kind") == Some("voice")
                    && c.get("userLimit")
                        .and_then(int_of)
                        .is_some_and(|n| user_limit_ok(n, USER_LIMIT_MAX))
            };
            let limited: Vec<usize> = writes
                .iter()
                .copied()
                .filter(|&x| limit_ok(&ix.ev[x].c))
                .collect();
            if let Some((_, maxes)) = self.register(&limited) {
                // Concurrent limits keep the tighter positive one. A later explicit zero
                // releases it.
                let positive = maxes
                    .iter()
                    .filter_map(|&x| ix.ev[x].c.get("userLimit").and_then(int_of))
                    .filter(|n| *n > 0)
                    .min();
                if let Some(n) = positive {
                    out.insert("userLimit".into(), Value::from(n));
                }
            }
            out.remove("disappear_seconds");
            return Some(Rc::new(out));
        }
        let texts: Vec<usize> = writes
            .iter()
            .copied()
            .filter(|&x| ix.ev[x].c.s("kind") != Some("voice"))
            .collect();
        Some(Rc::new(self.with_timer(out, &texts)))
    }
    /// RoleMeta(R): the register over the live writes whose authority holds in their own
    /// admission state and still holds after the effective denies concurrent with them that act
    /// on their author's roles (a demoted moderator's concurrent rename doesn't count).
    pub fn role_meta_of(&self, r: &str) -> Option<C> {
        let ix = self.ix;
        let ws: Vec<usize> = list(&ix.role_meta_ev, r)
            .iter()
            .copied()
            .filter(|&x| role_meta_ok(&ix.ev[x], &*self.lf(x)) && !self.role_meta_denied(x))
            .collect();
        let (win, _) = self.register(&ws)?;
        let mut meta = self.with_timer((*ix.ev[win].c).clone(), &ws);
        let mentions: Vec<usize> = ws
            .iter()
            .copied()
            .filter(|&x| {
                let e = &ix.ev[x];
                let Some(ment) = e.c.b("ment") else {
                    return false;
                };
                // Turning this on lets other members ping the role. Someone who may only edit
                // its appearance can preserve or turn off that grant.
                !ment
                    || (perms_q(&*self.lf(x), &e.a) & MENTION != 0
                        && !self.meta_denied(x, MENTION, None))
            })
            .collect();
        let ment = self
            .register(&mentions)
            .map(|(w, _)| ix.ev[w].c.yes("ment"));
        if meta.b("ment") == ment && !(ment.is_none() && meta.has("ment")) {
            return Some(Rc::new(meta));
        }
        match ment {
            Some(m) => {
                meta.insert("ment".into(), Value::Bool(m));
            }
            None => {
                meta.remove("ment");
            }
        }
        Some(Rc::new(meta))
    }
    fn meta_register(&self, evs: &[usize], ok: Authority, bit: u32) -> Option<C> {
        let ix = self.ix;
        let ws: Vec<usize> = evs
            .iter()
            .copied()
            .filter(|&x| ok(&ix.ev[x], &*self.lf(x)) && !self.meta_denied(x, bit, None))
            .collect();
        self.register(&ws).map(|(w, _)| ix.ev[w].c.clone())
    }
    /// ProfileMode: the register over the live `profile_mode` writes whose authority holds in
    /// their own admission state and after the denies concurrent with them.
    pub fn profile_mode_of(&self) -> Option<C> {
        self.meta_register(&self.ix.profile_mode_ev, profile_mode_ok, SERVER)
    }
    pub fn about_of(&self) -> Option<C> {
        self.meta_register(&self.ix.about_ev, about_ok, SERVER)
    }
    pub fn member_list_of(&self) -> Option<C> {
        self.meta_register(&self.ix.member_list_ev, member_list_ok, SERVER)
    }
    pub fn colors_of(&self) -> Option<C> {
        self.meta_register(&self.ix.colors_ev, colors_ok, SERVER)
    }
    pub fn join_mode_of(&self) -> Option<C> {
        self.meta_register(&self.ix.join_mode_ev, join_mode_ok, SERVER)
    }
    pub fn joins_of(&self) -> Option<C> {
        self.meta_register(&self.ix.joins_ev, joins_ok, SERVER)
    }
    pub fn files_of(&self) -> Option<C> {
        self.meta_register(&self.ix.files_ev, files_ok, SERVER)
    }
    pub fn auto_state_of(&self) -> Option<C> {
        let ix = self.ix;
        let ws: Vec<usize> = ix
            .auto_state_ev
            .iter()
            .copied()
            .filter(|&x| {
                let facts = self.lf(x);
                auto_state_ok(&ix.ev[x], &*facts)
                    && !self.meta_denied(x, automation_manager_bits(facts.rules()), None)
            })
            .collect();
        self.register(&ws).map(|(w, _)| ix.ev[w].c.clone())
    }
    pub fn visitors_of(&self) -> Option<C> {
        self.meta_register(&self.ix.visitors_ev, visitors_ok, SERVER)
    }
    /// Features: the register over the live `features` (or a channel's `chfeatures`) writes that
    /// are well formed and whose authority holds in their own admission state and after the
    /// denies concurrent with them. Concurrent latest writes are read together, `false` winning
    /// per key.
    pub fn features_of(&self, ch: Option<&str>) -> Option<C> {
        let ix = self.ix;
        let (events, authority, right): (&[usize], Authority, u32) = match ch {
            None => (&ix.features_ev, features_ok, SERVER),
            Some(ch) => (list(&ix.channel_features_ev, ch), channel_meta_ok, CHANNELS),
        };
        let ws: Vec<usize> = events
            .iter()
            .copied()
            .filter(|&x| {
                switch_map(Some(&ix.ev[x].c)).is_some()
                    && authority(&ix.ev[x], &*self.lf(x))
                    && !self.meta_denied(x, right, None)
            })
            .collect();
        read_switches(&ws, |n| &*ix.ev[n].c, |rows| self.register(rows)).map(Rc::new)
    }
    /// ProfileReset(T): the live `profile_reset` writes naming T whose authority holds in their
    /// own admission state and after the denies concurrent with them, and that came after the
    /// join T's membership started with. Each clears the parts it lists of T's latest profile
    /// write that carries them, unless that write came after it. The latest that carries a lock
    /// end sets the lock: while it runs, the parts it lists don't show, and neither does a part
    /// of T's profile write that differs from T's latest write before the lock.
    pub fn profile_reset_of(&self, t: &str) -> Option<ResetFact> {
        let ix = self.ix;
        let all = ix.profile_reset_ev.get(t)?;
        if !self.mem(t) {
            return None;
        }
        let bit = reset_bit(ix.rules());
        let rem = list(&ix.rem_ev, t);
        let joins: Vec<usize> = list(&ix.mem_ev, t)
            .iter()
            .copied()
            .filter(|&g| self.live(g) && rem.iter().all(|&r| !self.eff_in(r) || ix.before(r, g)))
            .collect();
        let rs: Vec<usize> = all
            .iter()
            .copied()
            .filter(|&x| {
                let st = self.lf(x);
                self.live(x)
                    && reset_content_ok(&ix.ev[x].c)
                    && profile_reset_ok(&ix.ev[x], &*st, bit)
                    && !self.meta_denied(x, bit, Some(&rank(&*st, t)))
                    && joins.iter().any(|&g| ix.before(g, x))
            })
            .collect();
        let (last, _) = self.register(&rs)?;
        let ws = list(&ix.profile_by, t);
        let read: RefCell<FxMap<usize, Rc<RoomExtras>>> = RefCell::default();
        let extras = |x: usize| {
            if let Some(e) = read.borrow().get(&x) {
                return e.clone();
            }
            let e = Rc::new(room_extras(&ix.ev[x].c));
            read.borrow_mut().insert(x, e.clone());
            e
        };
        let listed = |x: usize| reset_fields(ix.ev[x].c.get("fields")).unwrap_or_default();
        let hide: Vec<&'static str> = RESET_FIELDS
            .into_iter()
            .filter(|f| {
                let carriers: Vec<usize> = ws
                    .iter()
                    .copied()
                    .filter(|&x| part_of(&extras(x), f).is_some())
                    .collect();
                let Some((w, _)) = self.register(&carriers) else {
                    return false;
                };
                rs.iter()
                    .any(|&x| !ix.before(x, w) && listed(x).contains(f))
            })
            .collect();
        let mut out = ResetFact {
            last: ix.ids[last].clone(),
            hide,
            lock: None,
        };
        let locks: Vec<usize> = rs
            .iter()
            .copied()
            .filter(|&x| reset_until(ix.ev[x].c.get("until")).is_some_and(|u| u.is_some()))
            .collect();
        if let Some((lock, _)) = self.register(&locks)
            && let Some(Some(until)) = reset_until(ix.ev[lock].c.get("until"))
            && until != 0
        {
            let w = self.register(ws).map(|r| r.0);
            let before: Vec<usize> = ws.iter().copied().filter(|&x| ix.before(x, lock)).collect();
            let p = self.register(&before).map(|r| r.0);
            let then = match (p, w) {
                (Some(p), Some(w)) if ix.ev[p].c.get("in") == ix.ev[w].c.get("in") => {
                    (*extras(p)).clone()
                }
                _ => RoomExtras::default(),
            };
            let since = w.map_or(Vec::new(), |w| changed_parts(&extras(w), &then));
            let fields = listed(lock);
            out.lock = Some((
                until,
                RESET_FIELDS
                    .into_iter()
                    .filter(|f| fields.contains(f) || since.contains(f))
                    .collect(),
            ));
        }
        Some(out)
    }
    /// Category(id) (`category`): a register whose authority is Manage channels. A category
    /// deleted by one of the concurrent latest writes stays deleted. An id that names a channel,
    /// now or before, is never a category.
    pub fn category_of(&self, id: &str) -> Option<C> {
        if self.ix.channel_ev.contains_key(id) {
            return None;
        }
        let (win, maxes) = self.channel_meta(self.ix.category_ev.get(id))?;
        Some(gone_kept(&self.ix.ev[win].c, &maxes, self.ix))
    }
    pub fn intake_of(&self, ch: &str) -> Option<C> {
        self.channel_register(self.ix.intake_ev.get(ch))
            .map(|x| self.ix.ev[x].c.clone())
    }
    pub fn annc_of(&self, ch: &str) -> Option<C> {
        self.channel_register(self.ix.annc_ev.get(ch))
            .map(|x| self.ix.ev[x].c.clone())
    }
    /// Forum settings are stored as signed, chunked channel configuration writes. Read only
    /// complete writes whose author still holds ManageChannels, then apply the same register
    /// winner to each configuration part as the web client.
    pub fn forum_of(&self, ch: &str) -> Option<C> {
        if self.channel(ch)?.s("kind") != Some("forum") {
            return None;
        }
        #[derive(Default)]
        struct Group {
            part: String,
            n: usize,
            chunks: FxMap<usize, (usize, String, i64, Value)>,
            bad: bool,
        }
        struct Candidate {
            index: usize,
            value: Value,
        }
        let mut groups: FxMap<(String, String, String), Group> = FxMap::default();
        for &index in list(&self.ix.forum_config_ev, ch) {
            if !self.live(index) {
                continue;
            }
            let e = &self.ix.ev[index];
            let facts = self.lf(index);
            if !facts.mem(&e.a)
                || perms_q(&*facts, &e.a) & CHANNELS == 0
                || self.meta_denied(index, CHANNELS, None)
            {
                continue;
            }
            let Some(part) = e.c.s("part") else { continue };
            let max = if part == "base" {
                1
            } else if part == "tags" {
                4
            } else if part == "guide" {
                5
            } else if part.strip_prefix("tpl:").is_some_and(|t| {
                matches!(
                    t,
                    "discussion" | "question" | "announcement" | "poll" | "media" | "link"
                )
            }) {
                3
            } else {
                continue;
            };
            let Some(rev) = e.c.s("rev").filter(|r| r.encode_utf16().count() == 11) else {
                continue;
            };
            let Some(n) = e.c.i("n").and_then(|n| usize::try_from(n).ok()) else {
                continue;
            };
            let Some(i) = e.c.i("i").and_then(|i| usize::try_from(i).ok()) else {
                continue;
            };
            if n == 0 || n > max || i >= n || !e.c.has("v") {
                continue;
            }
            let key = (e.a.to_string(), part.to_string(), rev.to_string());
            let group = groups.entry(key).or_insert_with(|| Group {
                part: part.to_string(),
                n,
                ..Group::default()
            });
            if group.n != n || group.chunks.contains_key(&i) {
                group.bad = true;
            } else {
                group.chunks.insert(
                    i,
                    (
                        index,
                        e.dev.to_string(),
                        e.seq,
                        e.c.get("v").cloned().unwrap(),
                    ),
                );
            }
        }
        let mut by_part: FxMap<String, Vec<Candidate>> = FxMap::default();
        for group in groups.into_values() {
            if group.bad || group.chunks.len() != group.n {
                continue;
            }
            let mut all = Vec::with_capacity(group.n);
            for i in 0..group.n {
                let Some(row) = group.chunks.get(&i) else {
                    all.clear();
                    break;
                };
                all.push(row);
            }
            if all.is_empty() || all.windows(2).any(|w| w[0].1 != w[1].1 || w[0].2 >= w[1].2) {
                continue;
            }
            let value = if group.part == "base" {
                if !all[0].3.is_object() {
                    continue;
                }
                all[0].3.clone()
            } else if group.part == "tags" {
                let mut out = Vec::new();
                for row in &all {
                    let Some(xs) = row.3.as_array() else {
                        out.clear();
                        break;
                    };
                    out.extend(xs.iter().cloned());
                }
                Value::Array(out)
            } else {
                let mut out = String::new();
                for row in &all {
                    let Some(s) = row.3.as_str() else {
                        out.clear();
                        break;
                    };
                    out.push_str(s);
                }
                Value::String(out)
            };
            by_part.entry(group.part).or_default().push(Candidate {
                index: all[0].0,
                value,
            });
        }
        let mut parts: FxMap<String, Value> = FxMap::default();
        for (part, candidates) in by_part {
            let indexes: Vec<usize> = candidates.iter().map(|c| c.index).collect();
            let Some((winner, _)) = self.register(&indexes) else {
                continue;
            };
            if let Some(c) = candidates.into_iter().find(|c| c.index == winner) {
                parts.insert(part, c.value);
            }
        }
        let base = parts
            .get("base")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let valid_types = [
            "discussion",
            "question",
            "announcement",
            "poll",
            "media",
            "link",
        ];
        let mut types: Vec<Value> = base
            .get("types")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|v| v.as_str().is_some_and(|t| valid_types.contains(&t)))
            .cloned()
            .collect();
        types.dedup();
        if types.is_empty() {
            types.push(Value::String("discussion".into()));
        }
        let votes = match base.get("votes").and_then(Value::as_str) {
            Some("up") | Some("updown") => base.get("votes").unwrap().clone(),
            _ => Value::String("off".into()),
        };
        let sort = match base.get("sort").and_then(Value::as_str) {
            Some("new") | Some("replies") | Some("activity") | Some("top") | Some("hot") => {
                base.get("sort").unwrap().clone()
            }
            _ => Value::String("activity".into()),
        };
        let sort = if votes == Value::String("off".into())
            && matches!(sort.as_str(), Some("top" | "hot"))
        {
            Value::String("activity".into())
        } else {
            sort
        };
        let default_type = base
            .get("default_type")
            .and_then(Value::as_str)
            .filter(|t| types.iter().any(|v| v.as_str() == Some(*t)))
            .map_or_else(|| types[0].clone(), |t| Value::String(t.into()));
        let mut templates = Content::default();
        for t in valid_types {
            if let Some(Value::String(body)) = parts.get(&format!("tpl:{t}")) {
                if !body.is_empty() {
                    templates.insert(t.into(), Value::String(body.clone()));
                }
            }
        }
        let tags = parts
            .get("tags")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let archive = base
            .get("archive_after")
            .and_then(Value::as_i64)
            .filter(|n| [0, 3600, 86400, 259200, 604800, 2592000].contains(n))
            .unwrap_or(259200);
        let close = base
            .get("close_solved_after")
            .and_then(Value::as_i64)
            .filter(|n| (3600..=2592000).contains(n))
            .unwrap_or(0);
        let mut out = Content::default();
        out.insert(
            "guidelines".into(),
            parts
                .get("guide")
                .cloned()
                .unwrap_or_else(|| Value::String(String::new())),
        );
        out.insert("tags".into(), tags);
        out.insert(
            "require_tag".into(),
            json!(base.get("require_tag").and_then(Value::as_bool) == Some(true)),
        );
        out.insert(
            "layout".into(),
            json!(
                if base.get("layout").and_then(Value::as_str) == Some("gallery") {
                    "gallery"
                } else {
                    "list"
                }
            ),
        );
        out.insert("sort".into(), sort);
        out.insert("votes".into(), votes);
        out.insert(
            "default_reaction".into(),
            base.get("default_reaction")
                .filter(|v| v.is_string())
                .cloned()
                .unwrap_or(Value::Null),
        );
        out.insert("types".into(), Value::Array(types));
        out.insert("templates".into(), Value::Object(templates));
        out.insert("default_type".into(), default_type);
        out.insert(
            "posting".into(),
            json!(match base.get("posting").and_then(Value::as_str) {
                Some("moderators") => "moderators",
                Some("roles") => "roles",
                _ => "members",
            }),
        );
        out.insert(
            "post_roles".into(),
            base.get("post_roles")
                .and_then(Value::as_array)
                .map_or_else(
                    || Value::Array(Vec::new()),
                    |xs| Value::Array(xs.iter().filter(|v| v.is_string()).cloned().collect()),
                ),
        );
        out.insert(
            "reply_slowmode".into(),
            json!(
                base.get("reply_slowmode")
                    .and_then(Value::as_i64)
                    .filter(|n| (0..=21600).contains(n))
                    .unwrap_or(0)
            ),
        );
        out.insert("archive_after".into(), json!(archive));
        out.insert("close_solved_after".into(), json!(close));
        out.insert(
            "hide_downloads".into(),
            json!(base.get("hide_downloads").and_then(Value::as_bool) == Some(true)),
        );
        out.insert(
            "auto_follow".into(),
            json!(base.get("auto_follow").and_then(Value::as_bool) != Some(false)),
        );
        Some(Rc::new(out))
    }
    fn by_time(&self, a: usize, b: usize) -> Ordering {
        let ix = self.ix;
        ix.ev[a]
            .ts
            .cmp(&ix.ev[b].ts)
            .then_with(|| js::cmp(&ix.ids[a], &ix.ids[b]))
    }
    /// A follow id names one original source. A destination manager can move the follow or take
    /// ownership. Only its original writer or a channel manager can remove a source-side entry.
    /// A signed removal closes this id.
    fn follow_write(&self, xs: &[usize], source: bool) -> Option<usize> {
        let ix = self.ix;
        let mut valid: Vec<usize> = Vec::new();
        for &x in xs {
            if !self.live(x) {
                continue;
            }
            let e = &ix.ev[x];
            let c = &*e.c;
            let facts = self.lf(x);
            let Some(chid) = c.s("ch") else { continue };
            let ok = match source {
                true => reg::valid_follower(c),
                false => reg::valid_follow(c),
            };
            if !ok || !facts.mem(&e.a) {
                continue;
            }
            let Some(ch) = facts.channel(chid) else {
                continue;
            };
            if truthy(ch.get("gone")) || ch.get("kind").is_some_and(|k| k.as_str() != Some("text"))
            {
                continue;
            }
            let previous = valid
                .iter()
                .copied()
                .filter(|&i| ix.before(i, x))
                .max_by(|&a, &b| self.by_time(a, b));
            let prior = previous.map(|p| &ix.ev[p]);
            let gone = truthy(c.get("gone"));
            if prior.is_some_and(|p| truthy(p.c.get("gone")))
                || (gone && prior.is_none_or(|p| c.get("ch") != p.c.get("ch")))
            {
                continue;
            }
            if source {
                let manager =
                    perms_q(&*facts, &e.a) & CHANNELS != 0 && !self.meta_denied(x, CHANNELS, None);
                let mine = prior.is_none_or(|p| p.a == e.a && p.c.get("ch") == c.get("ch"));
                if !(mine && can_view(&*facts, &e.a, chid, None)) && !(gone && manager) {
                    continue;
                }
            } else {
                if !manages_follows(&*facts, &e.a)
                    || self.meta_denied(x, follow_manager_bits(), None)
                {
                    continue;
                }
                let keeper = c.get("keeper");
                if !gone
                    && keeper.and_then(Value::as_str) != Some(&*e.a)
                    && keeper != prior.and_then(|p| p.c.get("keeper"))
                {
                    continue;
                }
                if !gone
                    && prior.is_some_and(|p| {
                        c.get("src") != p.c.get("src") || c.get("sch") != p.c.get("sch")
                    })
                {
                    continue;
                }
            }
            valid.push(x);
        }
        let (_, cs) = self.register(&valid)?;
        if cs.is_empty() {
            return None;
        }
        let gone: Vec<usize> = cs
            .iter()
            .copied()
            .filter(|&i| truthy(ix.ev[i].c.get("gone")))
            .collect();
        let pool = if gone.is_empty() { &cs } else { &gone };
        pool.iter().copied().max_by(|&a, &b| self.by_time(a, b))
    }
    pub fn follows(&self, source: bool) -> Rc<Map<Id, C>> {
        let ix = self.ix;
        let all = match source {
            true => &ix.fwr_ev,
            false => &ix.fol_ev,
        };
        let mut writes: Vec<(Write, C)> = Vec::new();
        for xs in all.values() {
            let Some(w) = self.follow_write(xs, source) else {
                continue;
            };
            let e = &ix.ev[w];
            if truthy(e.c.get("gone")) {
                continue;
            }
            let Some(ch) = e.c.s("ch") else { continue };
            if self.channel(ch).is_some_and(|c| !truthy(c.get("gone"))) {
                writes.push((write_of(e), e.c.clone()));
            }
        }
        let values: Vec<Write> = writes.iter().map(|w| w.0.clone()).collect();
        let intake = |ch: &str| self.intake_of(ch).and_then(|c| c.n("max"));
        kept_map(&writes, kept_follows(&values, source, &intake))
    }
    /// Hooks: one register per webhook id over the live `hook` writes that are well formed, name
    /// a text channel and a member as keeper, and whose authority (an owner, or who manages
    /// webhooks under the room's rules) holds in their own admission state and after the denies
    /// concurrent with them. A signed removal closes the id.
    fn hook_write(&self, xs: &[usize], outgoing: bool) -> Option<usize> {
        let ix = self.ix;
        let mut valid: Vec<usize> = Vec::new();
        for &x in xs {
            if !self.live(x) {
                continue;
            }
            let e = &ix.ev[x];
            let c = &*e.c;
            let facts = self.lf(x);
            if !facts.mem(&e.a) {
                continue;
            }
            if outgoing {
                if !reg::valid_out_hook(c) {
                    continue;
                }
            } else {
                let Some(chid) = c.s("ch") else { continue };
                if !reg::valid_hook(c) {
                    continue;
                }
                let Some(ch) = facts.channel(chid) else {
                    continue;
                };
                if truthy(ch.get("gone"))
                    || ch.get("kind").is_some_and(|k| k.as_str() != Some("text"))
                {
                    continue;
                }
            }
            if !manages_hooks(&*facts, &e.a)
                || self.meta_denied(x, hook_manager_bits(facts.rules()), None)
            {
                continue;
            }
            let previous = valid
                .iter()
                .copied()
                .filter(|&i| ix.before(i, x))
                .max_by(|&a, &b| self.by_time(a, b));
            if previous.is_some_and(|p| truthy(ix.ev[p].c.get("gone"))) {
                continue;
            }
            if !truthy(c.get("gone")) && !c.s("keeper").is_some_and(|k| facts.mem(k)) {
                continue;
            }
            valid.push(x);
        }
        let (_, cs) = self.register(&valid)?;
        if cs.is_empty() {
            return None;
        }
        let gone: Vec<usize> = cs
            .iter()
            .copied()
            .filter(|&i| truthy(ix.ev[i].c.get("gone")))
            .collect();
        let pool = if gone.is_empty() { &cs } else { &gone };
        pool.iter().copied().max_by(|&a, &b| self.by_time(a, b))
    }
    pub fn hooks_of(&self) -> Rc<Map<Id, C>> {
        let ix = self.ix;
        let mut writes: Vec<(Write, C)> = Vec::new();
        for xs in ix.hook_ev.values() {
            let Some(w) = self.hook_write(xs, false) else {
                continue;
            };
            let e = &ix.ev[w];
            if truthy(e.c.get("gone")) {
                continue;
            }
            let Some(ch) = e.c.s("ch") else { continue };
            if self.channel(ch).is_some_and(|c| !truthy(c.get("gone"))) {
                writes.push((write_of(e), e.c.clone()));
            }
        }
        let values: Vec<Write> = writes.iter().map(|w| w.0.clone()).collect();
        kept_map(&writes, kept_hooks(&values))
    }
    /// Outgoing hooks: the same register rule over the `hook_out` writes, which name no channel.
    pub fn out_hooks_of(&self) -> Rc<Map<Id, C>> {
        let ix = self.ix;
        let mut writes: Vec<(Write, C)> = Vec::new();
        for xs in ix.hook_out_ev.values() {
            if let Some(w) = self.hook_write(xs, true)
                && !truthy(ix.ev[w].c.get("gone"))
            {
                writes.push((write_of(&ix.ev[w]), ix.ev[w].c.clone()));
            }
        }
        let values: Vec<Write> = writes.iter().map(|w| w.0.clone()).collect();
        kept_map(&writes, kept_out_hooks(&values))
    }
    /// Frames: one register per frame id over the live `frame` writes that are well formed and
    /// whose authority (an owner, or Manage server) holds in their own admission state and after
    /// the denies concurrent with them. A frame whose latest write removes it, or whose channel
    /// is gone, is none.
    pub fn frames_of(&self) -> Rc<Map<Id, C>> {
        let ix = self.ix;
        let mut writes: Vec<(Write, C)> = Vec::new();
        for xs in ix.frame_ev.values() {
            let ws: Vec<usize> = xs
                .iter()
                .copied()
                .filter(|&x| {
                    reg::valid_frame(&ix.ev[x].c)
                        && frame_ok(&ix.ev[x], &*self.lf(x))
                        && !self.meta_denied(x, SERVER, None)
                })
                .collect();
            let Some((w, _)) = self.register(&ws) else {
                continue;
            };
            let e = &ix.ev[w];
            if truthy(e.c.get("gone")) {
                continue;
            }
            let Some(ch) = e.c.s("ch") else { continue };
            if self.channel(ch).is_some_and(|c| !truthy(c.get("gone"))) {
                writes.push((write_of(e), e.c.clone()));
            }
        }
        let values: Vec<Write> = writes.iter().map(|w| w.0.clone()).collect();
        kept_map(&writes, kept_frames(&values))
    }
    /// Guest moderation: one register per guest id over the live `guest_mod` writes that are
    /// well formed and whose authority (an owner, Timeout members or Kick) holds in their own
    /// admission state and after the denies concurrent with them. A pause or mute counts only
    /// from a write whose author held Timeout members, a voice ban only from one whose author
    /// held Kick.
    pub fn guest_mods_of(&self) -> Rc<Map<Id, C>> {
        let ix = self.ix;
        let mut writes: Vec<(Write, C)> = Vec::new();
        for xs in ix.guest_mod_ev.values() {
            let ws: Vec<usize> = xs
                .iter()
                .copied()
                .filter(|&x| {
                    reg::valid_guest_mod(&ix.ev[x].c)
                        && guest_mod_ok(&ix.ev[x], &*self.lf(x))
                        && !self.meta_denied(x, TIMEOUT | KICK, None)
                })
                .collect();
            let Some((w, _)) = self.register(&ws) else {
                continue;
            };
            let write = &ix.ev[w];
            let held = guest_mod_bits(write, &*self.lf(w));
            let mut c = (*write.c).clone();
            let chat = c.remove("chat_until");
            let muted = c.remove("muted_until");
            let voice = c.remove("voice_until");
            if held & TIMEOUT != 0 {
                if let Some(v) = chat {
                    c.insert("chat_until".into(), v);
                }
                if let Some(v) = muted {
                    c.insert("muted_until".into(), v);
                }
            }
            if held & KICK != 0
                && let Some(v) = voice
            {
                c.insert("voice_until".into(), v);
            }
            let c = Rc::new(c);
            writes.push((
                Write {
                    id: write.id.to_string(),
                    ts: write.ts,
                    c: (*c).clone(),
                },
                c,
            ));
        }
        let values: Vec<Write> = writes.iter().map(|w| w.0.clone()).collect();
        kept_map(&writes, kept_guest_mods(&values))
    }
    /// The source proof and the subscription's starting point have to name the very write that
    /// the evaluator selected.
    pub fn follow_stamps(&self) -> Rc<Map<Id, FollowStamp>> {
        let ix = self.ix;
        let mut stamps: Map<Id, FollowStamp> = Map::default();
        let mut note = |key: String, w: Option<usize>| {
            if let Some(w) = w {
                let e = &ix.ev[w];
                stamps.insert(
                    js::id(&key),
                    FollowStamp {
                        event: e.id.clone(),
                        at: e.ts,
                        gone: e.c.yes("gone"),
                    },
                );
            }
        };
        for (id, rows) in &ix.fol_ev {
            note(format!("fol:{id}"), self.follow_write(rows, false));
        }
        for (id, rows) in &ix.fwr_ev {
            note(format!("fwr:{id}"), self.follow_write(rows, true));
        }
        for (ch, rows) in &ix.annc_ev {
            note(format!("annc:{ch}"), self.channel_register(Some(rows)));
        }
        Rc::new(stamps)
    }
    fn channel_register(&self, events: Option<&Vec<usize>>) -> Option<usize> {
        let ix = self.ix;
        let (_, maxes) = self.channel_meta(events)?;
        // Concurrent writes to the same channel use the timestamp and event id.
        let winner = maxes.iter().copied().reduce(|win, x| {
            let (a, b) = (&ix.ev[win], &ix.ev[x]);
            match b.ts > a.ts || (b.ts == a.ts && js::lt(&a.id, &b.id)) {
                true => x,
                false => win,
            }
        })?;
        (!ix.ev[winner].c.yes("gone")).then_some(winner)
    }
    pub fn chcat_of(&self, ch: &str) -> Option<C> {
        let (win, _) = self.channel_meta(self.ix.chcat_ev.get(ch))?;
        Some(self.ix.ev[win].c.clone())
    }
    /// ChSep(id) (`chsep`): the same register; a separator deleted by one of the concurrent latest
    /// writes stays deleted.
    pub fn chsep_of(&self, id: &str) -> Option<C> {
        let (win, maxes) = self.channel_meta(self.ix.chsep_ev.get(id))?;
        Some(gone_kept(&self.ix.ev[win].c, &maxes, self.ix))
    }
    fn channel_meta(&self, xs: Option<&Vec<usize>>) -> Option<(usize, Vec<usize>)> {
        let ix = self.ix;
        let ws: Vec<usize> = xs
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&x| {
                if !channel_meta_ok(&ix.ev[x], &*self.lf(x)) {
                    return false;
                }
                self.held_after_denies(x)
                    .is_none_or(|h| h.perms & CHANNELS != 0)
            })
            .collect();
        self.register(&ws)
    }
    /// Whether the denies concurrent with the write `w` take from its author what its authority
    /// needs: the permission `bit`, and a rank above `over` when one is given.
    pub fn meta_denied(&self, w: usize, bit: u32, over: Option<&Rank>) -> bool {
        self.held_after_denies(w)
            .is_some_and(|h| h.perms & bit == 0 || over.is_some_and(|o| !gt(&h.me, o)))
    }
    /// Whether the denies concurrent with the role_meta write `w` take from its author the
    /// management of its role.
    fn role_meta_denied(&self, w: usize) -> bool {
        let ix = self.ix;
        let Some(held) = self.held_after_denies(w) else {
            return false;
        };
        let e = &ix.ev[w];
        let st = self.lf(w);
        let role = e.c.s("role").unwrap_or("");
        !manages_at(
            held.perms,
            &held.me,
            &Rank(st.pos(role).unwrap_or(-1.0), js::id(role)),
            rules_of(ix.rules()),
        )
    }
    /// What the author of `w` holds in St(w) after the effective denies concurrent with `w` that
    /// act on their roles: their permissions and rank. None for an owner.
    pub fn held_after_denies(&self, w: usize) -> Option<Held2<'a>> {
        let ix = self.ix;
        let e = &ix.ev[w];
        let st = self.lf(w);
        if st.owner(&e.a) {
            return None;
        }
        let conc = |d: usize| self.eff_in(d) && !ix.before(d, w) && !ix.before(w, d);
        Some(after_role_denies(ix, st, &e.a, &conc))
    }
    /// Store: the register over the live `store` writes whose authority holds in their own
    /// admission state and still holds after the effective denies concurrent with them.
    pub fn store_of(&self) -> Option<C> {
        let ws: Vec<usize> = self
            .ix
            .store_ev
            .iter()
            .copied()
            .filter(|&x| self.store_counts(x))
            .collect();
        self.register(&ws).map(|(w, _)| self.ix.ev[w].c.clone())
    }
    pub fn store_writes(&self) -> Rc<Set<Id>> {
        Rc::new(
            self.ix
                .store_ev
                .iter()
                .copied()
                .filter(|&x| self.store_counts(x))
                .map(|x| self.ix.ids[x].clone())
                .collect(),
        )
    }
    fn store_counts(&self, x: usize) -> bool {
        store_ok(&self.ix.ev[x], &*self.lf(x)) && !self.meta_denied(x, SERVER, None)
    }
    pub fn overwrite(&self, ch: &str, subj: &str) -> Option<C> {
        let ix = self.ix;
        let (win, maxes) = self.register(list(&ix.chperm_ev, &format!("{ch}|{subj}")))?;
        let mut deny: i32 = 0;
        for &x in &maxes {
            deny |= js::wire(ix.ev[x].c.get("deny")) as i32;
        }
        let mut out = (*ix.ev[win].c).clone();
        out.insert("deny".into(), Value::from(deny));
        Some(Rc::new(out))
    }
    /// The overwrites of `subj` in this view, each with its channel.
    pub fn overwrites_of(&self, subj: &str) -> Vec<(Id, C)> {
        self.ix
            .chperm_subj
            .get(subj)
            .into_iter()
            .flatten()
            .filter_map(|ch| self.overwrite(ch, subj).map(|o| (ch.clone(), o)))
            .collect()
    }
}

/// What a read of a bit register from the top has collected.
#[derive(Default)]
struct Top {
    sets: Vec<usize>,
    clrs: Vec<usize>,
    late: bool,
    res: Option<bool>,
    stop: bool,
}

fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

fn gone_kept(c: &C, maxes: &[usize], ix: &Ix) -> C {
    match maxes.iter().any(|&x| ix.ev[x].c.yes("gone")) {
        true => {
            let mut out = (**c).clone();
            out.insert("gone".into(), Value::Bool(true));
            Rc::new(out)
        }
        false => c.clone(),
    }
}

fn write_of(e: &AclEv) -> Write {
    Write {
        id: e.id.to_string(),
        ts: e.ts,
        c: (*e.c).clone(),
    }
}

fn kept_map(writes: &[(Write, C)], kept: reg::Kept) -> Rc<Map<Id, C>> {
    Rc::new(
        kept.into_iter()
            .map(|(k, at)| (js::id(&k), writes[at].1.clone()))
            .collect(),
    )
}

impl<S: Sets> FactsQ for View<'_, S> {
    fn rules(&self) -> Option<i64> {
        self.ix.rules()
    }
    fn owner(&self, p: &str) -> bool {
        self.ix.owners.contains(p)
    }
    fn mem(&self, t: &str) -> bool {
        View::mem(self, t)
    }
    fn ban(&self, t: &str) -> bool {
        View::ban(self, t)
    }
    fn eff_ban_k(&self, t: &str) -> Option<Rc<Vec<Rank>>> {
        View::eff_ban_k(self, t).map(Rc::new)
    }
    fn invited(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        let l = View::invited(self, t);
        (!l.is_empty()).then_some(l)
    }
    fn role(&self, r: &str) -> bool {
        View::role(self, r)
    }
    fn pos(&self, r: &str) -> Option<f64> {
        View::pos(self, r)
    }
    fn bits(&self, r: &str) -> Option<u32> {
        View::bits(self, r)
    }
    fn holds(&self, t: &str) -> Held {
        View::holds(self, t)
    }
    fn dev_has(&self, a: &str, v: &str) -> bool {
        View::dev_has(self, a, v)
    }
    fn revoked(&self, v: &str) -> bool {
        View::revoked(self, v)
    }
    fn code_issuer(&self, c: &str) -> Option<Id> {
        View::code_issuer(self, c)
    }
    fn adds_to(&self, t: &str) -> Option<Rc<Vec<Pend>>> {
        let l = View::adds_to(self, t);
        (!l.is_empty()).then_some(l)
    }
    fn consumed(&self, g: &str) -> bool {
        self.ix.at.get(g).is_some_and(|&i| self.consumed_idx(i))
    }
    fn code_ok(&self, c: &str) -> bool {
        View::code_ok(self, c)
    }
    fn code_dead(&self, c: &str) -> bool {
        View::code_dead(self, c)
    }
    fn timeout(&self, t: &str) -> Option<f64> {
        self.timeout_of(t)
    }
    fn admin(&self, t: &str) -> Option<AdminFact> {
        self.admin_of(t)
    }
}

/// The whole state of a view, key by key.
pub fn full_facts<S: Sets>(v: &View<'_, S>) -> FullFacts {
    let ix = v.ix;
    let mem: Set<Id> = ix.mem_ev.keys().filter(|t| v.mem(t)).cloned().collect();
    let mut ban: Set<Id> = Set::default();
    let mut eff_ban_k: Map<Id, Rc<Vec<Rank>>> = Map::default();
    for t in ix.ban_ev.keys() {
        if v.ban(t) {
            ban.insert(t.clone());
        }
        if let Some(ks) = v.eff_ban_k(t) {
            eff_ban_k.insert(t.clone(), Rc::new(ks));
        }
    }
    let roles: Set<Id> = ix
        .role_create
        .keys()
        .filter(|r| v.role(r))
        .cloned()
        .collect();
    let mut pos: Map<Id, f64> = Map::default();
    for r in ix.pos_w.keys() {
        if let Some(p) = v.pos(r) {
            pos.insert(r.clone(), p);
        }
    }
    let mut bits: Map<Id, u32> = Map::default();
    bits.insert(js::id(EVERYONE), v.bits(EVERYONE).unwrap_or(0));
    for r in &roles {
        bits.insert(r.clone(), v.bits(r).unwrap_or(0));
    }
    let mut holds: Map<Id, Held> = Map::default();
    for t in ix.ever_held.keys() {
        let h = v.holds(t);
        if !h.is_empty() {
            holds.insert(t.clone(), h);
        }
    }
    let mut revoked: Set<Id> = Set::default();
    let candidates: Set<Id> = ix
        .dev_rev_ev
        .keys()
        .chain(ix.intro_ev.keys())
        .cloned()
        .collect();
    for d in candidates {
        if v.revoked(&d) {
            revoked.insert(d);
        }
    }
    let mut devs: Map<Id, Set<Id>> = Map::default();
    for (d, xs) in &ix.intro_ev {
        if revoked.contains(d) {
            continue;
        }
        for &x in xs {
            if v.live(x) {
                add_s(&mut devs, &ix.ev[x].a, d);
            }
        }
    }
    let mut codes: Map<Id, CodeFact> = Map::default();
    let mut code_issuer: Map<Id, Id> = Map::default();
    let mut code_ok: Set<Id> = Set::default();
    let mut code_dead: Set<Id> = Set::default();
    for (c, &x) in &ix.code_ev {
        if !v.s.in_e(x) {
            continue;
        }
        code_issuer.insert(c.clone(), ix.ev[x].a.clone());
        if v.code_dead(c) {
            code_dead.insert(c.clone());
        }
        if v.code_ok(c) {
            code_ok.insert(c.clone());
            if !v.code_dead(c) {
                codes.insert(
                    c.clone(),
                    CodeFact {
                        id: c.clone(),
                        a: ix.ev[x].a.clone(),
                        dev: ix.ev[x].dev.clone(),
                        k: ix.k(x).clone(),
                    },
                );
            }
        }
    }
    let mut invited: Map<Id, Rc<Vec<Pend>>> = Map::default();
    let mut pending: Map<Id, Rc<Vec<Pend>>> = Map::default();
    let mut adds_to: Map<Id, Rc<Vec<Pend>>> = Map::default();
    let mut consumed: Set<Id> = Set::default();
    for t in ix.add_ev.keys() {
        let at = v.adds_to(t);
        if !at.is_empty() {
            adds_to.insert(t.clone(), at.clone());
        }
        for p in at.iter() {
            if v.consumed_idx(*ix.at.get(&p.id).expect("adds are indexed")) {
                consumed.insert(p.id.clone());
            }
        }
        let inv = v.invited(t);
        if inv.is_empty() {
            continue;
        }
        invited.insert(t.clone(), inv.clone());
        if !mem.contains(t) && !ban.contains(t) {
            pending.insert(t.clone(), inv);
        }
    }
    let keyed = |keys: &mut dyn Iterator<Item = &Id>, get: &dyn Fn(&str) -> Option<C>| {
        let mut out: Map<Id, C> = Map::default();
        for k in keys {
            if let Some(c) = get(k) {
                out.insert(k.clone(), c);
            }
        }
        out
    };
    let profile = keyed(&mut ix.profile_by.keys(), &|t| v.profile_of(t));
    let channels = keyed(&mut ix.channel_ev.keys(), &|id| v.channel(id));
    let role_meta = keyed(&mut ix.role_meta_ev.keys(), &|r| v.role_meta_of(r));
    let mut profile_reset: Map<Id, ResetFact> = Map::default();
    for t in ix.profile_reset_ev.keys() {
        if let Some(r) = v.profile_reset_of(t) {
            profile_reset.insert(t.clone(), r);
        }
    }
    let categories = keyed(&mut ix.category_ev.keys(), &|id| v.category_of(id));
    let intake = keyed(&mut ix.intake_ev.keys(), &|ch| v.intake_of(ch));
    let annc = keyed(&mut ix.annc_ev.keys(), &|ch| v.annc_of(ch));
    let forums = ix
        .forum_config_ev
        .keys()
        .filter_map(|ch| v.forum_of(ch).map(|c| (ch.clone(), c)))
        .collect();
    let channel_features = keyed(&mut ix.channel_features_ev.keys(), &|ch| {
        v.features_of(Some(ch))
    });
    let chcats = keyed(&mut ix.chcat_ev.keys(), &|ch| v.chcat_of(ch));
    let chseps = keyed(&mut ix.chsep_ev.keys(), &|id| v.chsep_of(id));
    let mut overwrites: Map<Id, Map<Id, C>> = Map::default();
    for (key, xs) in &ix.chperm_ev {
        let c = &ix.ev[xs[0]].c;
        let ch = c.s("ch").unwrap_or("");
        let subj = c.s("subj");
        let Some(o) = v.overwrite(ch, subj.unwrap_or("")) else {
            continue;
        };
        overwrites
            .entry(js::id(ch))
            .or_default()
            .insert(subj.map_or_else(|| key.clone(), js::id), o);
    }
    let mut timeouts: Map<Id, f64> = Map::default();
    for t in ix.timeout_ev.keys() {
        if let Some(u) = v.timeout_of(t) {
            timeouts.insert(t.clone(), u);
        }
    }
    let mut admins: Map<Id, AdminFact> = Map::default();
    for t in ix.admin_ev.keys() {
        if let Some(a) = v.admin_of(t) {
            admins.insert(t.clone(), a);
        }
    }
    FullFacts {
        rules: v.rules(),
        owners: ix.owners.clone(),
        upgraded: ix
            .upgrade_ev
            .iter()
            .filter(|&&x| v.s.in_e(x))
            .map(|&x| ix.ids[x].clone())
            .collect(),
        mem,
        ban,
        eff_ban_k,
        invited,
        pending,
        roles,
        pos,
        bits,
        holds,
        devs: devs.into_iter().map(|(k, s)| (k, Rc::new(s))).collect(),
        revoked,
        codes,
        code_issuer,
        profile,
        setting: v.setting(),
        channels,
        overwrites,
        role_meta,
        profile_mode: v.profile_mode_of(),
        profile_reset,
        about: v.about_of(),
        member_list: v.member_list_of(),
        colors: v.colors_of(),
        features: v.features_of(None),
        forums,
        channel_features,
        intake,
        annc,
        follow_writes: v.follow_stamps(),
        fol: v.follows(false),
        fwr: v.follows(true),
        hooks: v.hooks_of(),
        hooks_out: v.out_hooks_of(),
        frames: v.frames_of(),
        guest_mods: v.guest_mods_of(),
        join_mode: v.join_mode_of(),
        joins: v.joins_of(),
        files: v.files_of(),
        auto_state: v.auto_state_of(),
        visitors: v.visitors_of(),
        categories,
        chcats,
        store: v.store_of(),
        store_writes: v.store_writes(),
        chseps,
        adds_to,
        consumed,
        code_ok,
        code_dead,
        timeouts,
        admins,
        from: from_of(ix),
    }
}

pub fn from_of(ix: &Ix) -> Option<Id> {
    let g = ix.genesis?;
    ix.ev[g]
        .c
        .get("from")
        .and_then(|f| f.get("srv"))
        .and_then(Value::as_str)
        .map(js::id)
}

/// A view over explicit sets of ids.
pub struct SetView<'a> {
    ix: &'a Ix,
    void: &'a dyn Fn(&str) -> bool,
    eff: &'a dyn Fn(&str) -> bool,
    x: &'a dyn Fn(&str) -> bool,
}

impl Sets for SetView<'_> {
    fn in_e(&self, _x: usize) -> bool {
        true
    }
    fn is_void(&self, x: usize) -> bool {
        (self.void)(&self.ix.ids[x])
    }
    fn is_eff(&self, x: usize) -> bool {
        (self.eff)(&self.ix.ids[x])
    }
    fn is_xv(&self, x: usize) -> bool {
        (self.x)(&self.ix.ids[x])
    }
}

/// facts(E, void, eff) for a causally closed set E.
pub fn facts_of_set<'a>(
    e: impl IntoIterator<Item = &'a str>,
    void: &dyn Fn(&str) -> bool,
    eff: &dyn Fn(&str) -> bool,
    cx: &dyn Ctx,
    x: &dyn Fn(&str) -> bool,
) -> FullFacts {
    let ix = Ix::of(e, cx);
    let v = View::new(
        &ix,
        SetView {
            ix: &ix,
            void,
            eff,
            x,
        },
    );
    full_facts(&v)
}

/// The rank `ADMIN_POS` holds, for readers outside this module.
pub const ADMIN_AT: f64 = ADMIN_POS;
