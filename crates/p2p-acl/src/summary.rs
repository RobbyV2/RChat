//! The page's summary of one P2P server's current state, as JSON in its stored form: ranks hold
//! the infinities of owners and non-members, which the stored form writes as ±2^53 (no position,
//! a safe integer, can be one). The summary is built from scratch, or reusing the member entries
//! of the build before that nothing touched since.

use std::collections::{HashMap, HashSet};

use rchat_place::layout::{CATEGORY_STYLES, SEPARATOR_STYLES};
use rchat_place::profile::MODES;
use serde_json::{Map, Value, json};

use crate::eval::FastEval;
use crate::facts::{Facts, FollowStamp, FullFacts, timeout_write};
use crate::js::{self, C, Content, Fields, Id};
use crate::profile::ResetFact;
use crate::reach::{EMPTY, Ix};
use crate::rules::{
    AdminFact, EVERYONE, Rank, ban_end, ban_reason, ban_terms, cmp, gt, perms_q, poster, rank,
    timeout_end, timeout_reason,
};
use crate::state::State;

/// The shape of the page's summary: a cached one of another shape is not used.
pub const SUM_SHAPE: i64 = 17;

/// ±2^53: an infinite rank position in the stored form.
pub const BIG: f64 = 9_007_199_254_740_992.0;

/// A number in the stored form: infinities as ±2^53, NaN as null.
pub fn num(n: f64) -> Value {
    if n == f64::INFINITY {
        json!(9_007_199_254_740_992_i64)
    } else if n == f64::NEG_INFINITY {
        json!(-9_007_199_254_740_992_i64)
    } else if n.is_nan() {
        Value::Null
    } else if n.fract() == 0.0 && n.abs() <= BIG {
        json!(n as i64)
    } else {
        serde_json::Number::from_f64(n).map_or(Value::Null, Value::Number)
    }
}

pub fn rank_json(r: &Rank) -> Value {
    json!([num(r.0), &*r.1])
}

fn ids(l: impl IntoIterator<Item = Id>) -> Value {
    Value::Array(
        l.into_iter()
            .map(|s| Value::String(s.to_string()))
            .collect(),
    )
}

fn content(c: &C) -> Value {
    Value::Object((**c).clone())
}

fn opt(c: Option<C>) -> Value {
    c.as_ref().map_or(Value::Null, content)
}

fn stamp(f: &FollowStamp) -> Value {
    json!({ "event": &*f.event, "at": f.at, "gone": f.gone })
}

pub fn reset_json(r: &ResetFact) -> Value {
    let mut o = json!({ "last": &*r.last, "hide": r.hide });
    if let Some((until, fields)) = &r.lock {
        o["lock"] = json!({ "until": until, "fields": fields });
    }
    o
}

fn admin_json(a: &AdminFact) -> Value {
    json!({ "bits": a.bits, "adm": a.adm })
}

const ROLE_LOOKS: [&str; 4] = ["icon", "hoist", "tint", "dpos"];
const ROLE_META: [&str; 9] = [
    "role",
    "name",
    "color",
    "ment",
    "disappear_seconds",
    "icon",
    "hoist",
    "tint",
    "dpos",
];
const ICON_MAX: usize = 64;

fn look_ok(k: &str, x: &Value) -> bool {
    match k {
        "icon" => x
            .as_str()
            .is_some_and(|s| s.encode_utf16().count() <= ICON_MAX),
        "hoist" | "tint" => x.is_boolean(),
        "dpos" => x.is_null() || rchat_p2p_proto::canonical::int_of(x).is_some(),
        _ => false,
    }
}

/// The roles: position, bits, and the name, color and looks of their latest `role_meta`, else of
/// their creation.
pub fn roles_of(f: &FullFacts, ix: &Ix) -> Map<String, Value> {
    let mut roles = Map::new();
    for r in &f.roles {
        let c = ix.role_create.get(r).map(|&i| ix.ev[i].c.clone());
        let m = f.role_meta.get(r);
        let mut out = Map::new();
        out.insert("pos".into(), num(f.pos.get(r).copied().unwrap_or(0.0)));
        out.insert("bits".into(), json!(f.bits.get(r).copied().unwrap_or(0)));
        let name = match m.and_then(|m| m.get("name")).filter(|v| v.is_string()) {
            Some(n) => Some(n.clone()),
            None => c.as_ref().and_then(|c| c.get("name").cloned()),
        };
        let color = match m.and_then(|m| m.get("color")).filter(|v| v.is_number()) {
            Some(n) => Some(n.clone()),
            None => c.as_ref().and_then(|c| c.get("color").cloned()),
        };
        if let Some(n) = name.filter(Value::is_string) {
            out.insert("name".into(), n);
        }
        if let Some(n) = color.filter(Value::is_number) {
            out.insert("color".into(), n);
        }
        for k in ROLE_LOOKS {
            let v = match m.and_then(|m| m.get(k)).filter(|v| look_ok(k, v)) {
                Some(v) => Some(v.clone()),
                None => c
                    .as_ref()
                    .and_then(|c| c.get(k))
                    .filter(|v| look_ok(k, v))
                    .cloned(),
            };
            if let Some(v) = v {
                out.insert(k.into(), v);
            }
        }
        if let Some(d) = m
            .and_then(|m| m.get("disappear_seconds"))
            .filter(|v| v.is_number())
        {
            out.insert("disappear_seconds".into(), d.clone());
        }
        if let Some(b) = m.and_then(|m| m.get("ment")).filter(|v| v.is_boolean()) {
            out.insert("ment".into(), b.clone());
        }
        if let Some(m) = m {
            let extra: Map<String, Value> = m
                .iter()
                .filter(|(k, _)| !ROLE_META.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            if !extra.is_empty() {
                out.insert("extra".into(), Value::Object(extra));
            }
        }
        roles.insert(r.to_string(), Value::Object(out));
    }
    roles
}

/// The overwrites that allow or deny something, by channel and subject.
pub fn overwrites_of(f: &FullFacts) -> Map<String, Value> {
    let mut out = Map::new();
    for (ch, ov) in &f.overwrites {
        for (subj, c) in ov {
            let allow = c
                .get("allow")
                .filter(|v| v.is_number())
                .cloned()
                .unwrap_or(json!(0));
            let deny = c
                .get("deny")
                .filter(|v| v.is_number())
                .cloned()
                .unwrap_or(json!(0));
            let set = |v: &Value| v.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan());
            if set(&allow) || set(&deny) {
                let e = out
                    .entry(ch.to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                e[subj.to_string()] = json!({ "allow": allow, "deny": deny });
            }
        }
    }
    out
}

fn extra_of(c: &Content, known: &[&str]) -> Option<Value> {
    let extra: Map<String, Value> = c
        .iter()
        .filter(|(k, _)| !known.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    (!extra.is_empty()).then_some(Value::Object(extra))
}

fn style_in(styles: &[&'static str], x: Option<&Value>) -> Option<&'static str> {
    let s = x?.as_str()?;
    styles.iter().copied().find(|t| *t == s)
}

fn short_id_or(x: Option<&Value>) -> Value {
    match x.and_then(Value::as_str) {
        Some(s) if !s.is_empty() && s.encode_utf16().count() <= 64 => json!(s),
        _ => Value::Null,
    }
}

fn by_pos_then_id(a: &(Id, f64), b: &(Id, f64)) -> std::cmp::Ordering {
    let d = a.1 - b.1;
    match d.partial_cmp(&0.0) {
        Some(std::cmp::Ordering::Equal) | None => js::cmp(&a.0, &b.0),
        Some(o) => o,
    }
}

/// The live categories (not gone), the `CATEGORIES_MAX` lowest by place then id.
pub const CATEGORIES_MAX: usize = 50;
pub fn categories_of(f: &FullFacts) -> Map<String, Value> {
    const FIELDS: [&str; 4] = ["id", "name", "pos", "gone"];
    let mut live: Vec<((Id, f64), Value)> = f
        .categories
        .iter()
        .filter(|(_, c)| !c.yes("gone") && c.s("name").is_some())
        .map(|(id, c)| {
            let mut sum =
                json!({ "name": c.s("name"), "pos": c.get("pos").cloned().unwrap_or(Value::Null) });
            let style = style_in(&CATEGORY_STYLES, c.get("style"));
            if let Some(s) = style {
                sum["style"] = json!(s);
            }
            let known: Vec<&str> = FIELDS
                .iter()
                .copied()
                .chain(style.map(|_| "style"))
                .collect();
            if let Some(extra) = extra_of(c, &known) {
                sum["extra"] = extra;
            }
            ((id.clone(), c.n("pos").unwrap_or(f64::NAN)), sum)
        })
        .collect();
    live.sort_by(|a, b| by_pos_then_id(&a.0, &b.0));
    live.into_iter()
        .take(CATEGORIES_MAX)
        .map(|((id, _), v)| (id.to_string(), v))
        .collect()
}

/// The live separators (not gone), the `SEPARATORS_MAX` lowest by place then id. A category that
/// isn't a short id reads as none.
pub const SEPARATORS_MAX: usize = 50;
pub fn separators_of(f: &FullFacts) -> Map<String, Value> {
    const FIELDS: [&str; 5] = ["id", "label", "cat", "pos", "gone"];
    let mut live: Vec<((Id, f64), Value)> = f
        .chseps
        .iter()
        .filter(|(_, c)| !c.yes("gone") && c.s("label").is_some())
        .map(|(id, c)| {
            let mut sum = json!({
                "label": c.s("label"),
                "cat": short_id_or(c.get("cat")),
                "pos": c.get("pos").cloned().unwrap_or(Value::Null),
            });
            let style = style_in(&SEPARATOR_STYLES, c.get("style"));
            if let Some(s) = style {
                sum["style"] = json!(s);
            }
            let known: Vec<&str> = FIELDS
                .iter()
                .copied()
                .chain(style.map(|_| "style"))
                .collect();
            if let Some(extra) = extra_of(c, &known) {
                sum["extra"] = extra;
            }
            ((id.clone(), c.n("pos").unwrap_or(f64::NAN)), sum)
        })
        .collect();
    live.sort_by(|a, b| by_pos_then_id(&a.0, &b.0));
    live.into_iter()
        .take(SEPARATORS_MAX)
        .map(|((id, _), v)| (id.to_string(), v))
        .collect()
}

/// The category of each channel that has a `chcat`.
pub fn chcats_of(f: &FullFacts) -> Map<String, Value> {
    const FIELDS: [&str; 3] = ["ch", "cat", "sync"];
    f.chcats
        .iter()
        .map(|(ch, c)| {
            let cat = match c.get("cat") {
                None | Some(Value::Null) => Value::Null,
                Some(v) => v.clone(),
            };
            let mut sum = json!({ "cat": cat, "sync": c.yes("sync") });
            if let Some(extra) = extra_of(c, &FIELDS) {
                sum["extra"] = extra;
            }
            (ch.to_string(), sum)
        })
        .collect()
}

/// What the builder reads of a room: its index and current state, the evaluation behind it, its
/// heads, and the stored events it dropped.
pub struct SummarySource<'a> {
    pub ix: &'a Ix,
    pub unknown_rules: Option<i64>,
    pub unknown_count: usize,
    pub gone: &'a HashMap<Id, bool>,
    pub state: &'a State,
    pub fe: &'a FastEval,
    /// The heads of the held events.
    pub heads: Vec<Id>,
    pub vouch_walk: usize,
}

/// What a summary keeps for the next: an identity's entry is worked out again only when an
/// event whose status changed (or a new one) touches it, or a code it was invited with changed.
#[derive(Clone, Default)]
pub struct SumMemo {
    ix_token: u64,
    codes: Vec<u8>,
    members: Map<String, Value>,
    usable: String,
}

fn empty_summary(rules: Value, count: usize) -> Value {
    json!({
        "rules": rules, "owners": [], "creator": null, "members": {}, "roles": {}, "everyone": 0,
        "channels": {}, "overwrites": {}, "categories": {}, "chcats": {}, "separators": {},
        "settings": null, "profiles": null, "about": null, "store": null, "memberList": null,
        "colors": null, "features": null, "forums": {}, "channelFeatures": {}, "intake": {}, "annc": {},
        "followWrites": {}, "fol": {}, "fwr": {}, "hooks": {}, "hooksOut": {}, "frames": {},
        "guestMods": {}, "joinMode": null, "joins": null, "files": null, "autoState": null,
        "visitors": null, "codes": {}, "upgraded": false, "upgrades": [], "forks": [], "heads": [],
        "count": count, "ownerCount": 0,
    })
}

fn keyed(m: &crate::reach::Map<Id, C>) -> Value {
    Value::Object(m.iter().map(|(k, v)| (k.to_string(), content(v))).collect())
}

/// The summary of `src`, from scratch, or reusing the entries of `prev` (the memo of the build
/// before, of the same index) that nothing touched since.
pub fn build_summary(src: &SummarySource, prev: Option<&SumMemo>) -> (Value, Option<SumMemo>) {
    let ix = src.ix;
    if let Some(r) = src.unknown_rules {
        return (empty_summary(json!(r), src.unknown_count), None);
    }
    let Some(g) = ix.genesis else {
        return (empty_summary(Value::Null, 0), None);
    };
    let facts = src.state.facts(ix);
    let f = facts.full();
    let fe = src.fe;
    let mut codes = Map::new();
    for (id, cf) in &f.codes {
        let c = &ix.ev[ix.code_ev[id]].c;
        let mut x = json!({ "a": &*cf.a, "h": c.get("h").cloned().unwrap_or(Value::Null) });
        if let Some(l) = c.get("label").filter(|v| v.is_string()) {
            x["label"] = l.clone();
        }
        if let Some(e) = c.get("exp").filter(|v| v.is_number()) {
            x["exp"] = e.clone();
        }
        if let Some(ch) = c
            .s("ch")
            .filter(|ch| !ch.is_empty() && ch.encode_utf16().count() <= 64)
        {
            x["ch"] = json!(ch);
        }
        if let Some(max) = c
            .get("max")
            .and_then(Value::as_f64)
            .filter(|m| m.fract() == 0.0 && (1.0..=100.0).contains(m))
        {
            x["max"] = json!(max as i64);
        }
        codes.insert(id.to_string(), x);
    }
    let mut usable: Vec<&Id> = f
        .code_ok
        .iter()
        .filter(|c| !f.code_dead.contains(*c))
        .collect();
    usable.sort_by(|a, b| js::cmp(a, b));
    let usable = usable
        .iter()
        .map(|s| &***s)
        .collect::<Vec<&str>>()
        .join(",");
    let status: Vec<u8> = (0..ix.n)
        .map(|i| {
            u8::from(fe.in_s(i))
                | u8::from(fe.is_void_i(i)) << 1
                | u8::from(fe.is_eff_i(i)) << 2
                | u8::from(fe.eq.x[i] == 1) << 3
        })
        .collect();
    let memo = prev.filter(|p| p.ix_token == ix.token);
    let mut all = memo.is_none();
    let mut touched: Vec<Id> = Vec::new();
    let touch_one = |t: &mut Vec<Id>, x: &str| {
        if !t.iter().any(|y| &**y == x) {
            t.push(js::id(x));
        }
    };
    if let Some(memo) = memo {
        let mut any = false;
        let mut i = 0;
        while i < ix.n && !all {
            if i >= memo.codes.len() || status[i] != memo.codes[i] {
                let e = &ix.ev[i];
                let c = &e.c;
                touch_one(&mut touched, &e.a);
                if let Some(to) = c.s("to") {
                    touch_one(&mut touched, to);
                }
                if let Some(ik) = c.s("ik") {
                    touch_one(&mut touched, ik);
                }
                let r = match &*e.t {
                    "role_create" => Some(&*e.id),
                    _ => c.s("role"),
                };
                if &*e.t == "genesis" || r == Some(EVERYONE) {
                    all = true;
                } else if let Some(r) = r
                    && e.t.starts_with("role_")
                {
                    for t in ix.held_by.get(r).into_iter().flatten() {
                        touch_one(&mut touched, t);
                    }
                }
                any = true;
            }
            i += 1;
        }
        // Any event of a third member may vouch for a pending invite, or stop doing so (W3(e)).
        if any {
            for ik in f.pending.keys() {
                touch_one(&mut touched, ik);
            }
        }
        // A reset counts by its author's standing: whoever they reset is worked out with them.
        for a in touched.clone() {
            for t in ix.profile_reset_by.get(&a).into_iter().flatten() {
                touch_one(&mut touched, t);
            }
        }
        if memo.usable != usable {
            for l in ix.code_adds.values() {
                for &gi in l {
                    if let Some(to) = ix.ev[gi].c.s("to") {
                        touch_one(&mut touched, to);
                    }
                }
            }
        }
    }
    let mut members: Map<String, Value> = match (all, memo) {
        (false, Some(m)) => m.members.clone(),
        _ => Map::new(),
    };
    let who: Vec<Id> = match all {
        true => {
            let mut w: Vec<Id> = Vec::new();
            let mut seen: HashSet<Id> = HashSet::new();
            for k in ix
                .by_author
                .keys()
                .chain(ix.add_ev.keys())
                .chain(ix.ban_ev.keys())
                .chain(ix.rem_ev.keys())
            {
                if seen.insert(k.clone()) {
                    w.push(k.clone());
                }
            }
            w
        }
        false => touched,
    };
    for ik in who {
        members.remove(&*ik);
        if let Some(sum) = member_sum(src, &*facts, &f, &ik) {
            members.insert(ik.to_string(), sum);
        }
    }
    let ge = &ix.ev[g];
    let forks = src.state.forks();
    let forks: Vec<Id> = forks
        .borrow()
        .f
        .iter()
        .filter(|(_, v)| **v < i64::MAX)
        .map(|(k, _)| k.clone())
        .collect();
    let owner_count: usize = f
        .owners
        .iter()
        .map(|o| ix.by_author.get(o).map_or(0, Vec::len))
        .sum();
    let profiles = f
        .profile_mode
        .as_ref()
        .and_then(|m| m.s("mode"))
        .filter(|m| MODES.contains(m))
        .map_or(Value::Null, |m| json!(m));
    let summary = json!({
        "rules": ge.c.get("rules").cloned().unwrap_or(Value::Null),
        "owners": ids(f.owners.iter().cloned()),
        "creator": &*ge.a,
        "born": ge.ts,
        "members": members,
        "roles": roles_of(&f, ix),
        "everyone": f.bits.get(EVERYONE).copied().unwrap_or(0),
        "channels": keyed(&f.channels),
        "overwrites": overwrites_of(&f),
        "categories": categories_of(&f),
        "chcats": chcats_of(&f),
        "separators": separators_of(&f),
        "settings": opt(f.setting.clone()),
        "profiles": profiles,
        "about": opt(f.about.clone()),
        "store": opt(f.store.clone()),
        "memberList": opt(f.member_list.clone()),
        "colors": opt(f.colors.clone()),
        "features": opt(f.features.clone()),
        "forums": keyed(&f.forums),
        "channelFeatures": keyed(&f.channel_features),
        "intake": keyed(&f.intake),
        "annc": keyed(&f.annc),
        "followWrites": Value::Object(f.follow_writes.iter().map(|(k, v)| (k.to_string(), stamp(v))).collect()),
        "fol": keyed(&f.fol),
        "fwr": keyed(&f.fwr),
        "hooks": keyed(&f.hooks),
        "hooksOut": keyed(&f.hooks_out),
        "frames": keyed(&f.frames),
        "guestMods": keyed(&f.guest_mods),
        "joinMode": opt(f.join_mode.clone()),
        "joins": opt(f.joins.clone()),
        "files": opt(f.files.clone()),
        "autoState": opt(f.auto_state.clone()),
        "visitors": opt(f.visitors.clone()),
        "codes": codes,
        "upgraded": !f.upgraded.is_empty(),
        "upgrades": ids(f.upgraded.iter().cloned()),
        "forks": ids(forks),
        "heads": ids(src.heads.iter().cloned()),
        "count": ix.n - src.gone.len(),
        "ownerCount": owner_count,
    });
    let members = summary["members"].as_object().cloned().unwrap_or_default();
    (
        summary,
        Some(SumMemo {
            ix_token: ix.token,
            codes: status,
            members,
            usable,
        }),
    )
}

/// One identity's entry of the summary (none for someone who was never let in).
fn member_sum(src: &SummarySource, fq: &dyn Facts, f: &FullFacts, ik: &str) -> Option<Value> {
    let ix = src.ix;
    let fe = src.fe;
    let m = if f.mem.contains(ik) {
        "join"
    } else if f.ban.contains(ik) {
        "ban"
    } else if f.pending.contains_key(ik) {
        "invite"
    } else {
        "leave"
    };
    let has_list = |l: &crate::reach::Map<Id, Vec<usize>>| l.get(ik).is_some_and(|l| !l.is_empty());
    if m == "leave" && !(has_list(&ix.mem_ev) || has_list(&ix.add_ev)) {
        return None;
    }
    if !ix.by_author.contains_key(ik)
        && !ix.add_ev.contains_key(ik)
        && !ix.ban_ev.contains_key(ik)
        && !ix.rem_ev.contains_key(ik)
    {
        return None;
    }
    let mut sum = json!({
        "m": m,
        "rank": rank_json(&rank(fq, ik)),
        "perms": if m == "join" { perms_q(fq, ik) } else { 0 },
        "roles": ids(f.holds.get(ik).map(|h| h.iter().cloned().collect::<Vec<_>>()).unwrap_or_default()),
        "devs": ids(f.devs.get(ik).map(|h| h.iter().cloned().collect::<Vec<_>>()).unwrap_or_default()),
        "profile": f.profile.get(ik).map_or(Value::Null, content),
    });
    if m == "join"
        && let Some(a) = f.admins.get(ik)
    {
        sum["admin"] = admin_json(a);
    }
    if m == "leave" || m == "ban" {
        let last = ix
            .rem_ev
            .get(ik)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&d| fe.is_eff_i(d))
            .max();
        if let Some(last) = last {
            sum["rem"] = json!(&*ix.ids[last]);
            sum["by"] = json!(&*ix.ev[last].a);
            sum["remT"] = json!(&*ix.ev[last].t);
            sum["remTs"] = json!(ix.ev[last].ts);
        }
    }
    // Out with no removal of their own: who let them in, read from their latest join (cut).
    if m == "leave" && sum.get("rem").is_none() {
        let j = ix
            .mem_ev
            .get(ik)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&g| fe.in_s(g) && &*ix.ev[g].t == "join")
            .max();
        if let Some(j) = j {
            let_in(src, &mut sum, ik, j);
        }
    }
    if m == "invite" {
        let pend = f.pending.get(ik).cloned().unwrap_or_default();
        sum["adds"] = ids(pend.iter().map(|p| p.id.clone()));
        let mut inviters: Vec<Id> = Vec::new();
        for p in pend.iter() {
            if !inviters.contains(&p.a) {
                inviters.push(p.a.clone());
            }
        }
        sum["inviters"] = ids(inviters);
        if !pend.iter().any(|p| vouched(src, f, &p.id, ik)) {
            sum["waits"] = json!(true);
        }
    }
    if m == "ban" {
        let mut k: Option<Rank> = None;
        for r in f.eff_ban_k.get(ik).iter().flat_map(|l| l.iter()) {
            if k.as_ref().is_none_or(|k| gt(r, k)) {
                k = Some(r.clone());
            }
        }
        if let Some(k) = k {
            sum["banRank"] = rank_json(&k);
        }
        let rules = ix.rules();
        let unbans = ix.unban_ev.get(ik).map_or(EMPTY, Vec::as_slice);
        let standing: Vec<usize> = ix
            .ban_ev
            .get(ik)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&b| {
                fe.in_s(b)
                    && fe.is_eff_i(b)
                    && !unbans.iter().any(|&u| {
                        fe.in_s(u)
                            && !fe.is_void_i(u)
                            && ix.before(b, u)
                            && cmp(ix.k(u), ix.k(b)) != std::cmp::Ordering::Less
                    })
            })
            .collect();
        let terms: Vec<_> = standing
            .iter()
            .map(|&b| {
                (
                    ban_terms(rules, &ix.ev[b].c),
                    ix.ev[b].a.clone(),
                    ix.ev[b].ts as f64,
                )
            })
            .collect();
        let ends: Vec<_> = terms
            .iter()
            .map(|(t, by, _)| (t.clone(), by.clone()))
            .collect();
        if let Some(end) = ban_end(&ends) {
            sum["banUntil"] = num(end.until);
            sum["banBy"] = json!(&*end.by);
        }
        if let Some(reason) = ban_reason(&terms) {
            sum["banReason"] = json!(reason);
        }
    }
    if m == "join" {
        let j = ix
            .mem_ev
            .get(ik)
            .map_or(EMPTY, Vec::as_slice)
            .iter()
            .copied()
            .filter(|&g| fe.in_s(g) && !fe.is_void_i(g))
            .max();
        if let Some(j) = j {
            sum["joinTs"] = json!(ix.ev[j].ts);
            sum["joinId"] = json!(&*ix.ids[j]);
            if &*ix.ev[j].t == "join" {
                let_in(src, &mut sum, ik, j);
            }
        }
        if let Some(reset) = f.profile_reset.get(ik) {
            sum["reset"] = reset_json(reset);
        }
        let from_profile = sum["profile"]
            .get("binding")
            .filter(|v| !v.is_null())
            .cloned();
        let binding = from_profile.or_else(|| j.and_then(|j| ix.ev[j].c.get("binding").cloned()));
        if let Some(b) = binding.filter(Value::is_string) {
            sum["binding"] = b;
        }
        let live = |x: usize| fe.in_s(x) && !fe.is_void_i(x);
        let eff = |x: usize| fe.in_s(x) && fe.is_eff_i(x);
        if let Some(t) = timeout_write(ix, ik, &live, &eff) {
            sum["timeoutUntil"] = num(timeout_end(ix.ev[t].ts, &ix.ev[t].c));
            sum["timeoutBy"] = json!(&*ix.ev[t].a);
            if let Some(reason) = timeout_reason(&ix.ev[t].c) {
                sum["timeoutReason"] = json!(reason);
            }
        }
    }
    Some(sum)
}

/// Who let `ik` in by its join `j`: the author of the latest invite of it in j's past, and the
/// issuer of the code that invite named.
fn let_in(src: &SummarySource, sum: &mut Value, ik: &str, j: usize) {
    let ix = src.ix;
    let Some((add, code)) = invite_of(ix, src.fe, ik, j) else {
        return;
    };
    sum["via"] = json!(&**poster(&ix.ev[add]));
    if let Some(id) = ix.ev[add].c.get("code").filter(|v| v.is_string()) {
        sum["codeId"] = id.clone();
    }
    let Some(code) = code else { return };
    sum["code"] = json!(&*ix.ev[code].a);
    if let Some(label) = ix.ev[code].c.get("label").filter(|v| v.is_string()) {
        sum["codeLabel"] = label.clone();
    }
}

/// The invite join `j` of `ik` used (the latest admitted `add` of `ik` in its past), and the
/// `code` event that invite names.
pub fn invite_of(ix: &Ix, fe: &FastEval, ik: &str, j: usize) -> Option<(usize, Option<usize>)> {
    let add = ix
        .add_ev
        .get(ik)
        .map_or(EMPTY, Vec::as_slice)
        .iter()
        .copied()
        .filter(|&a| fe.in_s(a) && ix.has(j, a))
        .max()?;
    let code = ix.ev[add]
        .c
        .s("code")
        .and_then(|c| ix.code_ev.get(c).copied());
    Some((add, code))
}

/// Whether the invite `add` of `to` lets a join in by W3(e): an owner's, or one that an admitted
/// ACL event of a third identity has in its past (looked for among its descendants).
fn vouched(src: &SummarySource, f: &FullFacts, add: &str, to: &str) -> bool {
    let ix = src.ix;
    let fe = src.fe;
    let Some(&p) = ix.at.get(add) else {
        return true;
    };
    let by = poster(&ix.ev[p]).clone();
    if f.owners.contains(&by) {
        return true;
    }
    let mut seen: HashSet<usize> = HashSet::from([p]);
    let mut queue: Vec<usize> = ix.kids[p].clone();
    let walk = src.vouch_walk;
    let mut at = 0;
    while at < queue.len() && seen.len() < walk {
        let q = queue[at];
        at += 1;
        if !seen.insert(q) {
            continue;
        }
        let a = poster(&ix.ev[q]);
        if fe.in_s(q) && fe.eq.x[q] == 0 && *a != by && &**a != to {
            return true;
        }
        for &k in &ix.kids[q] {
            if !seen.contains(&k) {
                queue.push(k);
            }
        }
    }
    seen.len() >= walk
}

/// Whether two summaries hold the same state, whatever the order of their keys and of the lists
/// that are sets.
pub fn canonical_summary(s: &Value) -> String {
    const SETS: [&str; 7] = [
        "roles", "devs", "adds", "inviters", "upgrades", "forks", "heads",
    ];
    fn norm(x: &Value, k: &str) -> Value {
        match x {
            Value::Array(l) => {
                let out: Vec<Value> = l.iter().map(|v| norm(v, "")).collect();
                match SETS.contains(&k) {
                    true => {
                        let mut t: Vec<String> = out
                            .iter()
                            .map(|v| serde_json::to_string(v).expect("json"))
                            .collect();
                        t.sort_by(|a, b| js::cmp(a, b));
                        Value::Array(t.into_iter().map(Value::String).collect())
                    }
                    false => Value::Array(out),
                }
            }
            Value::Object(m) => {
                Value::Object(m.iter().map(|(k, v)| (k.clone(), norm(v, k))).collect())
            }
            v => v.clone(),
        }
    }
    serde_json::to_string(&norm(s, "")).expect("json")
}

/// The summary entries kept by id: a delta puts and deletes them one by one.
const KEYED: [&str; 19] = [
    "members",
    "roles",
    "channels",
    "overwrites",
    "categories",
    "chcats",
    "forums",
    "channelFeatures",
    "intake",
    "annc",
    "followWrites",
    "fol",
    "fwr",
    "hooks",
    "hooksOut",
    "frames",
    "guestMods",
    "separators",
    "codes",
];

/// The summary of a room nothing is known of.
pub fn no_summary() -> Value {
    empty_summary(Value::Null, 0)
}

/// What changed from summary `a` to `b`: top-level fields that differ, and per keyed field the
/// entries put and the ids deleted. None when nothing changed.
pub fn diff_summary(a: &Value, b: &Value) -> Option<Value> {
    let empty = Map::new();
    let mut out = Map::new();
    let mut top = Map::new();
    for (k, v) in b.as_object().into_iter().flatten() {
        if KEYED.contains(&k.as_str()) {
            continue;
        }
        if a.get(k) != Some(v) {
            top.insert(k.clone(), v.clone());
        }
    }
    if !top.is_empty() {
        out.insert("top".into(), Value::Object(top));
    }
    let mut puts = Map::new();
    let mut dels = Map::new();
    for k in KEYED {
        let x = a.get(k).and_then(Value::as_object).unwrap_or(&empty);
        let y = b.get(k).and_then(Value::as_object).unwrap_or(&empty);
        let put: Map<String, Value> = y
            .iter()
            .filter(|(id, v)| x.get(*id) != Some(*v))
            .map(|(id, v)| (id.clone(), v.clone()))
            .collect();
        let del: Vec<Value> = x
            .keys()
            .filter(|id| !y.contains_key(*id))
            .map(|id| Value::String(id.clone()))
            .collect();
        if !put.is_empty() {
            puts.insert(k.into(), Value::Object(put));
        }
        if !del.is_empty() {
            dels.insert(k.into(), Value::Array(del));
        }
    }
    if !puts.is_empty() {
        out.insert("put".into(), Value::Object(puts));
    }
    if !dels.is_empty() {
        out.insert("del".into(), Value::Object(dels));
    }
    (!out.is_empty()).then_some(Value::Object(out))
}
