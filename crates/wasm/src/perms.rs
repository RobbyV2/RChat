//! The shared permission rules for the client. Masks cross as `f64` (every value is below 2^53).
//! `rules` is 0 for a hosted server and the rules version for a P2P room.

use rchat_perms::Mask;
use rchat_perms::delta::{self, Refusal};
use rchat_perms::eval::{self, Channel, Mode, Ow, Who};
use rchat_perms::hier::{self, Actor, Rank, Tie, Tier};
use rchat_perms::invites;
use rchat_perms::rules::{self, HOSTED, Ruleset};
use wasm_bindgen::prelude::*;

const RESTRICT_VIEW: u32 = 1;
const RESTRICT_SEND: u32 = 2;
const VOICE: u32 = 4;
const EVERYONE_ROW: u32 = 8;
const MEMBER_ROW: u32 = 16;
const TIMED_OUT: u32 = 32;
const ACTING: u32 = 64;

fn mask(x: f64) -> Mask {
    x as Mask
}

fn ruleset(rules: i32) -> Option<&'static Ruleset> {
    match rules {
        0 => Some(&HOSTED),
        v => rules::p2p(i64::from(v)),
    }
}

fn who(kind: u8, who_mask: f64, who_roles: f64) -> Who {
    match kind {
        0 => Who::Staff,
        1 => Who::Owner,
        2 => Who::Admin {
            mask: mask(who_mask),
            roles: mask(who_roles),
        },
        3 => Who::Member {
            roles: mask(who_mask),
        },
        signed => Who::Visitor {
            signed_in: signed == 5,
            caps: mask(who_mask),
        },
    }
}

fn tier(kind: u8) -> Tier {
    match kind {
        1 => Tier::Plain,
        2 => Tier::Role,
        3 => Tier::Admin,
        4 => Tier::Owner,
        5 => Tier::Staff,
        _ => Tier::Outside,
    }
}

fn rank(kind: u8, pos: f64, tie_int: f64, tie_str: &Option<String>, admin_mask: f64) -> Rank<'_> {
    Rank {
        tier: tier(kind),
        pos: pos as i64,
        tie: match tie_str {
            Some(s) => Tie::Str(s),
            None => Tie::Int(tie_int as i64),
        },
        admin_mask: mask(admin_mask),
    }
}

fn held(held_above: u8) -> Option<bool> {
    match held_above {
        0 => None,
        x => Some(x == 2),
    }
}

fn ids(xs: &[f64]) -> Vec<i64> {
    xs.iter().map(|x| *x as i64).collect()
}

fn floats(xs: Vec<i64>) -> Vec<f64> {
    xs.into_iter().map(|x| x as f64).collect()
}

fn refusal(r: Result<(), Refusal>) -> u8 {
    match r {
        Ok(()) => 0,
        Err(Refusal::Grants(_)) => 1,
        Err(Refusal::DeniesModeration(_)) => 2,
        Err(Refusal::Outranked) => 3,
    }
}

fn ow(allow: f64, deny: f64) -> Option<Ow> {
    Some(Ow {
        allow: mask(allow),
        deny: mask(deny),
    })
}

#[wasm_bindgen]
pub fn perms_registry() -> String {
    rchat_perms::registry::json()
}

#[wasm_bindgen]
pub fn perms_known(rules: i32) -> f64 {
    ruleset(rules).map_or(0, |r| r.known) as f64
}

#[wasm_bindgen]
pub fn perms_from_wire(wire: u32, rules: i32) -> f64 {
    rules::from_wire(wire, i64::from(rules)) as f64
}

#[wasm_bindgen]
pub fn perms_to_wire(mask_: f64, rules: i32, keep: u32) -> u32 {
    rules::to_wire(mask(mask_), i64::from(rules), keep)
}

/// `who_roles` is the union of an admin's role masks.
#[wasm_bindgen]
pub fn perms_server_bits(
    who_kind: u8,
    who_mask: f64,
    who_roles: f64,
    everyone: f64,
    rules: i32,
) -> f64 {
    ruleset(rules).map_or(0, |r| {
        eval::server_bits(&who(who_kind, who_mask, who_roles), mask(everyone), r)
    }) as f64
}

/// `role_rows` is (allow, deny) pairs; `mem_mode` is 1 for a merged member row.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_channel_mask(
    who_kind: u8,
    who_mask: f64,
    who_roles: f64,
    everyone: f64,
    ev_allow: f64,
    ev_deny: f64,
    flags: u32,
    role_rows: &[f64],
    mem_allow: f64,
    mem_deny: f64,
    mem_mode: u8,
    rules: i32,
) -> f64 {
    let Some(r) = ruleset(rules) else { return 0.0 };
    let roles: Vec<Ow> = role_rows
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[allow, deny]| Ow {
            allow: mask(*allow),
            deny: mask(*deny),
        })
        .collect();
    let mode = match mem_mode {
        1 => Mode::Merge,
        _ => Mode::Override,
    };
    let ch = Channel {
        everyone: ow(ev_allow, ev_deny).filter(|_| flags & EVERYONE_ROW != 0),
        restrict_view: flags & RESTRICT_VIEW != 0,
        restrict_send: flags & RESTRICT_SEND != 0,
        voice: flags & VOICE != 0,
        roles: &roles,
        member: ow(mem_allow, mem_deny)
            .filter(|_| flags & MEMBER_ROW != 0)
            .map(|o| (o, mode)),
    };
    eval::channel_mask(
        &who(who_kind, who_mask, who_roles),
        mask(everyone),
        &ch,
        flags & TIMED_OUT != 0,
        flags & ACTING != 0,
        r,
    ) as f64
}

/// What a channel gives everyone before any role or member row. `flags` holds the restrict
/// bits and whether there is an @everyone row.
#[wasm_bindgen]
pub fn perms_everyone_stage(
    everyone: f64,
    ev_allow: f64,
    ev_deny: f64,
    flags: u32,
    rules: i32,
) -> f64 {
    let Some(r) = ruleset(rules) else { return 0.0 };
    let ch = Channel {
        everyone: ow(ev_allow, ev_deny).filter(|_| flags & EVERYONE_ROW != 0),
        restrict_view: flags & RESTRICT_VIEW != 0,
        restrict_send: flags & RESTRICT_SEND != 0,
        voice: false,
        roles: &[],
        member: None,
    };
    eval::everyone_stage(mask(everyone), &ch, r) as f64
}

/// The row a hosted rule stands for, as (allow, deny, 1 when it merges with role rows). `flags`
/// is 1 can view, 2 can send, 4 can read history, 8 a member's row, 16 a merged row.
#[wasm_bindgen]
pub fn perms_derived_row(allow: f64, deny: f64, flags: u32) -> Vec<f64> {
    let mode = match flags & 16 {
        0 => Mode::Override,
        _ => Mode::Merge,
    };
    let (Ow { allow, deny }, mode) = eval::derived_row(
        mask(allow),
        mask(deny),
        mode,
        flags & 1 != 0,
        flags & 2 != 0,
        flags & 4 != 0,
        flags & 8 != 0,
    );
    vec![
        allow as f64,
        deny as f64,
        f64::from(u8::from(mode == Mode::Merge)),
    ]
}

/// A rank is (tier 0-5 from outside to staff, position, integer tie, string tie, admin mask).
/// The string tie is used when it is given.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_outranks(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    b_tier: u8,
    b_pos: f64,
    b_tie_int: f64,
    b_tie_str: Option<String>,
    b_mask: f64,
) -> bool {
    hier::outranks(
        &rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
        &rank(b_tier, b_pos, b_tie_int, &b_tie_str, b_mask),
    )
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_at_least(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    b_tier: u8,
    b_pos: f64,
    b_tie_int: f64,
    b_tie_str: Option<String>,
    b_mask: f64,
) -> bool {
    hier::at_least(
        &rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
        &rank(b_tier, b_pos, b_tie_int, &b_tie_str, b_mask),
    )
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_may_unban(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    b_tier: u8,
    b_pos: f64,
    b_tie_int: f64,
    b_tie_str: Option<String>,
    b_mask: f64,
) -> bool {
    hier::may_unban(
        &rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
        &rank(b_tier, b_pos, b_tie_int, &b_tie_str, b_mask),
    )
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_may_moderate(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    t_tier: u8,
    t_pos: f64,
    t_tie_int: f64,
    t_tie_str: Option<String>,
    t_mask: f64,
    t_bits: f64,
    need: f64,
    guard: bool,
) -> bool {
    hier::may_moderate(
        &Actor {
            rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
            bits: mask(a_bits),
        },
        &Actor {
            rank: rank(t_tier, t_pos, t_tie_int, &t_tie_str, t_mask),
            bits: mask(t_bits),
        },
        mask(need),
        guard,
    )
}

/// The shared admin rules: `what` 0 appoints with `mask`, 1 sets `old` to `mask`, 2 revokes an
/// admin whose mask is `mask`.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_admin_may(
    what: u8,
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    t_tier: u8,
    t_pos: f64,
    t_tie_int: f64,
    t_tie_str: Option<String>,
    t_mask: f64,
    old: f64,
    new_mask: f64,
) -> bool {
    use rchat_perms::admins;
    let a = Actor {
        rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
        bits: mask(a_bits),
    };
    let t = rank(t_tier, t_pos, t_tie_int, &t_tie_str, t_mask);
    match what {
        0 => admins::may_appoint(&a, &t, mask(new_mask)),
        1 => admins::may_set(&a, &t, mask(old), mask(new_mask)),
        _ => admins::may_revoke(&a, &t, mask(new_mask)),
    }
}

/// `kind` 0 is a link (or a P2P code), 1 a password.
#[wasm_bindgen]
pub fn perms_may_create_invite(bits: f64, kind: u8, rules: i32) -> bool {
    let kind = match kind {
        0 => invites::Kind::Link,
        _ => invites::Kind::Password,
    };
    ruleset(rules).is_some_and(|r| invites::may_create(mask(bits), kind, r))
}

#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_may_revoke_invite(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    i_tier: u8,
    i_pos: f64,
    i_tie_int: f64,
    i_tie_str: Option<String>,
    i_mask: f64,
    i_bits: f64,
    own: bool,
    guard: bool,
    rules: i32,
) -> bool {
    ruleset(rules).is_some_and(|r| {
        invites::may_revoke(
            &Actor {
                rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
                bits: mask(a_bits),
            },
            &Actor {
                rank: rank(i_tier, i_pos, i_tie_int, &i_tie_str, i_mask),
                bits: mask(i_bits),
            },
            own,
            guard,
            r,
        )
    })
}

/// The role is a rank of its own. `held_above` is 0 without the order guard, 1 when its test
/// fails and 2 when it passes.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_manages_role(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    role_tier: u8,
    role_pos: f64,
    role_tie_int: f64,
    role_tie_str: Option<String>,
    role_mask: f64,
    held_above: u8,
) -> bool {
    hier::manages_role(
        &Actor {
            rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
            bits: mask(a_bits),
        },
        &rank(role_tier, role_pos, role_tie_int, &role_tie_str, role_mask),
        held(held_above),
    )
}

/// The role is a rank of its own (the @everyone role ranks as a member without roles).
/// `guard` is the order guard.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_may_assign(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    role_tier: u8,
    role_pos: f64,
    role_tie_int: f64,
    role_tie_str: Option<String>,
    role_mask: f64,
    guard: bool,
    role_bits: f64,
    allows_ok: bool,
    has_target: bool,
    t_tier: u8,
    t_pos: f64,
    t_tie_int: f64,
    t_tie_str: Option<String>,
    t_mask: f64,
    t_bits: f64,
    rules: i32,
) -> bool {
    let Some(r) = ruleset(rules) else {
        return false;
    };
    let target = Actor {
        rank: rank(t_tier, t_pos, t_tie_int, &t_tie_str, t_mask),
        bits: mask(t_bits),
    };
    hier::may_assign(
        &Actor {
            rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
            bits: mask(a_bits),
        },
        &rank(role_tier, role_pos, role_tie_int, &role_tie_str, role_mask),
        guard,
        mask(role_bits),
        allows_ok,
        has_target.then_some(&target),
        r,
    )
}

/// As `perms_may_assign`, for taking the role away.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_may_unassign(
    a_tier: u8,
    a_pos: f64,
    a_tie_int: f64,
    a_tie_str: Option<String>,
    a_mask: f64,
    a_bits: f64,
    role_tier: u8,
    role_pos: f64,
    role_tie_int: f64,
    role_tie_str: Option<String>,
    role_mask: f64,
    guard: bool,
    has_target: bool,
    t_tier: u8,
    t_pos: f64,
    t_tie_int: f64,
    t_tie_str: Option<String>,
    t_mask: f64,
    t_bits: f64,
) -> bool {
    let target = Actor {
        rank: rank(t_tier, t_pos, t_tie_int, &t_tie_str, t_mask),
        bits: mask(t_bits),
    };
    hier::may_unassign(
        &Actor {
            rank: rank(a_tier, a_pos, a_tie_int, &a_tie_str, a_mask),
            bits: mask(a_bits),
        },
        &rank(role_tier, role_pos, role_tie_int, &role_tie_str, role_mask),
        guard,
        has_target.then_some(&target),
    )
}

#[wasm_bindgen]
pub fn perms_granted(b_allow: f64, b_deny: f64, a_allow: f64, a_deny: f64) -> f64 {
    delta::granted(ow(b_allow, b_deny), ow(a_allow, a_deny)) as f64
}

#[wasm_bindgen]
pub fn perms_denied(b_allow: f64, b_deny: f64, a_allow: f64, a_deny: f64) -> f64 {
    delta::denied(ow(b_allow, b_deny), ow(a_allow, a_deny)) as f64
}

/// 0 when allowed, 1 when it grants bits the actor lacks, 2 when it denies moderation bits the
/// actor lacks, 3 when the actor does not outrank the subject.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_check_overwrite_edit(
    actor_mask: f64,
    exempt: bool,
    b_allow: f64,
    b_deny: f64,
    a_allow: f64,
    a_deny: f64,
    subject_ok: bool,
) -> u8 {
    refusal(delta::check_overwrite_edit(
        mask(actor_mask),
        exempt,
        ow(b_allow, b_deny),
        ow(a_allow, a_deny),
        subject_ok,
    ))
}

#[wasm_bindgen]
pub fn perms_check_bits_edit(actor_bits: f64, exempt: bool, before: f64, after: f64) -> u8 {
    refusal(delta::check_bits_edit(
        mask(actor_bits),
        exempt,
        mask(before),
        mask(after),
    ))
}

#[wasm_bindgen]
pub fn perms_reorder(current: &[f64], requested: &[f64], manageable: &[f64]) -> Vec<f64> {
    let manageable = ids(manageable);
    floats(rchat_perms::order::reorder(
        &ids(current),
        &ids(requested),
        &|id| manageable.contains(&id),
    ))
}

#[wasm_bindgen]
pub fn perms_moved(before: &[f64], after: &[f64]) -> Vec<f64> {
    floats(rchat_perms::order::moved(&ids(before), &ids(after)))
}

/// Subjects are joined with newlines, one mask each; the answer is joined the same way.
#[wasm_bindgen]
pub fn perms_widens(
    before_subjects: &str,
    before_masks: &[f64],
    after_subjects: &str,
    after_masks: &[f64],
) -> String {
    let rows = |subjects: &str, masks: &[f64]| -> Vec<(String, Mask)> {
        subjects
            .split('\n')
            .zip(masks)
            .map(|(s, m)| (s.to_string(), mask(*m)))
            .collect()
    };
    rchat_perms::sync::widens(
        &rows(before_subjects, before_masks),
        &rows(after_subjects, after_masks),
    )
    .join("\n")
}

/// Each rule is a subject (joined with newlines) and three numbers: allow, deny and its mode (1
/// merge). Role bits are given the same way, one number per role subject. Member subjects are
/// joined with newlines, and the roles each holds with commas, one line per member. `flags` holds
/// the channel's restrict and voice flags. The answer is joined with newlines.
#[wasm_bindgen]
#[allow(clippy::too_many_arguments)]
pub fn perms_widened(
    before_subjects: &str,
    before_rows: &[f64],
    after_subjects: &str,
    after_rows: &[f64],
    everyone_subject: &str,
    everyone: f64,
    role_subjects: &str,
    role_bits: &[f64],
    member_subjects: &str,
    member_roles: &str,
    flags: u32,
    rules: i32,
) -> String {
    let Some(r) = ruleset(rules) else {
        return String::new();
    };
    let rows = |subjects: &str, numbers: &[f64]| -> Vec<(String, Ow, Mode)> {
        subjects
            .split('\n')
            .filter(|s| !s.is_empty())
            .zip(numbers.as_chunks::<3>().0)
            .map(|(s, [allow, deny, mode])| {
                let ow = Ow {
                    allow: mask(*allow),
                    deny: mask(*deny),
                };
                let mode = match *mode as u8 {
                    1 => Mode::Merge,
                    _ => Mode::Override,
                };
                (s.to_string(), ow, mode)
            })
            .collect()
    };
    let (before, after) = (
        rows(before_subjects, before_rows),
        rows(after_subjects, after_rows),
    );
    let bits: Vec<(&str, Mask)> = role_subjects
        .split('\n')
        .zip(role_bits)
        .map(|(s, b)| (s, mask(*b)))
        .collect();
    let role_of = |s: &str| bits.iter().find(|(x, _)| *x == s).map_or(0, |(_, b)| *b);
    let held: Vec<(&str, Vec<String>)> = member_subjects
        .split('\n')
        .zip(member_roles.split('\n'))
        .map(|(m, roles)| {
            let roles = roles
                .split(',')
                .filter(|r| !r.is_empty())
                .map(str::to_string)
                .collect();
            (m, roles)
        })
        .collect();
    let roles_of = |m: &str| {
        held.iter()
            .find(|(x, _)| *x == m)
            .map_or_else(Vec::new, |(_, roles)| roles.clone())
    };
    let place = rchat_perms::sync::Place {
        restrict_view: flags & RESTRICT_VIEW != 0,
        restrict_send: flags & RESTRICT_SEND != 0,
        voice: flags & VOICE != 0,
    };
    rchat_perms::sync::widened(
        &borrowed(&before),
        &borrowed(&after),
        (everyone_subject, mask(everyone)),
        &role_of,
        &roles_of,
        place,
        r,
    )
    .join("\n")
}

fn borrowed(list: &[(String, Ow, Mode)]) -> Vec<(&str, Ow, Mode)> {
    list.iter()
        .map(|(s, ow, m)| (s.as_str(), *ow, *m))
        .collect()
}

fn looks(places: &[f64], hoist: &[u8]) -> Vec<rchat_perms::looks::Look> {
    places
        .iter()
        .enumerate()
        .map(|(i, place)| rchat_perms::looks::Look {
            place: *place as i64,
            hoist: hoist.get(i).is_some_and(|h| *h != 0),
        })
        .collect()
}

/// Roles come highest rank first, one place each; the answer is indexes into them.
#[wasm_bindgen]
pub fn perms_display_order(places: &[f64]) -> Vec<f64> {
    rchat_perms::looks::display_order(&looks(places, &[]))
        .into_iter()
        .map(|i| i as f64)
        .collect()
}

/// Roles come highest rank first, with a place and a hoist flag (1 or 0) each; the answer is
/// indexes into them.
#[wasm_bindgen]
pub fn perms_hoist_groups(places: &[f64], hoist: &[u8]) -> Vec<f64> {
    rchat_perms::looks::groups(&looks(places, hoist))
        .into_iter()
        .map(|i| i as f64)
        .collect()
}

const SITE_ON: u32 = 1;
const HIDES: u32 = 2;
const OUTSIDE: u32 = 4;

/// Whether a server's member list shows: 0 when it does, else why not (1 the site, 2 the server
/// or the viewer's roles, 3 the channel, 4 members only). `seer` is 0 for a site admin, 1 for a
/// member with their server bits in `bits` (and what they hold in the channel in `here` when
/// `in_channel`), 2 for someone outside with @everyone's bits in `bits` (and what @everyone holds
/// in the channel in `here` when `in_channel`). `flags` holds the site
/// switch (1), the server hiding its list (2) and showing members outside (4).
#[wasm_bindgen]
pub fn perms_member_list(seer: u8, bits: f64, here: f64, in_channel: bool, flags: u32) -> u8 {
    use rchat_perms::members::{Hidden, Place, Seer, member_list};
    let seer = match seer {
        0 => Seer::Staff,
        1 => Seer::Member {
            server: mask(bits),
            here: in_channel.then(|| mask(here)),
        },
        _ => Seer::Visitor {
            everyone: mask(bits),
            here: in_channel.then(|| mask(here)),
        },
    };
    let place = Place {
        site: flags & SITE_ON != 0,
        hide: flags & HIDES != 0,
        outside: flags & OUTSIDE != 0,
    };
    match member_list(seer, place) {
        Ok(()) => 0,
        Err(Hidden::Site) => 1,
        Err(Hidden::Server) => 2,
        Err(Hidden::Channel) => 3,
        Err(Hidden::Outside) => 4,
    }
}

/// The most a visitor holds in a place. `flags` holds the site's guest switch (1), its guest
/// chat (2) and guest voice (4), the place being read by visitors (8), its guest chat (16) and
/// guest voice (32), and a signed-in viewer (64).
#[wasm_bindgen]
pub fn perms_visitor_caps(flags: u32) -> f64 {
    use rchat_perms::visitor::{PlaceOptIn, Site, caps};
    let on = |bit: u32| flags & bit != 0;
    let site = Site {
        guests: on(1),
        chat: on(2),
        voice: on(4),
    };
    let place = PlaceOptIn {
        read: on(8),
        chat: on(16),
        voice: on(32),
    };
    caps(site, place, on(64)) as f64
}
