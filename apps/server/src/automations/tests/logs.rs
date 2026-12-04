use serde_json::json;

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
