use axum::Json;
use axum::extract::{Path, Query, State};
use serde_json::json;

use super::*;
use crate::api::presses::{PressReq, press_component};
use crate::api::tickets::{
    CloseTicketReq, TicketsQuery, add_person, claim, close, list, remove_person, reopen,
};

struct Desk {
    panel: i64,
    tickets: i64,
    helpers: i64,
    category: i64,
}

async fn desk(w: &mut World) -> Desk {
    w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
    crate::db::NewUser::plain("dave").add(w.db()).await;
    add_member(w.db(), "club", "dave", 0, 0, 1).await;
    let helpers = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'helpers', '#ffffff', 0, 2) RETURNING id").await;
    exec(
        w.db(),
        &format!(
            "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', {helpers})"
        ),
    )
    .await;
    let category = int(w.db(), "INSERT INTO channel_categories(server, name, position, created_at) VALUES('club', 'support', 1, 1) RETURNING id").await;
    let panel = save(
        w,
        Some("alice"),
        json!({
            "name": "Panel",
            "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
            "actions": [{"aid": "p", "type": "send_message", "channel": {"channel": w.general}, "text": "Need help?", "components": [[{"type": "button", "cid": "tickets", "label": "Open a ticket", "do": "run"}]]}]
        }),
    )
    .await;
    let tickets = save(
        w,
        Some("alice"),
        json!({
            "name": "Tickets",
            "trigger": {"type": "component", "panel": "tickets"},
            "actions": [{"aid": "t", "type": "open_ticket"}],
            "kit": {"kit": "tickets", "category": category, "staff_roles": [helpers], "name": "ticket-{count}", "max_open_per_member": 1, "intro": "We will help", "close_after_days": 1}
        }),
    )
    .await;
    Desk {
        panel,
        tickets,
        helpers,
        category,
    }
}

async fn pressed(w: &World, who: &str, message: i64) {
    let _ = press_component(
        State(w.state.clone()),
        Path((message, "tickets".to_string())),
        as_user(who),
        Json(PressReq { values: vec![] }),
    )
    .await
    .expect("pressed");
    queue::run_due(&w.state).await.expect("run");
}

async fn rules_of(w: &World, channel: i64) -> Vec<String> {
    let rows =
        sqlx::query("SELECT subject FROM channel_perms WHERE channel_id = $1 ORDER BY subject")
            .bind(channel)
            .fetch_all(w.db())
            .await
            .expect("rules");
    rows.iter()
        .map(|r| r.try_get(0).expect("subject"))
        .collect()
}

async fn channel_row(w: &World, id: i64) -> (String, i64, i64, Option<i64>) {
    let r = sqlx::query(
        "SELECT name, restrict_view, restrict_send, category_id FROM channels WHERE id = $1",
    )
    .bind(id)
    .fetch_one(w.db())
    .await
    .expect("channel");
    (
        r.try_get(0).expect("name"),
        r.try_get(1).expect("view"),
        r.try_get(2).expect("send"),
        r.try_get(3).expect("category"),
    )
}

fn status(e: crate::api::ApiError) -> u16 {
    e.status().as_u16()
}

#[tokio::test]
async fn a_press_opens_a_private_ticket_that_its_opener_and_staff_work() {
    for mut w in worlds("tickets_flow").await {
        let d = desk(&mut w).await;
        send(&w, "bob", w.general, "panel please").await;
        queue::run_due(&w.state).await.expect("run");
        let message = posts_of(&w, d.panel).await[0].0;
        pressed(&w, "carol", message).await;
        let row = sqlx::query(
            "SELECT channel_id, number, opener, status FROM tickets WHERE server = 'club'",
        )
        .fetch_one(w.db())
        .await
        .expect("ticket");
        let (channel, number, opener, state): (i64, i64, String, String) = (
            row.try_get(0).expect("channel"),
            row.try_get(1).expect("number"),
            row.try_get(2).expect("opener"),
            row.try_get(3).expect("status"),
        );
        assert_eq!(
            (number, opener.as_str(), state.as_str()),
            (1, "carol", "open")
        );
        assert_eq!(
            channel_row(&w, channel).await,
            ("ticket-0001".to_string(), 1, 0, Some(d.category))
        );
        assert_eq!(
            rules_of(&w, channel).await,
            vec![format!("r:{}", d.helpers), "u:carol".to_string()]
        );
        assert_eq!(
            int(w.db(), &format!("SELECT COUNT(*) FROM audit_log WHERE action = 'channel.perm_set' AND target_id = {channel}")).await,
            2,
            "the automation's rules are logged"
        );
        assert_eq!(
            text(w.db(), &format!("SELECT content FROM messages WHERE channel_id = {channel} AND author = '@auto:{}'", d.tickets)).await.as_deref(),
            Some("We will help"),
            "the intro"
        );
        pressed(&w, "carol", message).await;
        assert_eq!(
            int(w.db(), "SELECT COUNT(*) FROM tickets").await,
            1,
            "one open ticket per member"
        );

        let Err(e) = claim(State(w.state.clone()), as_user("dave"), Path(channel)).await else {
            panic!("dave can't read it");
        };
        assert_eq!(status(e), 404);
        let Err(e) = claim(State(w.state.clone()), as_user("carol"), Path(channel)).await else {
            panic!("the opener isn't staff");
        };
        assert_eq!(status(e), 403);
        let _ = claim(State(w.state.clone()), as_user("bob"), Path(channel))
            .await
            .expect("bob claims");
        assert_eq!(
            text(w.db(), "SELECT claimed_by FROM tickets")
                .await
                .as_deref(),
            Some("bob")
        );
        let _ = add_person(
            State(w.state.clone()),
            as_user("bob"),
            Path((channel, "dave".to_string())),
        )
        .await
        .expect("added");
        assert!(rules_of(&w, channel).await.contains(&"u:dave".to_string()));
        assert_eq!(
            int(w.db(), &format!("SELECT COUNT(*) FROM audit_log WHERE action = 'channel.perm_set' AND actor = 'bob' AND target_id = {channel} AND details LIKE '%dave%'")).await,
            1,
            "adding is logged"
        );
        let _ = remove_person(
            State(w.state.clone()),
            as_user("bob"),
            Path((channel, "dave".to_string())),
        )
        .await
        .expect("removed");
        assert!(!rules_of(&w, channel).await.contains(&"u:dave".to_string()));
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:dave', 0, 0, 0)")
            .bind(channel)
            .execute(w.db())
            .await
            .expect("a moderator's rule");
        let kept = format!(
            "SELECT COUNT(*) FROM channel_perms WHERE channel_id = {channel} AND subject = 'u:dave' AND can_view = 0 AND can_send = 0"
        );
        for change in ["add", "remove"] {
            let who = Path((channel, "dave".to_string()));
            let _ = match change {
                "add" => add_person(State(w.state.clone()), as_user("bob"), who).await,
                _ => remove_person(State(w.state.clone()), as_user("bob"), who).await,
            }
            .expect("answered");
            assert_eq!(int(w.db(), &kept).await, 1, "{change} leaves the rule");
        }
        sqlx::query("DELETE FROM channel_perms WHERE channel_id = $1 AND subject = 'u:dave'")
            .bind(channel)
            .execute(w.db())
            .await
            .expect("cleared");
        let Err(e) = add_person(
            State(w.state.clone()),
            as_user("bob"),
            Path((channel, "carol".to_string())),
        )
        .await
        else {
            panic!("the opener is in it already");
        };
        assert_eq!(status(e), 400);

        let Json(page) = list(
            State(w.state.clone()),
            as_user("dave"),
            Path("club".into()),
            Query(TicketsQuery {
                status: None,
                before: None,
            }),
        )
        .await
        .expect("dave lists");
        assert!(page.tickets.is_empty(), "dave can't view the channel");
        let Json(page) = list(
            State(w.state.clone()),
            as_user("bob"),
            Path("club".into()),
            Query(TicketsQuery {
                status: None,
                before: None,
            }),
        )
        .await
        .expect("bob lists");
        assert_eq!(page.tickets.len(), 1);

        let _ = close(
            State(w.state.clone()),
            as_user("carol"),
            Path(channel),
            Json(CloseTicketReq {
                reason: Some("Sorted".into()),
            }),
        )
        .await
        .expect("carol closes");
        assert_eq!(channel_row(&w, channel).await.0, "closed-ticket-0001");
        assert_eq!(
            int(w.db(), &format!("SELECT COUNT(*) FROM audit_log WHERE actor = 'carol' AND target_id = {channel} AND action IN ('channel.update', 'channel.perm_clear')")).await,
            2,
            "the opener's close is logged: the rename and lock, and their rule"
        );
        assert_eq!(channel_row(&w, channel).await.2, 1, "locked");
        assert!(!rules_of(&w, channel).await.contains(&"u:carol".to_string()));
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_marks WHERE key LIKE 'ticket:%'"
            )
            .await,
            1
        );
        let _ = reopen(State(w.state.clone()), as_user("bob"), Path(channel))
            .await
            .expect("bob reopens");
        assert_eq!(channel_row(&w, channel).await.0, "ticket-0001");
        assert!(rules_of(&w, channel).await.contains(&"u:carol".to_string()));
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM automation_marks WHERE key LIKE 'ticket:%'"
            )
            .await,
            0
        );

        let _ = close(
            State(w.state.clone()),
            as_user("bob"),
            Path(channel),
            Json(CloseTicketReq { reason: None }),
        )
        .await
        .expect("bob closes");
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM tickets WHERE delete_at IS NOT NULL"
            )
            .await,
            1,
            "its deletion is due in a day"
        );
        let t = now(w.db()).await - 1;
        exec(
            w.db(),
            &format!("UPDATE automation_jobs SET due_at = {t} WHERE kind = 'undo'"),
        )
        .await;
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM channels WHERE id = {channel}")
            )
            .await,
            0,
            "deleted a day after it closed"
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM tickets WHERE channel_id IS NULL AND status = 'closed'"
            )
            .await,
            1
        );
        w.done().await;
    }
}
