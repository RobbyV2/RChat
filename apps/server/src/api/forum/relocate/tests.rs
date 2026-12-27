use super::*;
use crate::{
    api::{
        messages::Quotes,
        test_util::{add_member, done, mem_user, temp_state},
    },
    db::NewUser,
};

async fn setup(db: &Db) -> (i64, i64, i64, i64) {
    for name in ["reader", "writer"] {
        NewUser::plain(name).hash("x").at(1).add(db).await;
        add_member(db, "rchat", name, 0, 0, 0).await;
    }
    let channel = |name: &'static str| {
        sqlx::query_scalar(
        "INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('rchat',$1,'text','forum',0) RETURNING id")
        .bind(name).fetch_one(db)
    };
    let from = channel("notes").await.unwrap();
    let to = channel("news").await.unwrap();
    let root = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'writer','At noon',100) RETURNING id")
        .bind(from).fetch_one(db).await.unwrap();
    let reply = sqlx::query_scalar(
        "INSERT INTO messages(channel_id,thread_root_id,reply_to,author,content,created_at)
        VALUES($1,$2,$2,'reader','Thanks',200) RETURNING id",
    )
    .bind(from)
    .bind(root)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,post_type,created_at,last_activity_at,
        reply_count,last_reply_id,answer_id,pin_position,faq_position,faq_question,slowmode_seconds)
        VALUES($1,$2,'writer','Opening hours','question',100,200,1,$3,$3,0,1,'When?',30)")
        .bind(root).bind(from).bind(reply).execute(db).await.unwrap();
    (from, to, root, reply)
}

async fn moderate(db: &Db, channel: i64) {
    sqlx::query("INSERT INTO channel_moderators(channel_id,subject,account_since,created_at) VALUES($1,'u:reader',1,1)")
        .bind(channel).execute(db).await.unwrap();
}

#[tokio::test]
async fn moves_only_with_both_grants_and_transfers_thread_and_ping_scopes_together() {
    let (state, path) = temp_state("forum_move").await;
    let db = &state.db;
    let (from, to, id, reply) = setup(db).await;
    let change = || {
        move_post(
            State(state.clone()),
            Authed(mem_user("reader", false)),
            Path(id),
            Json(ForumMove { channel_id: to }),
        )
    };
    moderate(db, from).await;
    assert_eq!(change().await.unwrap_err().status(), StatusCode::FORBIDDEN);
    moderate(db, to).await;
    sqlx::query("UPDATE messages SET pinned_at=1,pinned_by='writer' WHERE channel_id=$1")
        .bind(from)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO forum_tags(channel_id,name,created_at) VALUES($1,'Staff',1)")
        .bind(from)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO forum_post_tags(message_id,tag_id) SELECT $1,id FROM forum_tags WHERE channel_id=$2")
        .bind(id).bind(from).execute(db).await.unwrap();
    sqlx::query(
        "INSERT INTO pings(username,kind,scope,server,message_id,thread_root_id,actor,created_at)
        VALUES('writer','reply',$1,'rchat',$2,$3,'reader',200)",
    )
    .bind(format!("c{from}"))
    .bind(reply)
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO group_pings(message_id,channel_id,server,kind,actor,created_at)
        VALUES($1,$2,'rchat','everyone','writer',100)",
    )
    .bind(id)
    .bind(from)
    .execute(db)
    .await
    .unwrap();
    let moved = change().await.unwrap().0;
    assert_eq!(
        (
            moved.id,
            moved.channel_id,
            moved.answer_id,
            moved.slowmode_seconds
        ),
        (id, to, Some(reply), 30)
    );
    assert!(
        moved.tags.is_empty()
            && moved.pinned.is_none()
            && moved.faq.is_none()
            && moved.faq_question.is_none()
    );
    let rows=sqlx::query("SELECT channel_id,pinned_at,pinned_by,reply_to FROM messages WHERE id=$1 OR thread_root_id=$1 ORDER BY id")
        .bind(id).fetch_all(db).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.get::<i64, _>(0) == to
        && r.get::<Option<i64>, _>(1).is_none()
        && r.get::<Option<String>, _>(2).is_none()));
    assert_eq!(rows[1].get::<i64, _>(3), id);
    let scopes=sqlx::query("SELECT p.scope,g.channel_id,f.moved_from FROM pings p JOIN group_pings g ON g.message_id=p.thread_root_id
        JOIN forum_posts f ON f.message_id=g.message_id WHERE p.message_id=$1")
        .bind(reply).fetch_one(db).await.unwrap();
    assert_eq!(scopes.get::<String, _>(0), format!("c{to}"));
    assert_eq!(
        (scopes.get::<i64, _>(1), scopes.get::<i64, _>(2)),
        (to, from)
    );
    let channels = sqlx::query_scalar::<_, i64>(
        "SELECT c.channel_id FROM audit_log a JOIN audit_channels c ON c.entry_id=a.id
        WHERE a.target_id=$1 AND a.action='message.post_move' ORDER BY c.channel_id",
    )
    .bind(id)
    .fetch_all(db)
    .await
    .unwrap();
    assert_eq!(channels, [from, to]);
    done(state, path).await;
}

#[tokio::test]
async fn refusal_rolls_back_the_forum_row_and_any_moved_messages() {
    let (state, path) = temp_state("forum_move_refused").await;
    let db = &state.db;
    let (from, to, id, reply) = setup(db).await;
    moderate(db, from).await;
    moderate(db, to).await;
    let change = || {
        move_post(
            State(state.clone()),
            Authed(mem_user("reader", false)),
            Path(id),
            Json(ForumMove { channel_id: to }),
        )
    };
    sqlx::query("UPDATE forum_posts SET reply_count=$1 WHERE message_id=$2")
        .bind(FORUM_MOVE_MAX_REPLIES + 1)
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(change().await.unwrap_err().status(), StatusCode::CONFLICT);
    sqlx::query("UPDATE forum_posts SET reply_count=1 WHERE message_id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET e2ee=1 WHERE id=$1")
        .bind(reply)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(change().await.unwrap_err().status(), StatusCode::CONFLICT);
    let unchanged = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM messages m JOIN forum_posts p ON p.message_id=$1
        WHERE m.channel_id=$2 AND p.channel_id=$2 AND p.pin_position=0 AND p.moved_from IS NULL",
    )
    .bind(id)
    .bind(from)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(unchanged, 2);
    done(state, path).await;
}

#[tokio::test]
async fn share_copies_only_the_opening_and_captures_the_original_title() {
    let (state, path) = temp_state("forum_share").await;
    let db = &state.db;
    let (from, to, id, reply) = setup(db).await;
    let copy = |source, tags| {
        share(
            State(state.clone()),
            Authed(mem_user("reader", false)),
            Path(source),
            Json(ForumShare {
                channel_id: to,
                title: Some("My copy".into()),
                kind: None,
                tags,
            }),
        )
    };
    assert_eq!(
        copy(reply, vec![]).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
    sqlx::query("UPDATE channels SET sensitive=1 WHERE id=$1")
        .bind(from)
        .execute(db)
        .await
        .unwrap();
    assert_eq!(
        copy(id, vec![]).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    sqlx::query("UPDATE channels SET sensitive=1 WHERE id=$1")
        .bind(to)
        .execute(db)
        .await
        .unwrap();
    let tag: i64 = sqlx::query_scalar(
        "INSERT INTO forum_tags(channel_id,name,created_at) VALUES($1,'Hours',1) RETURNING id",
    )
    .bind(to)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO forum_settings(channel_id,config,updated_at) VALUES($1,$2,1)")
        .bind(to)
        .bind(r#"{"version":1,"require_tag":true}"#)
        .execute(db)
        .await
        .unwrap();
    assert!(copy(id, vec![]).await.is_err());
    let shared = copy(id, vec![tag]).await.unwrap().0;
    assert_ne!(shared.id, id);
    assert_eq!(
        (shared.channel_id, shared.reply_count, shared.tags),
        (to, 0, vec![tag])
    );
    assert_eq!(shared.title, "My copy");
    sqlx::query("UPDATE forum_posts SET title='Changed later' WHERE message_id=$1")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    let opening = messages::load_message(db, shared.id, Quotes::Skip)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(opening.content, "At noon");
    let forward = opening.forward.unwrap();
    assert_eq!(forward.source_id, id);
    assert_eq!(forward.post_title.as_deref(), Some("Opening hours"));
    assert_eq!(forward.author.unwrap().username, "writer");
    done(state, path).await;
}

#[tokio::test]
async fn either_hidden_forum_denies_the_action_and_members_cannot_move_across_servers() {
    let (state, path) = temp_state("forum_move_visibility").await;
    let db = &state.db;
    let (from, to, id, _) = setup(db).await;
    let change = |channel_id| {
        move_post(
            State(state.clone()),
            Authed(mem_user("reader", false)),
            Path(id),
            Json(ForumMove { channel_id }),
        )
    };
    for channel in [from, to] {
        sqlx::query("UPDATE channels SET restrict_view=1 WHERE id=$1")
            .bind(channel)
            .execute(db)
            .await
            .unwrap();
        let refused = share(
            State(state.clone()),
            Authed(mem_user("reader", false)),
            Path(id),
            Json(ForumShare {
                channel_id: to,
                title: None,
                kind: None,
                tags: vec![],
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            change(to).await.unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
        sqlx::query("UPDATE channels SET restrict_view=0 WHERE id=$1")
            .bind(channel)
            .execute(db)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES('away','Away','reader',1)")
        .execute(db).await.unwrap();
    add_member(db, "away", "reader", 1, 0, 0).await;
    moderate(db, from).await;
    let away = sqlx::query_scalar("INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('away','help','text','forum',1) RETURNING id")
        .fetch_one(db).await.unwrap();
    assert_eq!(
        change(away).await.unwrap_err().status(),
        StatusCode::BAD_REQUEST
    );
    done(state, path).await;
}
