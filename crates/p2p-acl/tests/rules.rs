//! The rules read in one state: what content needs in its channel, what overwrites allow, who
//! reads history, and what a ban says about its end, reason and wipe window.

mod common;

use std::rc::Rc;

use common::{content, ev};
use rchat_p2p_acl::facts::FullFacts;
use rchat_p2p_acl::js::{self, Id};
use rchat_p2p_acl::reach::Set;
use rchat_p2p_acl::rules::*;
use rchat_perms::registry::value as bit;
use rchat_perms::rules::{from_wire, to_wire};
use serde_json::{Value, json};

fn wire_at(rules: i64, names: &[&str]) -> u32 {
    to_wire(names.iter().map(|n| bit(n)).fold(0, |a, b| a | b), rules, 0)
}
fn wire(names: &[&str]) -> u32 {
    wire_at(RULES_NEXT, names)
}

fn set(xs: &[&str]) -> Set<Id> {
    xs.iter().map(|x| js::id(x)).collect()
}

/// A room of `rules` with members holding roles, and channel `c` with the overwrite rows `rows`.
fn room(
    rules: i64,
    roles: &[(&str, u32, f64)],
    holders: &[(&str, &[&str])],
    everyone: u32,
    channels: &[(&str, Value)],
    rows: &[(&str, &str, Value)],
) -> FullFacts {
    let mut f = FullFacts {
        rules: Some(rules),
        owners: set(&["o"]),
        ..FullFacts::default()
    };
    f.mem.insert(js::id("o"));
    f.bits.insert(js::id(EVERYONE), everyone);
    for (r, b, p) in roles {
        f.roles.insert(js::id(r));
        f.bits.insert(js::id(r), *b);
        f.pos.insert(js::id(r), *p);
    }
    for (who, held) in holders {
        f.mem.insert(js::id(who));
        f.holds.insert(js::id(who), Rc::new(set(held)));
    }
    for (ch, c) in channels {
        f.channels.insert(js::id(ch), Rc::new(content(c.clone())));
    }
    for (ch, subj, o) in rows {
        f.overwrites
            .entry(js::id(ch))
            .or_default()
            .insert(js::id(subj), Rc::new(content(o.clone())));
    }
    f
}

fn base5() -> u32 {
    wire(&[
        "ViewChannels",
        "SendMessages",
        "AddReactions",
        "AttachFiles",
        "StartThreads",
        "Connect",
        "Speak",
        "Video",
    ])
}

/// An owner 'o', a channel manager 'm' (role 'mgr' at 5), a moderator 'd' ('mod' at 3 with Manage
/// messages), a pinner 'q' ('pin' at 2 with Pin messages) and a member 'p' ('low' at 1), in
/// channel 'c'.
fn content_room(rules: i64, rows: &[(&str, Value)]) -> FullFacts {
    let later = rules >= RULES_NEXT;
    let pin = match later {
        true => wire(&["PinMessages", "BypassSlowmode", "MentionEveryone"]),
        false => 0,
    };
    let rows: Vec<(&str, &str, Value)> = rows.iter().map(|(s, o)| ("c", *s, o.clone())).collect();
    room(
        rules,
        &[
            ("mgr", MANAGE_CHANNELS, 5.0),
            ("mod", MANAGE_MESSAGES, 3.0),
            ("pin", pin, 2.0),
            ("low", 0, 1.0),
        ],
        &[
            ("m", &["mgr"]),
            ("d", &["mod"]),
            ("q", &["pin"]),
            ("p", &["low"]),
        ],
        if later { base5() } else { VIEW | SEND },
        &[("c", json!({ "kind": "text", "slow": 30 }))],
        &rows,
    )
}

#[test]
fn schedules_stage_requires_a_room_grant_or_server_moderation() {
    let f = room(
        RULES_NEXT,
        &[
            ("clean", MANAGE_MESSAGES, 1.0),
            ("manage", CHANNELS, 2.0),
            ("kick", KICK, 3.0),
        ],
        &[
            ("reader", &[]),
            ("cleaner", &["clean"]),
            ("manager", &["manage"]),
            ("moderator", &["kick"]),
        ],
        base5(),
        &[
            ("c", json!({"kind":"voice"})),
            ("other", json!({"kind":"voice"})),
        ],
        &[("c", "u:reader", json!({"allow":MANAGE_MESSAGES}))],
    );
    for who in ["o", "manager", "moderator", "reader"] {
        assert!(schedules_stage(&f, who, "c"), "{who}");
    }
    assert!(!schedules_stage(&f, "reader", "other"));
    assert!(!schedules_stage(&f, "cleaner", "c"));
}

fn att() -> Value {
    json!([{ "h": "A".repeat(43), "size": 1, "blocks": 1, "name": "a.txt", "mime": "text/plain" }])
}

fn lack(f: &FullFacts, who: &str, t: &str, c: Option<Value>) -> Option<&'static str> {
    let c = c.map(content);
    content_lack(f, who, "c", t, c.as_ref(), None, false).map(Lack::name)
}

#[test]
fn each_kind_needs_its_own_permission_in_the_channel() {
    let f = content_room(
        RULES_NEXT,
        &[(
            "r:low",
            json!({ "deny": wire(&["AddReactions", "AttachFiles"]) }),
        )],
    );
    assert_eq!(lack(&f, "p", "msg", Some(json!({ "body": "hi" }))), None);
    assert_eq!(
        lack(&f, "p", "msg", Some(json!({ "body": "", "att": att() }))),
        Some("attach")
    );
    let fwd = json!({ "body": "", "fwd": { "name": "x", "ts": 1, "body": "", "att": att() } });
    assert_eq!(lack(&f, "p", "msg", Some(fwd)), Some("attach"));
    assert_eq!(
        lack(&f, "d", "msg", Some(json!({ "body": "", "att": att() }))),
        None
    );
    let react = |on: bool| Some(json!({ "target": "t", "key": "x", "on": on }));
    assert_eq!(lack(&f, "p", "react", react(true)), Some("react"));
    assert_eq!(lack(&f, "p", "react", react(false)), None);
    assert_eq!(lack(&f, "d", "react", react(true)), None);
    let pin = || Some(json!({ "target": "t", "on": true }));
    assert_eq!(lack(&f, "p", "pin", pin()), Some("pin"));
    assert_eq!(lack(&f, "d", "pin", pin()), Some("pin"));
    assert_eq!(lack(&f, "q", "pin", pin()), None);
    assert_eq!(lack(&f, "o", "pin", pin()), None);
    assert_eq!(
        lack(&f, "p", "edit", Some(json!({ "target": "t", "body": "x" }))),
        None
    );
}

#[test]
fn sending_decides_everything_but_reactions_and_view_decides_those() {
    let quiet = content_room(
        RULES_NEXT,
        &[("r:everyone", json!({ "deny": wire(&["SendMessages"]) }))],
    );
    assert_eq!(
        lack(&quiet, "p", "msg", Some(json!({ "body": "hi" }))),
        Some("send")
    );
    assert_eq!(
        lack(
            &quiet,
            "q",
            "pin",
            Some(json!({ "target": "t", "on": true }))
        ),
        Some("send")
    );
    assert_eq!(
        lack(
            &quiet,
            "p",
            "react",
            Some(json!({ "target": "t", "key": "x", "on": true }))
        ),
        None
    );
    assert_eq!(
        lack(
            &quiet,
            "m",
            "msg",
            Some(json!({ "body": "hi", "att": att() }))
        ),
        None
    );
    let hidden = content_room(
        RULES_NEXT,
        &[("u:p", json!({ "deny": wire(&["ViewChannels"]) }))],
    );
    assert_eq!(
        lack(
            &hidden,
            "p",
            "react",
            Some(json!({ "target": "t", "key": "x", "on": false }))
        ),
        Some("react")
    );
    assert_eq!(
        lack(&hidden, "p", "msg", Some(json!({ "body": "hi" }))),
        Some("send")
    );
}

#[test]
fn a_deletion_asks_for_view_only() {
    let quiet = content_room(
        RULES_NEXT,
        &[("r:everyone", json!({ "deny": wire(&["SendMessages"]) }))],
    );
    let take = || Some(json!({ "target": "t", "ch": "c" }));
    assert_eq!(
        lack(&quiet, "p", "msg", Some(json!({ "body": "hi" }))),
        Some("send")
    );
    assert_eq!(lack(&quiet, "d", "redact", take()), None);
    assert_eq!(lack(&quiet, "p", "redact", take()), None);
    assert_eq!(lack(&quiet, "p", "redact", None), None);
    let hidden = content_room(
        RULES_NEXT,
        &[("u:p", json!({ "deny": wire(&["ViewChannels"]) }))],
    );
    assert_eq!(lack(&hidden, "p", "redact", take()), Some("send"));
    assert_eq!(lack(&hidden, "d", "redact", take()), None);
}

#[test]
fn content_held_without_its_body_asks_for_the_least_its_kind_needs() {
    let f = content_room(
        RULES_NEXT,
        &[(
            "r:low",
            json!({ "deny": wire(&["AddReactions", "AttachFiles"]) }),
        )],
    );
    assert_eq!(lack(&f, "p", "react", None), None);
    assert_eq!(lack(&f, "p", "msg", None), None);
    assert_eq!(lack(&f, "p", "pin", None), Some("pin"));
}

#[test]
fn pins_deletes_mentions_and_slow_mode_each_have_their_permission() {
    let f = content_room(RULES_NEXT, &[]);
    let all = ["o", "m", "d", "q", "p"];
    let each =
        |p: &dyn Fn(&str) -> bool, who: &[&str]| who.iter().map(|w| p(w)).collect::<Vec<_>>();
    assert_eq!(
        each(&|w| may_pin(&f, w, "c", None), &all),
        [true, false, false, true, false]
    );
    assert_eq!(
        each(&|w| may_delete(&f, w, "c", false, None), &all),
        [true, false, true, false, false]
    );
    assert_eq!(
        each(&|w| skips_slow_mode(&f, w, "c", None), &all),
        [true, true, false, true, false]
    );
    assert_eq!(
        each(
            &|w| may_mention_everyone(&f, w, "c", None),
            &["o", "d", "q", "p"]
        ),
        [true, false, true, false]
    );
    let denied = content_room(
        RULES_NEXT,
        &[
            (
                "r:pin",
                json!({ "deny": wire(&["PinMessages", "BypassSlowmode", "MentionEveryone"]) }),
            ),
            ("u:p", json!({ "allow": wire(&["PinMessages"]) })),
        ],
    );
    assert!(!may_pin(&denied, "q", "c", None));
    assert!(may_pin(&denied, "p", "c", None));
    assert!(!skips_slow_mode(&denied, "q", "c", None));
    assert!(!may_mention_everyone(&denied, "q", "c", None));
    assert!(holds_in(&denied, "o", "c", "PinMessages", None, false));
}

#[test]
fn up_to_rules_4_manage_messages_pins_and_deletes_and_leaves_slow_mode_out() {
    let f = content_room(
        RULES_TEXT_ONLY,
        &[("u:d", json!({ "deny": MANAGE_MESSAGES }))],
    );
    let who = ["o", "m", "d", "p"];
    let each = |p: &dyn Fn(&str) -> bool| who.iter().map(|w| p(w)).collect::<Vec<_>>();
    assert_eq!(
        each(&|w| may_pin(&f, w, "c", None)),
        [true, false, true, false]
    );
    assert_eq!(
        each(&|w| may_delete(&f, w, "c", false, None)),
        [true, false, true, false]
    );
    assert_eq!(
        each(&|w| skips_slow_mode(&f, w, "c", None)),
        [true, true, false, false]
    );
    assert!(skips_slow_mode(
        &content_room(RULES_TEXT_ONLY, &[]),
        "d",
        "c",
        None
    ));
}

fn decide(f: &FullFacts, t: &str, a: &str, c: Value) -> bool {
    authority(&ev("e", t, a, "x", 0, &[], c), f)
}

#[test]
fn the_authority_of_a_pin_and_of_a_redaction_follows_the_channel() {
    let next = content_room(
        RULES_NEXT,
        &[("r:mod", json!({ "deny": wire(&["DeleteMessages"]) }))],
    );
    let current = content_room(
        RULES_TEXT_ONLY,
        &[("r:mod", json!({ "deny": MANAGE_MESSAGES }))],
    );
    assert!(decide(&next, CONTENT_PIN, "q", json!({ "ch": "c" })));
    assert!(!decide(&next, CONTENT_PIN, "d", json!({ "ch": "c" })));
    assert!(decide(&current, CONTENT_PIN, "d", json!({ "ch": "c" })));
    assert!(!decide(
        &next,
        CONTENT_REDACT,
        "d",
        json!({ "to": "p", "ch": "c" })
    ));
    assert!(decide(
        &next,
        CONTENT_REDACT,
        "d",
        json!({ "to": "p", "ch": "other" })
    ));
    assert!(decide(
        &current,
        CONTENT_REDACT,
        "d",
        json!({ "to": "p", "ch": "c" })
    ));
    assert!(decide(
        &next,
        CONTENT_REDACT,
        "p",
        json!({ "to": "p", "ch": "c" })
    ));
    assert!(decide(
        &next,
        CONTENT_REDACT,
        "o",
        json!({ "to": "d", "ch": "c" })
    ));
}

/// An owner, a channel manager 'm' ('mgr' at 5), a moderator 'd' ('mod' at 3, Manage messages)
/// and a member 'p' ('low' at 1).
fn overwrite_room(rules: i64, rows: &[(&str, Value)], mgr: u32) -> FullFacts {
    let rows: Vec<(&str, &str, Value)> = rows.iter().map(|(s, o)| ("c", *s, o.clone())).collect();
    room(
        rules,
        &[
            ("mgr", mgr, 5.0),
            ("mod", MANAGE_MESSAGES, 3.0),
            ("low", 0, 1.0),
        ],
        &[("m", &["mgr"]), ("d", &["mod"]), ("p", &["low"])],
        wire(&["ViewChannels", "SendMessages", "AddReactions"]),
        &[("c", json!({ "kind": "text" }))],
        &rows,
    )
}

fn chperm(f: &FullFacts, a: &str, subj: &str, allow: u32, deny: u32) -> bool {
    decide(
        f,
        "chperm",
        a,
        json!({ "ch": "c", "subj": subj, "allow": allow, "deny": deny }),
    )
}

#[test]
fn a_rules_version_this_app_does_not_decide_under_reads_as_the_current_one() {
    let read: Vec<i64> = [Some(2), Some(4), Some(5), Some(3), Some(7), None]
        .into_iter()
        .map(rules_of)
        .collect();
    assert_eq!(read, [2, 4, 5, 6, 6, 6]);
    assert_eq!(RULES_NEXT, RULES_TEXT_ONLY + 1);
}

#[test]
fn manage_channels_passes_base_bits_only_and_owners_keep_moderation_bits() {
    let rows = [(
        "r:everyone",
        json!({ "deny": wire(&["ViewChannels", "DeleteMessages"]) }),
    )];
    let next = overwrite_room(RULES_NEXT, &rows, MANAGE_CHANNELS | MANAGE_MESSAGES);
    let current = overwrite_room(RULES_TEXT_ONLY, &rows, MANAGE_CHANNELS | MANAGE_MESSAGES);
    let mask =
        |f: &FullFacts, who: &str| from_wire(channel_perms(f, who, "c", None, false), RULES_NEXT);
    assert_eq!(channel_perms(&current, "m", "c", None, false), 0x7fff_ffff);
    assert_eq!(mask(&next, "m") & bit("DeleteMessages"), 0);
    assert_eq!(mask(&next, "m") & bit("SendMessages"), bit("SendMessages"));
    assert_eq!(
        mask(&next, "o") & bit("DeleteMessages"),
        bit("DeleteMessages")
    );
    assert!(!can_view(&next, "p", "c", None));
    assert!(!can_send(&next, "p", "c", None));
    assert!(can_send(&next, "m", "c", None));
}

#[test]
fn without_view_a_member_holds_nothing_where_rules_4_keep_send() {
    let rows = [("u:p", json!({ "deny": wire(&["ViewChannels"]) }))];
    let next = overwrite_room(RULES_NEXT, &rows, MANAGE_CHANNELS);
    assert_eq!(channel_perms(&next, "p", "c", None, false), 0);
    let current = overwrite_room(RULES_TEXT_ONLY, &rows, MANAGE_CHANNELS);
    assert_eq!(channel_perms(&current, "p", "c", None, false) & SEND, SEND);
}

#[test]
fn a_manager_allows_only_what_they_hold_in_the_channel() {
    let next = overwrite_room(RULES_NEXT, &[], MANAGE_CHANNELS);
    let current = overwrite_room(RULES_TEXT_ONLY, &[], MANAGE_CHANNELS);
    assert!(chperm(&next, "m", "r:low", wire(&["SendMessages"]), 0));
    assert!(!chperm(&next, "m", "r:low", wire(&["DeleteMessages"]), 0));
    assert!(chperm(&current, "m", "r:low", wire(&["DeleteMessages"]), 0));
    assert!(chperm(&next, "o", "r:low", wire(&["DeleteMessages"]), 0));
    let holder = overwrite_room(RULES_NEXT, &[], MANAGE_CHANNELS | MANAGE_MESSAGES);
    assert!(chperm(&holder, "m", "r:low", wire(&["DeleteMessages"]), 0));
}

#[test]
fn lifting_a_deny_counts_as_allowing_and_removing_an_allow_does_not() {
    let denied = overwrite_room(
        RULES_NEXT,
        &[("r:low", json!({ "deny": wire(&["MentionEveryone"]) }))],
        MANAGE_CHANNELS,
    );
    assert!(!chperm(&denied, "m", "r:low", 0, 0));
    assert!(chperm(
        &denied,
        "m",
        "r:low",
        0,
        wire(&["MentionEveryone", "SendMessages"])
    ));
    let allowed = overwrite_room(
        RULES_NEXT,
        &[("r:low", json!({ "allow": wire(&["DeleteMessages"]) }))],
        MANAGE_CHANNELS,
    );
    assert!(chperm(&allowed, "m", "r:low", 0, 0));
}

#[test]
fn denying_a_moderation_bit_needs_holding_it() {
    let next = overwrite_room(RULES_NEXT, &[], MANAGE_CHANNELS);
    assert!(!chperm(&next, "m", "r:mod", 0, wire(&["DeleteMessages"])));
    let current = overwrite_room(RULES_TEXT_ONLY, &[], MANAGE_CHANNELS);
    assert!(chperm(&current, "m", "r:mod", 0, wire(&["DeleteMessages"])));
    let holder = overwrite_room(RULES_NEXT, &[], MANAGE_CHANNELS | MANAGE_MESSAGES);
    assert!(chperm(&holder, "m", "r:mod", 0, wire(&["DeleteMessages"])));
    assert!(chperm(&next, "m", "r:mod", 0, wire(&["SendMessages"])));
}

#[test]
fn the_subject_has_to_rank_below_the_author() {
    let next = overwrite_room(RULES_NEXT, &[], MANAGE_CHANNELS);
    assert!(!chperm(&next, "d", "r:mgr", wire(&["SendMessages"]), 0));
    assert!(!chperm(&next, "p", "r:low", wire(&["SendMessages"]), 0));
    assert!(!chperm(&next, "m", "x", wire(&["SendMessages"]), 0));
}

/// An owner 'o', a member 'm' who holds role 'r', a member 'n' without roles, and the channels
/// 'open', 'quiet' (with `quiet`'s rows) and a gone 'old'.
fn history_room(rules: i64, everyone: u32, role: u32, quiet: &[(&str, Value)]) -> FullFacts {
    let rows: Vec<(&str, &str, Value)> = quiet
        .iter()
        .map(|(s, o)| ("quiet", *s, o.clone()))
        .collect();
    let mut f = room(
        rules,
        &[("r", role, 1.0)],
        &[("m", &["r"]), ("n", &[])],
        everyone,
        &[
            ("open", json!({ "kind": "text" })),
            ("quiet", json!({ "kind": "text" })),
            ("old", json!({ "kind": "text", "gone": true })),
        ],
        &rows,
    );
    f.overwrites.entry(js::id("quiet")).or_default();
    f
}

#[test]
fn up_to_rules_5_the_room_setting_decides_history_for_everyone() {
    assert_eq!(RULES_VERSION, RULES_HISTORY);
    let f = history_room(5, wire_at(5, &["ViewChannels", "SendMessages"]), 0, &[]);
    for who in ["o", "m", "n"] {
        assert!(reads_history(&f, who, "open", false, Some(5)));
        assert!(!reads_history(&f, who, "open", true, Some(5)));
        assert!(!reads_all_history(&f, who, true, Some(5)));
    }
    assert!(reads_history(&f, "n", "open", false, None));
}

#[test]
fn from_rules_6_a_member_reads_history_where_the_channel_gives_read_history() {
    let base = wire_at(6, &["ViewChannels", "SendMessages", "ReadHistory"]);
    let shared = history_room(6, base, 0, &[]);
    assert!(reads_history(&shared, "n", "open", false, Some(6)));
    assert!(reads_all_history(&shared, "n", false, Some(6)));
    assert!(!reads_history(&shared, "n", "open", true, Some(6)));
    assert!(reads_history(&shared, "o", "open", true, Some(6)));
    let trusted = history_room(6, base, wire_at(6, &["ReadHistory"]), &[]);
    assert!(reads_history(&trusted, "m", "open", true, Some(6)));
    assert!(!reads_history(&trusted, "n", "open", true, Some(6)));
    assert!(reads_all_history(&trusted, "m", true, Some(6)));
}

#[test]
fn a_channel_denies_read_history_to_everyone_and_a_role_row_gives_it_back() {
    let base = wire_at(6, &["ViewChannels", "SendMessages", "ReadHistory"]);
    let history = wire_at(6, &["ReadHistory"]);
    let f = history_room(
        6,
        base,
        0,
        &[
            ("r:everyone", json!({ "deny": history })),
            ("r:r", json!({ "allow": history })),
        ],
    );
    assert!(reads_history(&f, "n", "open", false, Some(6)));
    assert!(!reads_history(&f, "n", "quiet", false, Some(6)));
    assert!(reads_history(&f, "m", "quiet", false, Some(6)));
    assert!(!reads_all_history(&f, "n", false, Some(6)));
    assert!(reads_all_history(&f, "m", false, Some(6)));
    let own = history_room(6, base, 0, &[("u:n", json!({ "deny": history }))]);
    assert!(!reads_history(&own, "n", "quiet", false, Some(6)));
    assert!(reads_history(&own, "m", "quiet", false, Some(6)));
}

#[test]
fn manage_channels_reads_every_history_and_no_view_reads_none() {
    let f = history_room(
        6,
        wire_at(6, &["ViewChannels"]),
        wire_at(6, &["ManageChannels"]),
        &[],
    );
    assert!(reads_history(&f, "m", "open", true, Some(6)));
    assert!(!reads_history(&f, "n", "open", false, Some(6)));
    let hidden = history_room(6, wire_at(6, &["ReadHistory"]), 0, &[]);
    assert!(!reads_history(&hidden, "n", "open", false, Some(6)));
}

const HOUR: f64 = 3_600_000.0;

fn ban(c: Value) -> serde_json::Map<String, Value> {
    let mut out = content(json!({ "to": "bob" }));
    out.extend(content(c));
    out
}

#[test]
fn earlier_rules_read_only_the_reason_of_a_ban() {
    let e = ban(json!({ "until": 2_000_000, "reason": "spam", "purge_h": 1, "wipe": true }));
    let t = ban_terms(Some(RULES_TEXT_ONLY), &e);
    assert_eq!(
        (t.until, t.reason.as_deref(), t.purge_h),
        (None, Some("spam"), None)
    );
    assert!(ban_wipes(
        Some(RULES_TEXT_ONLY),
        1_000_000.0,
        &e,
        Some(0.0),
        false
    ));
    assert!(!ban_over(Some(RULES_TEXT_ONLY), &e, 5_000_000.0));
    assert_eq!(
        ban_terms(Some(RULES_TEXT_ONLY), &ban(json!({ "reason": 7 }))).reason,
        None
    );
    assert_eq!(
        ban_terms(Some(RULES_TEXT_ONLY), &ban(json!({ "reason": "" }))).reason,
        None
    );
    let long = ban(json!({ "reason": "😀".repeat(400) }));
    let reason = ban_terms(Some(RULES_TEXT_ONLY), &long).reason.unwrap();
    assert_eq!(reason.chars().count(), 300);
}

#[test]
fn the_next_rules_read_the_end_the_reason_and_the_window() {
    let e = ban(json!({ "until": 2_000_000, "reason": "spam", "purge_h": 2, "wipe": true }));
    let t = ban_terms(Some(RULES_NEXT), &e);
    assert_eq!(
        (t.until, t.reason.as_deref(), t.purge_h),
        (Some(2_000_000.0), Some("spam"), Some(2.0))
    );
    let t = ban_terms(Some(RULES_NEXT), &ban(json!({})));
    assert_eq!((t.until, t.reason, t.purge_h), (None, None, None));
    assert_eq!(
        ban_terms(Some(RULES_NEXT), &ban(json!({ "until": 999 }))).until,
        Some(999.0)
    );
    assert!(ban_over(
        Some(RULES_NEXT),
        &content(json!({ "until": 999 })),
        1_000_000.0
    ));
    assert!(!ban_over(
        Some(RULES_NEXT),
        &content(json!({ "until": 2_000_000 })),
        1_000_000.0
    ));
    assert!(!ban_over(
        Some(RULES_NEXT),
        &content(json!({})),
        1_000_000.0
    ));
}

#[test]
fn a_wipe_window_reaches_back_its_hours_and_an_unban_keeps_only_it() {
    let at = 100.0 * HOUR;
    let e = ban(json!({ "wipe": true, "purge_h": 24 }));
    let w = |rules: i64, c: &serde_json::Map<String, Value>, ts: Option<f64>, lifted: bool| {
        ban_wipes(Some(rules), at, c, ts, lifted)
    };
    assert!(w(RULES_NEXT, &e, Some(at - 24.0 * HOUR), false));
    assert!(!w(RULES_NEXT, &e, Some(at - 24.0 * HOUR - 1.0), false));
    assert!(w(RULES_NEXT, &e, Some(at + 5.0), false));
    assert!(w(
        RULES_NEXT,
        &ban(json!({ "wipe": true })),
        Some(0.0),
        false
    ));
    assert!(!w(
        RULES_NEXT,
        &ban(json!({ "wipe": true, "purge_h": 0 })),
        Some(at - 1.0),
        false
    ));
    assert!(w(RULES_NEXT, &e, Some(at - HOUR), true));
    assert!(w(RULES_NEXT, &e, Some(at), true));
    assert!(!w(RULES_NEXT, &e, Some(at - 24.0 * HOUR - 1.0), true));
    assert!(!w(RULES_NEXT, &e, Some(at + 1.0), true));
    assert!(w(RULES_NEXT, &e, None, true));
    assert!(!w(
        RULES_NEXT,
        &ban(json!({ "wipe": true })),
        Some(at - HOUR),
        true
    ));
    assert!(!w(RULES_NEXT, &ban(json!({ "wipe": true })), None, true));
    assert!(!w(RULES_TEXT_ONLY, &e, Some(at - HOUR), true));
    assert!(!w(RULES_TEXT_ONLY, &e, None, true));
    assert!(w(RULES_TEXT_ONLY, &e, None, false));
}

#[test]
fn standing_bans_end_with_the_last_and_show_its_reason() {
    let t = |until: Option<f64>, by: &str| {
        (
            BanTerms {
                until,
                reason: Some(by.to_string()),
                purge_h: None,
            },
            js::id(by),
        )
    };
    assert_eq!(ban_end(&[]), None);
    let end = ban_end(&[t(Some(5.0), "a"), t(Some(9.0), "b"), t(Some(7.0), "c")]).unwrap();
    assert_eq!(
        (end.until, &*end.by, end.reason.as_deref()),
        (9.0, "b", Some("b"))
    );
    assert_eq!(ban_end(&[t(Some(5.0), "a"), t(None, "b")]), None);
    let r = |until: Option<f64>, reason: Option<&str>, ts: f64| {
        (
            BanTerms {
                until,
                reason: reason.map(str::to_string),
                purge_h: None,
            },
            js::id("a"),
            ts,
        )
    };
    assert_eq!(ban_reason(&[]), None);
    assert_eq!(
        ban_reason(&[
            r(Some(9.0), Some("late"), 1.0),
            r(Some(5.0), Some("soon"), 2.0)
        ])
        .as_deref(),
        Some("late")
    );
    assert_eq!(
        ban_reason(&[r(None, Some("old"), 1.0), r(Some(5.0), Some("new"), 2.0)]).as_deref(),
        Some("new")
    );
    assert_eq!(
        ban_reason(&[r(None, Some("old"), 1.0), r(None, None, 2.0)]),
        None
    );
    assert_eq!(
        ban_reason(&[r(None, Some("only"), 1.0)]).as_deref(),
        Some("only")
    );
}

#[test]
fn carried_bits_give_what_the_earlier_rules_covered() {
    let everyone = everyone_bits();
    for name in [
        "ViewChannels",
        "SendMessages",
        "CreateInvites",
        "AddReactions",
        "AttachFiles",
        "EmbedLinks",
        "StartThreads",
        "Connect",
        "Speak",
        "Video",
        "ChangeProfile",
        "CreatePolls",
        "ReadHistory",
    ] {
        assert_ne!(everyone & wire_at(6, &[name]), 0, "{name}");
    }
    let kick = carried_bits(KICK, false, Some(2));
    assert_eq!(kick & (TIMEOUT | PROFILES), TIMEOUT | PROFILES);
    assert_ne!(kick & wire(&["ManageReports"]), 0);
    assert_eq!(carried_bits(KICK, false, Some(6)), KICK);
    let (allow, deny) = carried_rule(SEND, VIEW, Some(4));
    assert_ne!(allow & wire_at(6, &["CreatePolls", "AddReactions"]), 0);
    assert_ne!(deny & wire(&["Connect"]), 0);
    assert_eq!(carried_rule(SEND, 0, Some(6)), (SEND, 0));
}
