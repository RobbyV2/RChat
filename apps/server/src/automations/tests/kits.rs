use axum::extract::{Path, State};
use serde_json::json;

use super::*;

async fn star(w: &World, who: &str, message: i64) {
    let _ = crate::api::reactions::add_reaction(
        State(w.state.clone()),
        Path((message, "\u{2b50}".to_string())),
        as_user(who),
    )
    .await
    .expect("starred");
}

async fn posts_in(w: &World, channel: i64, id: i64) -> Vec<(i64, String)> {
    let rows = sqlx::query(
        "SELECT id, content FROM messages WHERE channel_id = $1 AND author = $2 ORDER BY id",
    )
    .bind(channel)
    .bind(format!("@auto:{id}"))
    .fetch_all(w.db())
    .await
    .expect("posts");
    rows.iter()
        .map(|r| (r.try_get(0).expect("id"), r.try_get(1).expect("content")))
        .collect()
}

#[tokio::test]
async fn a_starboard_reposts_once_at_its_threshold_and_keeps_the_count() {
    for mut w in worlds("kit_starboard").await {
        w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
        crate::db::NewUser::plain("dave").add(w.db()).await;
        add_member(w.db(), "club", "dave", 0, 0, 1).await;
        let board = int(w.db(), "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'stars', 'text', 1) RETURNING id").await;
        let id = save(
            &w,
            Some("alice"),
            json!({
                "name": "Starboard",
                "trigger": {"type": "reaction_added", "emojis": ["\u{2b50}"], "channels": {"only": [{"channel": w.general}]}},
                "actions": [{"aid": "r", "type": "repost"}],
                "kit": {"kit": "starboard", "emoji": "\u{2b50}", "threshold": 2, "channel": board, "self_star": false}
            }),
        )
        .await;
        let source = send(&w, "carol", w.general, "a great idea").await;
        star(&w, "carol", source).await;
        star(&w, "bob", source).await;
        queue::run_due(&w.state).await.expect("run");
        assert!(
            posts_in(&w, board, id).await.is_empty(),
            "the author's own star doesn't count: 1 of 2"
        );
        star(&w, "alice", source).await;
        queue::run_due(&w.state).await.expect("run");
        let posts = posts_in(&w, board, id).await;
        assert_eq!(posts.len(), 1);
        assert!(
            posts[0].1.starts_with("\u{2b50} 2 ")
                && posts[0]
                    .1
                    .ends_with(&format!("/s/club/{}/{source}/", w.general)),
            "{posts:?}"
        );
        star(&w, "dave", source).await;
        queue::run_due(&w.state).await.expect("run");
        let again = posts_in(&w, board, id).await;
        assert_eq!(again.len(), 1, "one repost per message");
        assert!(again[0].1.starts_with("\u{2b50} 3 "), "{again:?}");

        let own = send(&w, "bob", board, "in the board itself").await;
        star(&w, "alice", own).await;
        star(&w, "carol", own).await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            posts_in(&w, board, id).await.len(),
            1,
            "never from its own channel"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn a_sticky_posts_again_after_enough_messages_and_drops_the_last() {
    for mut w in worlds("kit_sticky").await {
        let start = now(w.db()).await;
        w.state = w.state.clone().with_clock(Clock::fixed(start));
        let id = save(
            &w,
            Some("alice"),
            json!({
                "name": "Sticky",
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
                "actions": [{"aid": "s", "type": "sticky"}],
                "kit": {"kit": "sticky", "channel": w.general, "text": "Read the rules", "every": 2, "min_seconds": 30}
            }),
        )
        .await;
        send(&w, "carol", w.general, "one").await;
        queue::run_due(&w.state).await.expect("run");
        let first = posts_in(&w, w.general, id).await;
        assert_eq!(first.len(), 1, "the first message brings it");
        assert_eq!(first[0].1, "Read the rules");
        send(&w, "carol", w.general, "two").await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            posts_in(&w, w.general, id).await,
            first,
            "one message after it"
        );
        w.state = w.state.clone().with_clock(Clock::fixed(start + 60));
        send(&w, "bob", w.general, "three").await;
        queue::run_due(&w.state).await.expect("run");
        let next = posts_in(&w, w.general, id).await;
        assert_eq!(next.len(), 1, "the last one goes");
        assert!(next[0].0 > first[0].0, "posted again at the bottom");
        w.done().await;
    }
}
