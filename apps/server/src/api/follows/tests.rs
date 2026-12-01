use super::*;
use crate::api::access::{Proof, perms::Perm, resolve_channel};
use crate::api::messages::{
    Quotes, SendReq, load_message, post_frame, send_channel_message, send_thread_message,
};
use crate::api::test_util::{add_member, each_db, mem_user, site_sets};
use axum::http::StatusCode;
use serde_json::json;

async fn send(state: &AppState, channel: i64, who: &str, body: &str) -> crate::api::Message {
    send_channel_message(
        State(state.clone()),
        Path(channel),
        Authed(mem_user(who, false)),
        Json(SendReq::text(body.into(), None)),
    )
    .await
    .expect("post")
    .0
}

async fn set(state: &AppState, channel: i64, value: serde_json::Value) -> crate::api::Channel {
    crate::api::servers::update_channel(
        State(state.clone()),
        Authed(mem_user("manager", false)),
        Path(channel),
        Json(serde_json::from_value(value).expect("settings")),
    )
    .await
    .expect("update channel")
    .0
}

#[tokio::test]
async fn publication_uses_the_source_channel_authority_and_current_posting_mode() {
    for (state, temp) in each_db("announcement_publication").await {
        let db = &state.db;
        for (who, admin, bits) in [
            (
                "manager",
                1,
                Perm::ManageChannels as i64 | Perm::DeleteMessages as i64,
            ),
            ("member", 0, 0),
            ("reader", 0, 0),
        ] {
            crate::db::NewUser::plain(who).at(1).add(db).await;
            add_member(db, "rchat", who, admin, bits, 1).await;
        }
        let ch = sqlx::query_scalar(
            "SELECT id FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1",
        )
        .fetch_one(db)
        .await
        .expect("channel");
        let original = send(&state, ch, "member", "A post from before").await;
        let publish =
            |id, who| publish_message(State(state.clone()), Authed(mem_user(who, false)), Path(id));
        let unpublish = |id, who| {
            unpublish_message(State(state.clone()), Authed(mem_user(who, false)), Path(id))
        };
        assert!(matches!(
            publish(original.id, "member").await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        assert!(
            set(&state, ch, json!({"announcement":true}))
                .await
                .announcement
        );
        assert!(matches!(
            publish(original.id, "reader").await,
            Err(ApiError(StatusCode::FORBIDDEN, _, _))
        ));
        // The unique source row serializes two authorized requests and keeps the original time.
        let (first, second) = tokio::join!(
            publish(original.id, "member"),
            publish(original.id, "manager")
        );
        let first = first.expect("member publishes").0;
        let second = second.expect("moderator may publish").0;
        assert_eq!(
            (first.id, first.published_at, first.followers),
            (original.id, second.published_at, 0)
        );
        assert_eq!(
            load_message(db, original.id, Quotes::Skip)
                .await
                .expect("load")
                .expect("held")
                .published_at,
            Some(first.published_at)
        );
        assert!(
            matches!(publication_event(db,ch,original.id).await.expect("replay"),Some(WsEvent::MessagePublished {id,created_at,..}) if id == original.id && created_at == original.created_at)
        );
        let _ = unpublish(original.id, "manager").await.expect("withdraw");
        assert!(
            matches!(publication_event(db,ch,original.id).await.expect("replay"),Some(WsEvent::MessageUnpublished{id,..}) if id == original.id)
        );
        assert!(matches!(
            unpublish(original.id, "manager").await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let audits: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE action='message.unpublish' AND server='rchat'",
        )
        .fetch_one(db)
        .await
        .expect("audit");
        assert_eq!(audits, 1);

        assert!(
            set(&state, ch, json!({"auto_publish":true}))
                .await
                .auto_publish
        );
        let msg = send(&state, ch, "member", "An automatic publication").await;
        assert_eq!(msg.published_at, Some(msg.created_at));
        let response = send_thread_message(
            State(state.clone()),
            Path(msg.id),
            Authed(mem_user("member", false)),
            Json(SendReq::text("Reply".into(), None)),
        )
        .await
        .expect("thread reply")
        .0;
        assert!(response.published_at.is_none());
        assert!(matches!(
            publish(response.id, "manager").await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let user = mem_user("member", false);
        let place = resolve_channel(db, ch, Some(&user), &Proof::none())
            .await
            .expect("channel");
        assert!(
            post_frame(&state, &place, &user, "Widget text".into(), None)
                .await
                .expect("widget")
                .published_at
                .is_none()
        );
        let changed = set(&state, ch, json!({"announcement":false})).await;
        assert!(!changed.announcement && !changed.auto_publish);
        set(&state, ch, json!({"announcement":true})).await;
        assert!(
            send(&state, ch, "member", "Manual again")
                .await
                .published_at
                .is_none()
        );
        site_sets(&state, json!({"following":false})).await;
        assert!(
            matches!(publish(original.id,"member").await,Err(ApiError(StatusCode::NOT_FOUND,_,r)) if r.as_ref().and_then(|r| r.control.as_deref())==Some("following"))
        );
        assert!(
            send(&state, ch, "member", "A regular post")
                .await
                .published_at
                .is_none()
        );
        sqlx::query("DELETE FROM messages WHERE id=$1")
            .bind(msg.id)
            .execute(db)
            .await
            .expect("remove original");
        assert!(
            publication_event(db, ch, msg.id)
                .await
                .expect("no replay of a deleted source")
                .is_none()
        );
        temp.done(state).await;
    }
}
