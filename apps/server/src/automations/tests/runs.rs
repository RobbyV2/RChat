use axum::Json;
use axum::extract::{Path, Query, State};
use serde_json::{Value, json};

use super::*;
use crate::api::automations::{
    AutomationRuns, DryRunBody, RunsQuery, TryReq, list_runs, try_automation,
};

async fn page(
    w: &World,
    who: &str,
    id: i64,
    before: Option<i64>,
    limit: Option<i64>,
) -> Result<AutomationRuns, crate::api::ApiError> {
    list_runs(
        State(w.state.clone()),
        as_user(who),
        Path(("club".to_string(), id)),
        Query(RunsQuery { before, limit }),
    )
    .await
    .map(|Json(p)| p)
}

async fn try_it(
    w: &World,
    who: &str,
    body: Value,
    event: Value,
) -> Result<DryRunBody, crate::api::ApiError> {
    try_automation(
        State(w.state.clone()),
        as_user(who),
        Path("club".to_string()),
        Json(TryReq {
            body: serde_json::from_value(body).expect("body"),
            event: serde_json::from_value(event).expect("event"),
        }),
    )
    .await
    .map(|Json(d)| d)
}

#[tokio::test]
async fn an_automations_runs_page_newest_first_for_managers_only() {
    for w in worlds("auto_runs_list").await {
        let id = save(&w, Some("alice"), bouncer("Bouncer")).await;
        for at in 1..=3 {
            exec(
                w.db(),
                &format!("INSERT INTO automation_runs(automation_id, at, outcome, detail) VALUES({id}, {at}, 'ok', '{{\"job\":\"event\",\"done\":[\"k\"]}}')"),
            )
            .await;
        }
        let all = page(&w, "bob", id, None, None).await.expect("bob manages");
        assert_eq!(all.runs.iter().map(|r| r.at).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(all.runs[0].outcome, "ok");
        assert_eq!(all.runs[0].detail["done"], json!(["k"]));
        assert_eq!(all.next, None);
        let first = page(&w, "bob", id, None, Some(2)).await.expect("first");
        assert_eq!(first.runs.len(), 2);
        let rest = page(&w, "bob", id, first.next, Some(2))
            .await
            .expect("rest");
        assert_eq!(rest.runs.iter().map(|r| r.at).collect::<Vec<_>>(), [1]);
        assert_eq!(rest.next, None);
        let refused = page(&w, "carol", id, None, None)
            .await
            .err()
            .expect("carol");
        assert_eq!(refused.status().as_u16(), 403);
        let unknown = page(&w, "bob", id + 100, None, None)
            .await
            .err()
            .expect("unknown");
        assert_eq!(unknown.status().as_u16(), 404);
        w.done().await;
    }
}

#[tokio::test]
async fn a_dry_run_says_what_would_run_with_nothing_done_or_kept() {
    for w in worlds("auto_dry_run").await {
        let body = json!({
            "name": "Spam",
            "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
            "conditions": [
                {"type": "keywords", "list": ["spam"]},
                {"type": "cooldown", "seconds": 600, "per": "member"}
            ],
            "actions": [
                {"aid": "k", "type": "kick"},
                {"aid": "n", "type": "notify", "text": "Bye", "after": 30}
            ]
        });
        let said = |text: &str| json!({"kind": "message_sent", "at": 100, "channel": w.general, "member": {"name": "carol"}, "content": {"text": text}});
        let counts = || async {
            let mut out = Vec::new();
            for table in [
                "automations",
                "automation_jobs",
                "automation_runs",
                "audit_log",
                "notices",
                "messages",
            ] {
                out.push(int(w.db(), &format!("SELECT COUNT(*) FROM {table}")).await);
            }
            out
        };
        let before = counts().await;
        for round in 0..2 {
            let ran = try_it(&w, "bob", body.clone(), said("buy spam here"))
                .await
                .expect("try");
            assert!(ran.fires && ran.trigger, "{round}: no cooldown was kept");
            assert_eq!(
                ran.conditions
                    .iter()
                    .map(|c| (c.kind.as_str(), c.met.as_str()))
                    .collect::<Vec<_>>(),
                [("keywords", "yes"), ("cooldown", "yes")]
            );
            assert_eq!(
                ran.actions
                    .iter()
                    .map(|a| (
                        a.aid.as_str(),
                        a.kind.as_str(),
                        a.after,
                        a.lacking.is_empty()
                    ))
                    .collect::<Vec<_>>(),
                [("k", "kick", 0, true), ("n", "notify", 30, true)]
            );
        }
        let quiet = try_it(&w, "bob", body.clone(), said("hello"))
            .await
            .expect("quiet");
        assert!(!quiet.fires && quiet.trigger);
        assert!(quiet.actions.is_empty());
        let elsewhere = json!({"kind": "member_joined", "at": 100, "member": {"name": "carol"}});
        let other = try_it(&w, "bob", body.clone(), elsewhere)
            .await
            .expect("other");
        assert!(!other.trigger && other.conditions.is_empty());
        assert_eq!(
            counts().await,
            before,
            "nothing was stored, sent or audited"
        );

        let secret = send(&w, "carol", w.general, "the spam secret").await;
        let mut sample = said("hello");
        sample["message"] = json!(secret);
        let probed = try_it(&w, "bob", body.clone(), sample)
            .await
            .expect("probe");
        assert!(
            !probed.fires,
            "a stored message is never read: only what the sample says"
        );
        let roles = json!({
            "name": "Role check",
            "trigger": {"type": "message_sent"},
            "conditions": [{"type": "has_role", "roles": [w.mods]}],
            "actions": [{"aid": "n", "type": "notify", "text": "Hi"}]
        });
        let member = |name: &str| json!({"kind": "message_sent", "at": 100, "channel": w.general, "member": {"name": name, "roles": [w.mods]}, "content": {"text": "hi"}});
        assert!(
            try_it(&w, "bob", roles.clone(), member("bob"))
                .await
                .expect("bob")
                .fires
        );
        assert!(
            !try_it(&w, "bob", roles.clone(), member("carol"))
                .await
                .expect("carol")
                .fires,
            "a member's roles are read, not taken from the sample"
        );
        assert!(
            !try_it(&w, "bob", roles, member("stranger"))
                .await
                .expect("stranger")
                .fires,
            "someone who isn't a member is a name only"
        );

        let mut broken = body.clone();
        broken["actions"] = json!([{"aid": "s", "type": "send_message", "channel": {"channel": 999_999}, "text": "Hi"}]);
        let problems = try_it(&w, "bob", broken, said("spam"))
            .await
            .err()
            .expect("refused");
        assert_eq!(problems.status().as_u16(), 400);
        let refused = try_it(&w, "carol", body, said("spam"))
            .await
            .err()
            .expect("carol");
        assert_eq!(refused.status().as_u16(), 403);
        w.done().await;
    }
}
