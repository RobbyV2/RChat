use axum::Json;
use axum::extract::{Path, State};
use rchat_automation::timing::{Timed, VERSION};
use rchat_automation::validate::GuardSet;
use serde_json::{Value, json};

use super::*;
use crate::api::ApiError;
use crate::automations::guard::{self, Sent, Shape, Writer};

async fn try_send(w: &World, who: &str, text: &str) -> Result<i64, ApiError> {
    crate::api::messages::send_channel_message(
        State(w.state.clone()),
        Path(w.general),
        as_user(who),
        Json(read(json!({ "content": text }))),
    )
    .await
    .map(|Json(m)| m.id)
}

/// The status, error text and rule message of a refusal.
fn refusal(r: Result<impl Sized, ApiError>) -> (u16, String, Option<String>) {
    match r {
        Ok(_) => (200, String::new(), None),
        Err(ApiError(code, text, reason)) => (
            code.as_u16(),
            text,
            reason.and_then(|r| r.rule_message.clone()),
        ),
    }
}

fn blocked(rule: &str) -> (u16, String, Option<String>) {
    (
        400,
        "Blocked by a server rule".into(),
        (!rule.is_empty()).then(|| rule.to_string()),
    )
}

async fn guard(w: &World, body: Value) -> i64 {
    save(w, Some("alice"), body).await
}

async fn jobs_of(w: &World, id: i64) -> i64 {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM automation_jobs WHERE automation_id = {id}"),
    )
    .await
}

async fn stored(w: &World, who: &str) -> i64 {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM messages WHERE author = '{who}'"),
    )
    .await
}

async fn timed_out(w: &World, who: &str) -> bool {
    int(
        w.db(),
        &format!(
            "SELECT COUNT(*) FROM member_timeouts WHERE server = 'club' AND username = '{who}'"
        ),
    )
    .await
        > 0
}

async fn banned(w: &World, who: &str) -> bool {
    int(
        w.db(),
        &format!("SELECT COUNT(*) FROM server_bans WHERE server = 'club' AND username = '{who}'"),
    )
    .await
        > 0
}

#[tokio::test]
async fn the_first_guard_that_blocks_answers_and_every_guard_punishes_once_a_minute() {
    for mut w in worlds("guard_block").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        let spam = guard(
            &w,
            crate::automations::words_guard(
                &["free nitro"],
                "  No ads here, please.  ",
                json!([{"aid": "t", "type": "timeout", "seconds": 600}]),
            ),
        )
        .await;
        let trap = guard(
            &w,
            crate::automations::words_guard(
                &["nitro"],
                "Trap",
                json!([{"aid": "k", "type": "ban", "purge_hours": 24}]),
            ),
        )
        .await;
        let mut events = w.state.hub.subscribe();
        for _ in 0..30 {
            assert_eq!(
                refusal(try_send(&w, "carol", "get FREE Nitro today").await),
                blocked("No ads here, please."),
                "every send gets a verdict"
            );
        }
        assert_eq!(
            stored(&w, "carol").await,
            0,
            "a blocked message is never stored"
        );
        assert_eq!(
            (jobs_of(&w, spam).await, jobs_of(&w, trap).await),
            (1, 1),
            "thirty matches in a minute are one punishment of each guard"
        );
        let mut messages = 0;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, WsEvent::Message { .. }) {
                messages += 1;
            }
        }
        assert_eq!(messages, 0, "nothing of the blocked text went out");
        queue::run_due(&w.state).await.expect("run");
        assert!(timed_out(&w, "carol").await);
        assert!(banned(&w, "carol").await);
        assert!(!member(&w, "carol").await);
        let (actor, automation, details) = audited(&w, "member.ban").await;
        assert_eq!(
            (actor.as_deref(), automation),
            (Some(format!("@auto:{trap}").as_str()), Some(trap))
        );
        assert_eq!(details["automation"]["owner"], json!("alice"));
        let (outcome, detail) = last_run(&w, spam).await;
        assert_eq!((outcome.as_str(), &detail["done"]), ("ok", &json!(["t"])));
        assert_eq!(
            refusal(try_send(&w, "bob", "hello there").await).0,
            200,
            "a message no guard matches is stored"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn threads_edits_and_automation_posts_are_guarded() {
    for w in worlds("guard_paths").await {
        let id = guard(
            &w,
            crate::automations::words_guard(&["nitro"], "No ads", json!([])),
        )
        .await;
        let root = send(&w, "bob", w.general, "a thread").await;
        let reply = crate::api::messages::send_thread_message(
            State(w.state.clone()),
            Path(root),
            as_user("carol"),
            Json(read(json!({ "content": "nitro in a thread" }))),
        )
        .await;
        assert_eq!(refusal(reply), blocked("No ads"));
        let mine = send(&w, "carol", w.general, "fine words").await;
        let edit = crate::api::messages::edit_message(
            State(w.state.clone()),
            Path(mine),
            as_user("carol"),
            Json(read(json!({ "content": "now with nitro" }))),
        )
        .await;
        assert_eq!(refusal(edit), blocked("No ads"));
        let content = text(
            w.db(),
            &format!("SELECT content FROM messages WHERE id = {mine}"),
        )
        .await;
        assert_eq!(
            content.as_deref(),
            Some("fine words"),
            "a blocked edit changes nothing"
        );
        exec(
            w.db(),
            &format!("UPDATE automations SET body = '{}' WHERE id = {id}", {
                let mut b = crate::automations::words_guard(&["nitro"], "No ads", json!([]));
                b["trigger"]["edits"] = json!(false);
                b
            }),
        )
        .await;
        exec(
            w.db(),
            "UPDATE servers SET automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");
        let edit = crate::api::messages::edit_message(
            State(w.state.clone()),
            Path(mine),
            as_user("carol"),
            Json(read(json!({ "content": "now with nitro" }))),
        )
        .await;
        assert_eq!(
            refusal(edit).0,
            200,
            "a guard without edits leaves edits alone"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn after_post_actions_run_with_the_posted_message_and_guests_are_read_but_never_punished() {
    for w in worlds("guard_after_post").await {
        let id = guard(
            &w,
            json!({
                "name": "Links",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "keywords", "list": ["promo"]}],
                "actions": [
                    {"aid": "k", "type": "kick"},
                    {"aid": "d", "type": "delete_message", "after_post": true}
                ]
            }),
        )
        .await;
        let posted = try_send(&w, "carol", "a promo code")
            .await
            .expect("allowed");
        queue::run_due(&w.state).await.expect("run");
        assert!(!member(&w, "carol").await, "the queued kick ran");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE id = {posted}")
            )
            .await,
            0,
            "the action after the post deleted it"
        );
        let jobs = int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await;
        let passed = guard::message(
            &w.state,
            Sent {
                server: "club",
                channel: w.general,
                writer: Writer::Guest,
                shape: Shape::default(),
                edit: None,
            },
            crate::api::text::Text::screened(&Settings::cached(w.db()).await, "promo".into())
                .expect("screened"),
        )
        .await;
        assert!(passed.is_ok());
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM automation_jobs").await,
            jobs,
            "a kick has no guest to act on: nothing is queued"
        );
        let _ = id;
        w.done().await;
    }
}

async fn try_post(w: &World, who: &str, body: Value) -> Result<i64, ApiError> {
    crate::api::messages::send_channel_message(
        State(w.state.clone()),
        Path(w.general),
        as_user(who),
        Json(read(body)),
    )
    .await
    .map(|Json(m)| m.id)
}

async fn try_option(w: &World, who: &str, poll: i64, text: &str) -> Result<(), ApiError> {
    crate::api::polls::add_option(
        State(w.state.clone()),
        Path(poll),
        as_user(who),
        Json(read(json!({ "text": text }))),
    )
    .await
    .map(|_| ())
}

fn poll(question: &str, options: [&str; 2]) -> Value {
    json!({
        "content": "",
        "poll": {
            "kind": "single",
            "question": question,
            "options": [{"text": options[0]}, {"text": options[1]}],
            "allow_add": true
        }
    })
}

#[tokio::test]
async fn polls_added_options_and_forwards_are_read_like_text() {
    for w in worlds("guard_shown").await {
        let ad = try_send(&w, "carol", "get free nitro today")
            .await
            .expect("before the guard");
        let plain = try_send(&w, "carol", "lunch at noon").await.expect("sent");
        let ad_poll = try_post(&w, "carol", poll("Snacks?", ["Free nitro", "Tea"]))
            .await
            .expect("before the guard");
        let id = guard(
            &w,
            json!({
                "name": "Ads",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "keywords", "list": ["free nitro"]}],
                "actions": [
                    {"aid": "b", "type": "block", "message": "No ads"},
                    {"aid": "r", "type": "react", "emojis": ["\u{1f440}"], "after_post": true}
                ]
            }),
        )
        .await;
        let before = stored(&w, "carol").await;
        for body in [
            poll("Who wants free nitro?", ["Me", "You"]),
            poll("Snacks?", ["Tea", "FREE NITRO"]),
            json!({"content": "", "forward_of": ad}),
            json!({"content": "", "forward_of": ad_poll}),
        ] {
            assert_eq!(
                refusal(try_post(&w, "carol", body.clone()).await),
                blocked("No ads"),
                "{body}"
            );
        }
        assert_eq!(stored(&w, "carol").await, before, "none of them is stored");
        let open = try_post(&w, "carol", poll("Lunch?", ["Soup", "Salad"]))
            .await
            .expect("a poll the rules pass");
        assert_eq!(
            refusal(try_option(&w, "bob", open, "free nitro").await),
            blocked("No ads")
        );
        try_option(&w, "bob", open, "Bread").await.expect("added");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM poll_options WHERE message_id = {open}")
            )
            .await,
            3,
            "only the option the rules pass is added"
        );
        let copy = try_post(&w, "carol", json!({"content": "", "forward_of": plain}))
            .await
            .expect("a forward the rules pass");
        assert_eq!(
            int(
                w.db(),
                &format!(
                    "SELECT COUNT(*) FROM messages WHERE id = {copy} AND fwd_source_id = {plain}"
                )
            )
            .await,
            1
        );
        let _ = id;
        w.done().await;
    }
}

#[tokio::test]
async fn a_forward_runs_what_its_guards_do_after_the_post() {
    for w in worlds("guard_forward_after").await {
        let source = try_send(&w, "carol", "a promo code")
            .await
            .expect("before the guard");
        let id = guard(
            &w,
            json!({
                "name": "Links",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "keywords", "list": ["promo"]}],
                "actions": [{"aid": "d", "type": "delete_message", "after_post": true}]
            }),
        )
        .await;
        let copy = try_post(&w, "carol", json!({"content": "", "forward_of": source}))
            .await
            .expect("allowed");
        assert_eq!(jobs_of(&w, id).await, 1, "queued with the copy");
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE id = {copy}")
            )
            .await,
            0,
            "the action after the post deleted the copy"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn blocked_guest_messages_in_a_minute_gather_in_one_counted_alert() {
    for mut w in worlds("guard_memberless").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        let id = guard(
            &w,
            json!({
                "name": "Ads",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "keywords", "list": ["promo"]}],
                "actions": [
                    {"aid": "b", "type": "block", "message": "No ads"},
                    {"aid": "a", "type": "alert", "channel": w.general, "text": "An ad was blocked"}
                ]
            }),
        )
        .await;
        for _ in 0..20 {
            let passed = guard::message(
                &w.state,
                Sent {
                    server: "club",
                    channel: w.general,
                    writer: Writer::Guest,
                    shape: Shape::default(),
                    edit: None,
                },
                crate::api::text::Text::screened(&Settings::cached(w.db()).await, "promo".into())
                    .expect("screened"),
            )
            .await;
            assert_eq!(refusal(passed.map(|_| ())), blocked("No ads"));
        }
        assert_eq!(
            jobs_of(&w, id).await,
            20,
            "every blocked message queues an alert"
        );
        queue::run_due(&w.state).await.expect("run gathered alerts");
        assert_eq!(
            int(
                w.db(),
                &format!(
                    "SELECT COUNT(*) FROM messages WHERE channel_id = {} AND author = '@auto:{}'",
                    w.general, id
                ),
            )
            .await,
            1,
            "the gathered alert is displayed once",
        );
        let card = text(
            w.db(),
            &format!(
                "SELECT content FROM messages WHERE channel_id = {} AND author = '@auto:{}'",
                w.general, id
            ),
        )
        .await
        .expect("gathered alert card");
        assert!(card.replace('\u{2060}', "").starts_with("20 entries\n"));
        w.done().await;
    }
}

#[tokio::test]
async fn encrypted_messages_match_no_content_condition_but_their_mentions_count() {
    for w in worlds("guard_sealed").await {
        guard(
            &w,
            crate::automations::words_guard(&["secret"], "", json!([])),
        )
        .await;
        guard(
            &w,
            json!({
                "name": "Pings",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "mentions", "over": 0, "unique": false}],
                "actions": [{"aid": "b", "type": "block", "message": "No pings"}]
            }),
        )
        .await;
        let check = |groups: Vec<String>| {
            let state = w.state.clone();
            let general = w.general;
            async move {
                guard::message(
                    &state,
                    Sent {
                        server: "club",
                        channel: general,
                        writer: Writer::Member("carol"),
                        shape: Shape {
                            encrypted: true,
                            groups,
                            ..Shape::default()
                        },
                        edit: None,
                    },
                    crate::api::text::Text::screened(
                        &Settings::cached(&state.db).await,
                        "secret".into(),
                    )
                    .expect("screened"),
                )
                .await
                .map(|_| ())
            }
        };
        assert_eq!(refusal(check(Vec::new()).await).0, 200);
        assert_eq!(
            refusal(check(vec!["everyone".into()]).await),
            blocked("No pings")
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_guard_the_rules_refuse_now_is_skipped_and_marked_invalid_once() {
    for w in worlds("guard_invalid").await {
        let id = guard(
            &w,
            crate::automations::words_guard(&["nitro"], "No", json!([])),
        )
        .await;
        exec(
            w.db(),
            &format!(
                "UPDATE automations SET body = '{{\"name\": \"Broken\", \"trigger\": 7}}' WHERE id = {id}"
            ),
        )
        .await;
        exec(
            w.db(),
            "UPDATE servers SET automations_version = automations_version + 1 WHERE name = 'club'",
        )
        .await;
        w.state.automations.cache.forget("club");
        let mut events = w.state.hub.subscribe();
        for _ in 0..3 {
            assert_eq!(refusal(try_send(&w, "carol", "nitro").await).0, 200);
        }
        assert_eq!(
            status(&w, id).await,
            (
                "invalid".into(),
                Some("It no longer passes the checks".into())
            )
        );
        let mut changed = 0;
        while let Ok(ev) = events.try_recv() {
            if matches!(ev, WsEvent::AutomationsChanged { .. }) {
                changed += 1;
            }
        }
        assert_eq!(changed, 1, "managers are told once");
        w.done().await;
    }
}

fn slow_when_unicode(set: &GuardSet, _budget: f64) -> Timed {
    let slowest = set.patterns().iter().find(|p| p.contains(r"\p{")).cloned();
    Timed {
        ok: slowest.is_none(),
        calibrated: if slowest.is_some() { 900.0 } else { 10.0 },
        rounds: 3,
        slowest,
    }
}

fn always_slow(set: &GuardSet, _budget: f64) -> Timed {
    Timed {
        ok: false,
        calibrated: 900.0,
        rounds: 3,
        slowest: set.patterns().first().cloned(),
    }
}

fn patterns(name: &str, list: &[&str]) -> Value {
    json!({
        "name": name,
        "trigger": {"type": "message_sent", "channels": "all", "guard": true},
        "conditions": [{"type": "regex", "patterns": list}],
        "actions": [{"aid": "b", "type": "block", "message": "No"}]
    })
}

async fn create(w: &World, body: Value) -> Result<i64, ApiError> {
    crate::api::automations::create_automation(
        State(w.state.clone()),
        as_user("alice"),
        Path("club".to_string()),
        Json(read(json!({ "body": body }))),
    )
    .await
    .map(|Json(a)| a.id)
}

#[tokio::test]
async fn a_slow_guard_set_is_refused_at_save_and_timed_again_for_new_rules() {
    for w in worlds("guard_timing").await {
        switch(&w, "automations", true).await;
        w.state.automations.set_timer(slow_when_unicode);
        let fast = create(&w, patterns("Fast", &[r"\bfree\b"]))
            .await
            .expect("a fast set");
        assert_eq!(
            text(
                w.db(),
                "SELECT guards_timed_with FROM servers WHERE name = 'club'"
            )
            .await,
            Some(VERSION.to_string())
        );
        let slow = [r"\p{L}+x", r"\p{Greek}+y", r"\p{Cyrillic}+z"];
        let refused = create(&w, patterns("Slow", &slow)).await;
        let Err(ApiError(code, error, reason)) = refused else {
            panic!("a slow set is refused");
        };
        assert_eq!(
            (code.as_u16(), error.as_str()),
            (400, "These patterns are too slow")
        );
        assert_eq!(
            reason.and_then(|r| r.detail.clone()).as_deref(),
            Some(r"\p{L}+x"),
            "the slowest pattern is named"
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automations WHERE name = 'Slow'"
            )
            .await,
            0
        );
        exec(
            w.db(),
            "UPDATE servers SET guards_timed_with = '0.0.0' WHERE name = 'club'",
        )
        .await;
        w.state.automations.set_timer(always_slow);
        guard::retime(&w.state, "club").await.expect("timed");
        assert_eq!(
            status(&w, fast).await,
            ("invalid".into(), Some("Its patterns are too slow".into()))
        );
        assert_eq!(
            text(
                w.db(),
                "SELECT guards_timed_with FROM servers WHERE name = 'club'"
            )
            .await,
            Some(VERSION.to_string())
        );
        w.done().await;
    }
}

async fn join(w: &World, who: &str) -> Result<(), ApiError> {
    crate::db::NewUser::plain(who).add(w.db()).await;
    crate::api::servers::join_server(
        State(w.state.clone()),
        as_user(who),
        Path("club".to_string()),
        None,
    )
    .await
    .map(|_| ())
}

fn names(action: Value) -> Value {
    json!({
        "name": "Names",
        "trigger": {"type": "member_joined", "guard": true},
        "conditions": [{"type": "name", "list": ["*spam*"]}],
        "actions": [action]
    })
}

#[tokio::test]
async fn a_join_guard_ends_the_membership_before_any_broadcast_or_notice() {
    for w in worlds("guard_join").await {
        let kick = guard(&w, names(json!({"aid": "k", "type": "kick"}))).await;
        let mut events = w.state.hub.subscribe();
        let joined = join(&w, "spammer1").await;
        let Err(ApiError(code, error, _)) = joined else {
            panic!("the join is refused");
        };
        assert_eq!(
            (code.as_u16(), error.as_str()),
            (403, "Blocked by a server rule")
        );
        assert!(!member(&w, "spammer1").await);
        let (actor, automation, _) = audited(&w, "member.kick").await;
        assert_eq!(
            (actor.as_deref(), automation),
            (Some(format!("@auto:{kick}").as_str()), Some(kick))
        );
        exec(
            w.db(),
            &format!("DELETE FROM automations WHERE id = {kick}"),
        )
        .await;
        let ban = guard(
            &w,
            names(json!({"aid": "b", "type": "ban", "purge_hours": 0})),
        )
        .await;
        let Err(ApiError(code, error, _)) = join(&w, "spammer2").await else {
            panic!("the join is refused");
        };
        assert_eq!(
            (code.as_u16(), error.as_str()),
            (403, crate::api::access::BANNED),
            "what the next try would answer"
        );
        assert!(banned(&w, "spammer2").await);
        let (_, automation, _) = audited(&w, "member.ban").await;
        assert_eq!(automation, Some(ban));
        assert!(
            join(&w, "dave").await.is_ok(),
            "a name it doesn't match joins"
        );
        let mut joins = Vec::new();
        while let Ok(ev) = events.try_recv() {
            match ev {
                WsEvent::MemberJoined { member, .. } => joins.push(member.user.username.clone()),
                WsEvent::Message { message, .. } if message.kind == "join" => {
                    joins.push(format!("notice {}", message.content))
                }
                _ => {}
            }
        }
        assert!(
            joins.iter().all(|j| !j.contains("spammer")),
            "no join event or notice for a refused join: {joins:?}"
        );
        assert!(joins.contains(&"dave".to_string()));
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM messages WHERE kind = 'join' AND author LIKE 'spammer%'"
            )
            .await,
            0
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_guard_blocks_only_where_its_owner_manages_messages() {
    for w in worlds("guard_channel_right").await {
        save(
            &w,
            Some("bob"),
            json!({
                "name": "Ads",
                "trigger": {"type": "message_sent", "channels": "all", "guard": true},
                "conditions": [{"type": "keywords", "list": ["promo"]}],
                "actions": [{"aid": "b", "type": "block", "message": "No ads"}]
            }),
        )
        .await;
        assert_eq!(
            refusal(try_send(&w, "carol", "a promo code").await),
            blocked("No ads")
        );
        exec(
            w.db(),
            &format!(
                "INSERT INTO channel_perms(channel_id, subject, allow, deny) VALUES({}, 'u:bob', 0, {})",
                w.general,
                Perm::DeleteMessages as i64
            ),
        )
        .await;
        try_send(&w, "carol", "another promo code")
            .await
            .expect("bob doesn't manage messages here, so his guard doesn't block");
        w.done().await;
    }
}

#[tokio::test]
async fn blocked_text_is_only_kept_in_a_server_report_when_the_rule_requests_it() {
    for w in worlds("guard_reports").await {
        let mut body = crate::automations::words_guard(&["soda"], "No ads", json!([]));
        body["actions"][0]["report"] = json!(true);
        let automation = guard(&w, body).await;
        exec(
            w.db(),
            "UPDATE settings SET value = '0' WHERE key = 'member_lists'",
        )
        .await;
        Settings::forget(w.db());
        assert!(!Settings::cached(w.db()).await.member_lists);
        let attempt = "Buy this soda today";
        assert_eq!(
            refusal(try_send(&w, "carol", attempt).await),
            blocked("No ads")
        );
        assert_eq!(stored(&w, "carol").await, 0);
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_jobs WHERE payload LIKE '%soda%'"
            )
            .await,
            0
        );
        let id = int(w.db(), "SELECT id FROM reports WHERE kind = 'server' AND server = 'club' AND reporter IS NULL AND message_id IS NULL AND target_user = 'carol'").await;
        let Json(detail) =
            crate::api::reports::get_report(State(w.state.clone()), as_user("alice"), Path(id))
                .await
                .expect("owner sees report");
        assert_eq!(detail.report.automation.as_deref(), Some("Words"));
        assert_eq!(detail.report.excerpt, attempt);
        assert_eq!(detail.report.channel_id, Some(w.general));
        assert!(detail.report.reporter.is_none());
        assert!(detail.snapshot.message.is_none());
        assert_eq!(detail.snapshot.blocked.as_deref(), Some(attempt));
        let line = detail
            .events
            .iter()
            .find(|e| e.kind == "automation")
            .expect("attribution");
        assert!(line.actor.is_none());
        assert_eq!(line.detail, json!({"id": automation, "name": "Words"}));
        assert!(
            crate::api::reports::get_report(State(w.state.clone()), as_user("carol"), Path(id))
                .await
                .is_err()
        );
        exec(
            w.db(),
            "UPDATE settings SET value = '0' WHERE key = 'server_reports'",
        )
        .await;
        Settings::forget(w.db());
        assert_eq!(
            refusal(try_send(&w, "bob", attempt).await),
            blocked("No ads")
        );
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM reports").await, 1);
        w.done().await;
    }
}

#[tokio::test]
async fn a_report_action_files_as_the_automation_once_on_the_triggering_message() {
    for w in worlds("auto_reports").await {
        let body = poster(
            &w,
            json!([{"aid":"flag","type":"report","reason":"spam","note":"Check {server}"}]),
        );
        let automation = save(&w, Some("alice"), body).await;
        let message = send(&w, "carol", w.general, "unwanted").await;
        queue::run_due(&w.state).await.expect("run");
        let (outcome, detail) = last_run(&w, automation).await;
        assert_eq!(outcome, "ok", "{detail}");
        assert_eq!(detail["done"], json!(["flag"]));
        let id = int(
            w.db(),
            &format!("SELECT id FROM reports WHERE message_id = {message} AND reporter IS NULL"),
        )
        .await;
        let Json(detail) =
            crate::api::reports::get_report(State(w.state.clone()), as_user("alice"), Path(id))
                .await
                .expect("message report");
        assert_eq!(detail.report.reason, "spam");
        assert_eq!(detail.report.automation.as_deref(), Some("Greeter"));
        assert_eq!(
            detail.note.as_deref().map(|s| s.replace('\u{2060}', "")),
            Some("Check Club".into())
        );
        assert_eq!(
            detail.snapshot.message.expect("message").content,
            "unwanted"
        );
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM report_pace").await, 0);
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_effects WHERE key LIKE '%:flag'"
            )
            .await,
            1
        );
        w.done().await;
    }
}
