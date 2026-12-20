use serde_json::json;
use sqlx::Row;

use super::*;

fn plain(text: &str) -> String {
    text.replace('\u{2060}', "")
}

#[tokio::test]
async fn logs_and_alerts_post_their_cards_in_their_channel() {
    for w in worlds("logs_cards").await {
        let modlog = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'mod-log', 'text', 1) RETURNING id").await;
        let logs = save(
            &w,
            Some("alice"),
            json!({
                "name": "Plans",
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
                "conditions": [{"type": "keywords", "list": ["plan"]}],
                "actions": [{"aid": "l", "type": "log", "channel": modlog, "content": "text"}]
            }),
        )
        .await;
        let alerts = save(
            &w,
            Some("alice"),
            json!({
                "name": "Help",
                "trigger": {"type": "message_sent"},
                "conditions": [{"type": "keywords", "list": ["help"]}],
                "actions": [{"aid": "a", "type": "alert", "channel": modlog, "text": "Someone asks: {member}"}]
            }),
        )
        .await;
        send(&w, "carol", w.general, "the plan is here {server}").await;
        send(&w, "carol", w.general, "help me").await;
        queue::run_due(&w.state).await.expect("run");
        let card = |id: i64| {
            let db = w.db().clone();
            async move {
                text(&db, &format!("SELECT content FROM messages WHERE channel_id = {modlog} AND author = '@auto:{id}'"))
                    .await
                    .map(|t| plain(&t))
            }
        };
        assert_eq!(
            card(logs).await.as_deref(),
            Some("Message sent \u{b7} carol \u{b7} in #general\n> the plan is here {server}")
        );
        assert_eq!(
            card(alerts).await.as_deref(),
            Some("Someone asks: carol\n\nMessage sent \u{b7} carol \u{b7} in #general")
        );
        w.done().await;
    }
}

#[tokio::test]
async fn gathered_alert_cards_drop_ambiguous_moderation_controls() {
    for mut w in worlds("logs_alert_controls").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        let modlog = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'mod-log', 'text', 1) RETURNING id").await;
        let automation = save(
            &w,
            Some("alice"),
            json!({
                "name": "Alerts",
                "trigger": {"type": "message_sent"},
                "actions": [{"aid": "a", "type": "alert", "channel": modlog, "text": "Review this"}]
            }),
        )
        .await;

        send(&w, "carol", w.general, "first").await;
        queue::run_due(&w.state).await.expect("first alert");
        let message = sqlx::query(
            "SELECT message_id, components FROM automation_posts WHERE server = 'club'",
        )
        .fetch_one(w.db())
        .await
        .expect("alert post");
        let message_id: i64 = message.try_get(0).expect("message id");
        let first_components: Option<String> = message.try_get(1).expect("components");
        assert!(first_components.is_some(), "single alert keeps controls");
        assert!(
            first_components
                .as_deref()
                .unwrap()
                .contains("delete_message")
        );

        send(&w, "carol", w.general, "second").await;
        queue::run_due(&w.state).await.expect("second alert");
        let components: Option<String> =
            sqlx::query("SELECT components FROM automation_posts WHERE message_id = $1")
                .bind(message_id)
                .fetch_one(w.db())
                .await
                .expect("updated alert")
                .try_get(0)
                .expect("components");
        assert!(
            components.is_none(),
            "gathered alert has no ambiguous controls"
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE channel_id = {modlog}")
            )
            .await,
            1
        );
        assert!(automation > 0);
        w.done().await;
    }
}

#[tokio::test]
async fn repeated_events_join_one_card_per_destination_and_keep_their_ids() {
    use crate::api::automations::{RunsQuery, list_runs};
    use axum::extract::{Path, Query, State};
    for w in worlds("logs_gathered").await {
        let modlog = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'mod-log', 'text', 1) RETURNING id").await;
        let automation = save(
            &w,
            Some("alice"),
            poster(
                &w,
                json!([
                    {"aid": "l", "type": "log", "channel": modlog, "content": "text"},
                    {"aid": "flag", "type": "report", "reason": "spam", "note": "Review"}
                ]),
            ),
        )
        .await;
        let mut ids = Vec::new();
        for n in 0..12 {
            ids.push(
                send(&w, "carol", w.general, &format!("plan {n}"))
                    .await
                    .to_string(),
            );
        }
        // Use the same event minute even when the test crosses a wall-clock minute.
        let settings = Settings::cached(w.db()).await;
        let at = now(w.db()).await;
        let mut last = None;
        // The queue serializes jobs for the same automation and member.
        for _ in &ids {
            let mut claim = queue::claim(w.db(), &Claimable::of(&settings), 1)
                .await
                .expect("claim");
            let mut job = claim.jobs.pop().expect("one event");
            job.payload["event"]["at"] = json!(at);
            assert_eq!(exec::run(&w.state, &job, claim.now).await, RunOutcome::Done);
            let (outcome, detail) = last_run(&w, automation).await;
            assert_eq!(outcome, "ok", "{detail}");
            assert_eq!(detail["done"], json!(["l", "flag"]));
            assert!(
                queue::finish(w.db(), &claim.token, &job)
                    .await
                    .expect("finish")
            );
            last = Some(job);
        }
        let page = list_runs(
            State(w.state.clone()),
            as_user("alice"),
            Path(("club".to_owned(), automation)),
            Query(RunsQuery {
                before: None,
                limit: None,
            }),
        )
        .await
        .expect("runs")
        .0;
        let cards = page.runs[0].detail["gathered"].as_array().expect("cards");
        assert_eq!(cards.len(), 2);
        for card in cards {
            assert_eq!(card["count"], 12);
            assert_eq!(card["ids"], json!(ids));
        }
        assert!(page.runs[1].detail.get("gathered").is_none());
        // A crash just before acknowledging the job must not add it to either card again.
        assert_eq!(
            exec::run(&w.state, &last.expect("job"), at).await,
            RunOutcome::Done
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_cards WHERE count=12"
            )
            .await,
            2
        );
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM messages WHERE channel_id = {modlog}")
            )
            .await,
            1
        );
        assert_eq!(int(w.db(), "SELECT COUNT(*) FROM reports").await, 1);
        let content = text(
            w.db(),
            &format!("SELECT content FROM messages WHERE channel_id = {modlog}"),
        )
        .await
        .expect("card");
        let note = text(w.db(), "SELECT note FROM reports")
            .await
            .expect("note");
        for rendered in [plain(&content), plain(&note)] {
            assert!(rendered.starts_with("12 entries\n"), "{rendered}");
            assert_eq!(rendered.matches("plan ").count(), 10, "{rendered}");
            assert!(!rendered.contains("plan 10"));
        }
        let snapshot = text(w.db(), "SELECT snapshot FROM reports")
            .await
            .expect("snapshot");
        let snapshot: Value = serde_json::from_str(&snapshot).expect("snapshot");
        assert_eq!(snapshot["context"].as_array().expect("context").len(), 9);
        w.done().await;
    }
}
