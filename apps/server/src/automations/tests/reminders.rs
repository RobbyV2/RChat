use axum::Json;
use axum::extract::{Path, Query, State};

use super::*;
use crate::api::notices::{NoticeKind, NoticesQuery};
use crate::api::reminders::{
    NewReminderReq, RemindersQuery, SnoozeReq, create, delete, list, snooze,
};

async fn set(
    w: &World,
    who: &str,
    due_at: i64,
    note: &str,
    message_id: Option<i64>,
) -> Result<crate::api::reminders::Reminder, crate::api::ApiError> {
    create(
        State(w.state.clone()),
        as_user(who),
        Json(NewReminderReq {
            due_at,
            note: note.into(),
            message_id,
        }),
    )
    .await
    .map(|Json(r)| r)
}

async fn due_now(w: &World) {
    let t = now(w.db()).await - 1;
    exec(
        w.db(),
        &format!("UPDATE automation_jobs SET due_at = {t} WHERE kind = 'personal'"),
    )
    .await;
    queue::run_due(&w.state).await.expect("run");
}

async fn notices_of(w: &World, who: &str) -> Vec<crate::api::notices::Notice> {
    let Json(p) = crate::api::notices::list(
        State(w.state.clone()),
        as_user(who),
        Query(NoticesQuery {
            before: None,
            limit: None,
        }),
    )
    .await
    .expect("notices");
    p.notices
}

fn status(e: crate::api::ApiError) -> u16 {
    e.status().as_u16()
}

#[tokio::test]
async fn a_reminder_arrives_as_a_notice_with_the_way_back_and_can_be_snoozed() {
    for w in worlds("reminders").await {
        let t = now(w.db()).await;
        let message = send(&w, "bob", w.general, "the plan").await;
        let made = set(&w, "carol", t + 3600, "Read the plan", Some(message))
            .await
            .expect("carol sets one");
        assert_eq!(
            (made.server.as_deref(), made.channel_id, made.delivered_at),
            (Some("club"), Some(w.general), None)
        );
        let _ = set(&w, "carol", t + 7200, "", None)
            .await
            .expect("a note alone");

        for (due_at, note, field) in [
            (t + 10, "", "due_at"),
            (t + 400 * 86_400, "", "due_at"),
            (t + 3600, &*"x".repeat(501), "note"),
        ] {
            let Err(e) = set(&w, "carol", due_at, note, None).await else {
                panic!("{field} doesn't fit");
            };
            assert_eq!(status(e), 400, "{field}");
        }
        let hidden = int(w.db(), "INSERT INTO channels(server, name, kind, restrict_view, created_at) VALUES('club', 'staff', 'text', 1, 1) RETURNING id").await;
        let secret = send(&w, "alice", hidden, "staff only").await;
        let Err(e) = set(&w, "carol", t + 3600, "", Some(secret)).await else {
            panic!("carol can't read it");
        };
        assert_eq!(status(e), 404);
        let Err(e) = snooze(
            State(w.state.clone()),
            as_user("bob"),
            Path(made.id),
            Json(SnoozeReq { due_at: t + 600 }),
        )
        .await
        else {
            panic!("not bob's");
        };
        assert_eq!(status(e), 404);

        let Json(page) = list(
            State(w.state.clone()),
            as_user("carol"),
            Query(RemindersQuery { after: None }),
        )
        .await
        .expect("list");
        assert_eq!(page.reminders.len(), 2);
        assert_eq!(page.reminders[0].id, made.id, "soonest first");

        due_now(&w).await;
        let got = notices_of(&w, "carol").await;
        let reminder = got
            .iter()
            .find(|n| n.text == "Read the plan")
            .expect("the reminder");
        assert_eq!(reminder.kind, NoticeKind::Reminder);
        let jump = reminder.jump.clone().expect("the way back");
        assert_eq!(
            (jump.channel_id, jump.message_id),
            (w.general, Some(message))
        );
        assert!(
            got.iter().any(|n| n.text == "Reminder" && n.jump.is_none()),
            "a note alone says Reminder"
        );
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM reminders WHERE delivered_at IS NOT NULL"
            )
            .await,
            2
        );

        let Json(again) = snooze(
            State(w.state.clone()),
            as_user("carol"),
            Path(made.id),
            Json(SnoozeReq { due_at: t + 900 }),
        )
        .await
        .expect("snoozed");
        assert_eq!((again.due_at, again.delivered_at), (t + 900, None));
        due_now(&w).await;
        assert_eq!(
            notices_of(&w, "carol")
                .await
                .iter()
                .filter(|n| n.text == "Read the plan")
                .count(),
            2,
            "it comes again"
        );

        let _ = delete(State(w.state.clone()), as_user("carol"), Path(made.id))
            .await
            .expect("done");
        assert_eq!(
            int(
                w.db(),
                &format!("SELECT COUNT(*) FROM reminders WHERE id = {}", made.id)
            )
            .await,
            0
        );
        w.done().await;
    }
}

#[tokio::test]
async fn snoozing_a_delivered_reminder_counts_against_the_cap() {
    for w in worlds("reminders_cap").await {
        let w = World {
            state: w.state.with_limits(Arc::new(Limits {
                reminders_per_account: 1,
                ..Limits::default()
            })),
            ..w
        };
        let t = now(w.db()).await;
        let first = set(&w, "carol", t + 3600, "one", None)
            .await
            .expect("the first");
        let Err(e) = set(&w, "carol", t + 3600, "two", None).await else {
            panic!("one open at a time");
        };
        assert_eq!(status(e), 400);
        due_now(&w).await;
        let _ = set(&w, "carol", t + 3600, "two", None)
            .await
            .expect("room again once delivered");
        let Err(e) = snooze(
            State(w.state.clone()),
            as_user("carol"),
            Path(first.id),
            Json(SnoozeReq { due_at: t + 900 }),
        )
        .await
        else {
            panic!("snoozing the delivered one would make two open");
        };
        assert_eq!(status(e), 400);
        w.done().await;
    }
}
