use super::*;
use crate::api::access::{Proof, perms::Perm, resolve_channel};
use crate::api::messages::{
    Quotes, SendReq, load_message, post_frame, send_channel_message, send_thread_message,
};
use crate::api::test_util::{add_member, each_db, mem_user, site_sets};
use axum::extract::Query;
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

#[tokio::test]
async fn subscriptions_deliver_once_as_the_owner_and_track_edits_and_removal() {
    for (state, tmp) in each_db("follow_delivery").await {
        let db = &state.db;
        let admin =
            Perm::ManageChannels as i64 | Perm::ManageWebhooks as i64 | Perm::DeleteMessages as i64;
        for name in ["manager", "writer", "reader"] {
            crate::db::NewUser::plain(name).at(1).add(db).await;
        }
        sqlx::query(
            "INSERT INTO servers(name,display_name,created_at) VALUES('town','Town Gazette',1)",
        )
        .execute(db)
        .await
        .expect("destination server");
        let dst = sqlx::query_scalar::<_, i64>(
            "INSERT INTO channels(server,name,kind,created_at) VALUES('town','feed','text',1) RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("destination channel");
        let src = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1",
        )
        .fetch_one(db)
        .await
        .expect("source channel");
        for (server, name, is_admin, bits) in [
            ("rchat", "manager", 1, admin),
            ("rchat", "writer", 0, 0),
            ("town", "manager", 1, admin),
            ("town", "reader", 0, 0),
        ] {
            add_member(db, server, name, is_admin, bits, 1).await;
        }
        set(&state, src, json!({"announcement":true})).await;
        let subscribe = |name| {
            create_follow(
                State(state.clone()),
                Authed(mem_user(name, false)),
                Path(src),
                Json(manage::NewFollow { channel_id: dst }),
            )
        };
        assert!(subscribe("writer").await.is_err());
        let override_attempt = create_follow(
            State(state.clone()),
            Authed(mem_user("writer", true)),
            Path(src),
            Json(manage::NewFollow { channel_id: dst }),
        )
        .await;
        assert!(override_attempt.is_err());
        let (left, right) = tokio::join!(subscribe("manager"), subscribe("manager"));
        let f = match (left, right) {
            (Ok(f), Err(e)) | (Err(e), Ok(f)) => {
                assert_eq!(e.status(), StatusCode::CONFLICT);
                f.0
            }
            _ => panic!(
                "a destination created two subscriptions to the same channel or neither request succeeded"
            ),
        };
        assert_eq!((f.channel_id, f.source.channel_id), (dst, Some(src)));
        assert!(matches!(subscribe("manager").await,Err(e) if e.status()==StatusCode::CONFLICT));
        let list = crate::api::webhooks::list_webhooks(
            State(state.clone()),
            Authed(mem_user("manager", false)),
            Path("town".into()),
        )
        .await
        .expect("manager hooks")
        .0;
        assert!(list.iter().any(|h| h.id == f.id
            && h.kind == crate::api::webhooks::HookKind::Follow
            && h.follow.is_some()));
        let query = || Query(manage::After::default());
        let source_page = list_followers(
            State(state.clone()),
            Authed(mem_user("manager", false)),
            Path(src),
            query(),
        )
        .await
        .expect("followers")
        .0;
        assert_eq!(source_page.count, 1);
        let shown = serde_json::to_value(&source_page.items[0]).expect("follower JSON");
        assert!(shown.get("owner").is_none() && shown.get("channel_id").is_none());
        assert_eq!(shown["icon"]["display_name"], "Town Gazette");

        let publish = |id| {
            publish_message(
                State(state.clone()),
                Authed(mem_user("writer", false)),
                Path(id),
            )
        };
        let edit = |id, text: &str| {
            crate::api::messages::edit_message(
                State(state.clone()),
                Path(id),
                Authed(mem_user("writer", false)),
                Json(serde_json::from_value(json!({"content":text})).expect("edit")),
            )
        };
        let original = send(&state, src, "writer", "Headline for @reader").await;
        let marked = publish(original.id).await.expect("publish").0;
        assert_eq!(marked.followers, 1);
        let at = state.clock.unix();
        let (one, two) = tokio::join!(worker::run_due(&state, at), worker::run_due(&state, at));
        assert_eq!(one.expect("worker") + two.expect("competing worker"), 1);
        let copies = |id| {
            sqlx::query_scalar::<_,i64>("SELECT id FROM messages WHERE channel_id=$1 AND id IN (SELECT message_id FROM follow_copies WHERE source_id=$2)").bind(dst).bind(id).fetch_all(db)
        };
        let ids = copies(original.id).await.expect("copies");
        assert_eq!(ids.len(), 1);
        let copy_id = ids[0];
        let read = |id| load_message(db, id, Quotes::Skip);
        let copy = read(copy_id).await.expect("load").expect("stored copy");
        assert_eq!(
            (copy.content, copy.author.display_name),
            ("Headline for @reader".into(), "writer".into())
        );
        assert!(copy.follow.as_ref().is_some_and(
            |link| link.source_id == Some(original.id) && link.follow_id == Some(f.id)
        ));
        assert!(copy.group_mentions.is_empty());
        let _ = edit(original.id, "An edited headline").await.expect("edit");
        assert_eq!(
            worker::run_due(&state, state.clock.unix())
                .await
                .expect("edit delivery"),
            1
        );
        assert_eq!(
            read(copy_id).await.unwrap().unwrap().content,
            "An edited headline"
        );

        sqlx::query(
            "INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'town','follow_in',0)",
        )
        .bind(dst)
        .execute(db)
        .await
        .expect("pause");
        let skipped = send(&state, src, "writer", "While paused").await;
        let _ = publish(skipped.id)
            .await
            .expect("publish while this destination is paused");
        let _ = edit(original.id, "Written during the pause")
            .await
            .expect("paused edit");
        sqlx::query("DELETE FROM channel_features WHERE channel_id=$1 AND feature='follow_in'")
            .bind(dst)
            .execute(db)
            .await
            .expect("resume");
        assert_eq!(
            worker::run_due(&state, state.clock.unix()).await.unwrap(),
            0
        );
        assert!(copies(skipped.id).await.unwrap().is_empty());
        assert_eq!(
            read(copy_id).await.unwrap().unwrap().content,
            "An edited headline"
        );

        let _ = crate::api::messages::delete_message(
            State(state.clone()),
            Path(copy_id),
            Authed(mem_user("manager", false)),
        )
        .await
        .expect("moderator removes copy");
        let _ = edit(original.id, "Updated after removal")
            .await
            .expect("edit after removal");
        assert_eq!(
            worker::run_due(&state, state.clock.unix()).await.unwrap(),
            0
        );
        assert!(copies(original.id).await.unwrap().is_empty());

        let second = send(&state, src, "writer", "Keep this one").await;
        let _ = publish(second.id).await.expect("next publication");
        assert_eq!(
            worker::run_due(&state, state.clock.unix()).await.unwrap(),
            1
        );
        let retained = copies(second.id).await.unwrap()[0];
        set(&state, src, json!({"announcement":false})).await;
        let ending = list_follows(
            State(state.clone()),
            Authed(mem_user("manager", false)),
            Path(dst),
            query(),
        )
        .await
        .expect("ended follow")
        .0;
        assert_eq!(
            ending.items[0]
                .state
                .reason
                .as_ref()
                .and_then(|r| r.control.as_deref()),
            Some("not_announcement")
        );
        assert!(read(retained).await.unwrap().is_some());
        let _ = delete_follow(
            State(state.clone()),
            Authed(mem_user("manager", false)),
            Path(f.id),
        )
        .await
        .expect("remove destination follow");
        let _ = crate::api::messages::delete_message(
            State(state.clone()),
            Path(second.id),
            Authed(mem_user("writer", false)),
        )
        .await
        .expect("remove original");
        assert_eq!(sweep(&state).await.unwrap(), 1);
        assert!(read(retained).await.unwrap().is_none());
        tmp.done(state).await;
    }
}
