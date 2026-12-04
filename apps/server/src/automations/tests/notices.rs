use axum::Json;
use axum::extract::{Query, State};
use serde_json::{Value, json};

use super::*;
use crate::api::notices::{NOTICES_KEPT, NoticeKind, NoticesQuery, NoticesSeenReq, list, seen};

async fn fixed(w: &mut World) {
    w.state = w.state.clone().with_clock(Clock::fixed(now(w.db()).await));
}

fn thanks(w: &World) -> Value {
    json!({
        "name": "Thanks",
        "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
        "actions": [{"aid": "n", "type": "notify", "text": "Thanks for writing here"}]
    })
}

async fn page(w: &World, who: &str, before: Option<i64>) -> crate::api::notices::NoticePage {
    let Json(p) = list(
        State(w.state.clone()),
        as_user(who),
        Query(NoticesQuery {
            before,
            limit: None,
        }),
    )
    .await
    .expect("list");
    p
}

#[tokio::test]
async fn notify_sends_the_member_a_notice_only_they_see() {
    for mut w in worlds("notice_notify").await {
        fixed(&mut w).await;
        let id = save(&w, Some("alice"), thanks(&w)).await;
        let mut events = w.state.hub.subscribe();
        send(&w, "carol", w.general, "hello").await;
        queue::run_due(&w.state).await.expect("run");
        let mine = page(&w, "carol", None).await.notices;
        assert_eq!(mine.len(), 1);
        let n = &mine[0];
        assert_eq!(n.kind, NoticeKind::Automation);
        assert_eq!(n.server.as_deref(), Some("club"));
        assert_eq!(n.channel_id, Some(w.general));
        assert_eq!(n.text, "Thanks for writing here");
        assert!(!n.seen);
        assert!(
            page(&w, "bob", None).await.notices.is_empty(),
            "nobody else's"
        );
        let mut told = None;
        while let Ok(ev) = events.try_recv() {
            if let WsEvent::Notice { username, notice } = ev {
                told = Some((username, *notice));
            }
        }
        assert_eq!(
            told,
            Some(("carol".to_string(), n.clone())),
            "to carol's connections"
        );
        let had = runs(&w, id).await;
        assert_eq!(had[0].0, "ok");
        assert_eq!(had[0].1["done"], json!(["n"]));

        let event = had[0].1["event"].as_str().expect("event").to_string();
        let replay = json!({"key": event, "event": {"kind": "message_sent", "at": now(w.db()).await, "channel": w.general, "member": {"name": "carol"}}});
        let t = now(w.db()).await;
        let mut conn = w.db().acquire().await.expect("conn");
        queue::insert(
            &mut conn,
            &NewJob {
                server: Some("club"),
                username: Some("carol"),
                automation: Some(id),
                kind: Kind::Event,
                payload: &replay,
                cause: &Cause::none(),
                due_at: t,
                dedupe: None,
            },
            t,
        )
        .await
        .expect("replay");
        drop(conn);
        queue::run_due(&w.state).await.expect("run");
        assert_eq!(
            page(&w, "carol", None).await.notices.len(),
            1,
            "a run of the same event sends it once"
        );
        w.done().await;
    }
}

#[tokio::test]
async fn notices_page_newest_first_dismiss_and_keep_the_newest_hundred() {
    for mut w in worlds("notice_list").await {
        fixed(&mut w).await;
        let mut conn = w.db().acquire().await.expect("conn");
        for i in 0..(NOTICES_KEPT + 5) {
            crate::api::notices::insert(
                &mut conn,
                &crate::api::notices::NewNotice {
                    username: "carol",
                    server: Some("club"),
                    channel_id: None,
                    kind: NoticeKind::Automation,
                    text: &format!("n{i}"),
                    jump: None,
                },
            )
            .await
            .expect("notice");
        }
        drop(conn);
        assert_eq!(
            int(
                w.db(),
                "SELECT COUNT(*) FROM notices WHERE username = 'carol'"
            )
            .await,
            NOTICES_KEPT,
            "the oldest go past the cap"
        );
        let first = page(&w, "carol", None).await;
        assert_eq!(first.notices.len(), 50);
        assert_eq!(first.notices[0].text, format!("n{}", NOTICES_KEPT + 4));
        let second = page(&w, "carol", first.next).await;
        assert_eq!(second.notices.len(), 50);
        assert_eq!(second.notices[49].text, "n5");
        assert_eq!(second.next, None);

        let ids: Vec<i64> = first.notices.iter().take(3).map(|n| n.id).collect();
        let Json(_) = seen(
            State(w.state.clone()),
            as_user("bob"),
            Json(NoticesSeenReq { ids: ids.clone() }),
        )
        .await
        .expect("bob");
        assert!(
            page(&w, "carol", None).await.notices[..3]
                .iter()
                .all(|n| !n.seen),
            "only your own"
        );
        let Json(_) = seen(
            State(w.state.clone()),
            as_user("carol"),
            Json(NoticesSeenReq { ids }),
        )
        .await
        .expect("carol");
        let after = page(&w, "carol", None).await;
        assert!(after.notices[..3].iter().all(|n| n.seen));
        assert!(!after.notices[3].seen);
        let Err(too_many) = seen(
            State(w.state.clone()),
            as_user("carol"),
            Json(NoticesSeenReq {
                ids: (0..101).collect(),
            }),
        )
        .await
        else {
            panic!("more than 100 ids");
        };
        assert_eq!(too_many.status().as_u16(), 400);
        w.done().await;
    }
}

#[tokio::test]
async fn a_press_answer_waits_as_a_notice_when_the_presser_has_no_connection() {
    for mut w in worlds("notice_press").await {
        fixed(&mut w).await;
        let fans = int(w.db(), "INSERT INTO roles(server, name, color, perms, position) VALUES('club', 'fans', '#ffffff', 0, 1) RETURNING id").await;
        let id = save(
            &w,
            Some("alice"),
            json!({
                "name": "Roles",
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": w.general}]}},
                "actions": [{"aid": "p", "type": "send_message", "channel": {"channel": w.general}, "text": "Pick", "components": [[{"type": "button", "cid": "fans", "label": "Fans", "do": "role", "role": fans}]]}]
            }),
        )
        .await;
        send(&w, "bob", w.general, "panel please").await;
        queue::run_due(&w.state).await.expect("run");
        let message = posts_of(&w, id).await[0].0;
        let Json(answer) = crate::api::presses::press_component(
            State(w.state.clone()),
            axum::extract::Path((message, "fans".to_string())),
            as_user("carol"),
            Json(crate::api::presses::PressReq { values: vec![] }),
        )
        .await
        .expect("press");
        let kept = page(&w, "carol", None).await.notices;
        assert_eq!(kept.len(), 1, "carol has no connection open");
        assert_eq!(kept[0].text, answer.text);
        assert_eq!(kept[0].channel_id, Some(w.general));
        w.done().await;
    }
}
