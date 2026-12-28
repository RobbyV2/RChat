use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use sqlx::Row;

use super::{
    config::{self, ForumConfig, ForumPosting},
    listing::{page, summary},
    posts::{self, AnswerReq, ForumStatePatch, PostQuery},
};
use crate::{
    api::{
        Authed,
        test_util::{add_member, done, mem_user, temp_state},
    },
    db::{Db, NewUser},
};

async fn forum(db: &Db) -> i64 {
    for name in ["writer", "reader"] {
        NewUser::plain(name).hash("x").at(1).add(db).await;
        add_member(db, "rchat", name, 0, 0, 0).await;
    }
    sqlx::query_scalar("INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('rchat','help','text','forum',0) RETURNING id")
        .fetch_one(db).await.unwrap()
}

async fn message(db: &Db, channel: i64, root: Option<i64>) -> i64 {
    let author = if root.is_some() { "reader" } else { "writer" };
    let id = sqlx::query_scalar("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1,$2,$3,'Opening hours',100) RETURNING id")
        .bind(channel).bind(root).bind(author).fetch_one(db).await.unwrap();
    if root.is_none() {
        sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,post_type,created_at,last_activity_at) VALUES($1,$2,'writer','Hours','question',100,100)")
            .bind(id).bind(channel).execute(db).await.unwrap();
    }
    id
}

#[tokio::test]
async fn pins_and_equal_sort_keys_page_independently_and_an_old_post_can_be_updated() {
    let (state, path) = temp_state("forum_pages").await;
    let db = &state.db;
    let channel = forum(db).await;
    let writer = mem_user("writer", false);
    let access = config::forum_channel(db, channel, &writer).await.unwrap();
    let first = message(db, channel, None).await;
    let middle = message(db, channel, None).await;
    let last = message(db, channel, None).await;
    let pinned = message(db, channel, None).await;
    sqlx::query("UPDATE forum_posts SET pin_position=0 WHERE message_id=$1")
        .bind(pinned)
        .execute(db)
        .await
        .unwrap();
    let mut query = PostQuery {
        limit: Some(2),
        q: Some("OPENING".into()),
        ..Default::default()
    };
    let one = page(db, &access, Some(&writer), &query, 200).await.unwrap();
    assert_eq!(one.pinned[0].id, pinned);
    assert_eq!(
        one.posts.iter().map(|p| p.id).collect::<Vec<_>>(),
        [last, middle]
    );
    query.cursor = Some(one.next_cursor.unwrap());
    let two = page(db, &access, Some(&writer), &query, 200).await.unwrap();
    assert!(two.pinned.is_empty());
    assert_eq!(two.posts.len(), 1);
    assert_eq!(two.posts[0].id, first);
    assert!(two.next_cursor.is_none());
    query.sort = Some("top".into());
    assert!(page(db, &access, Some(&writer), &query, 200).await.is_err());
    query.cursor = None;
    query.window = Some("day".into());
    let top = page(db, &access, Some(&writer), &query, 100_000)
        .await
        .unwrap();
    assert!(top.posts.is_empty());
    assert_eq!(top.pinned.len(), 1);
    let old = summary(db, &access, first, 300_000).await.unwrap();
    assert!(old.archived);
    let req: ForumStatePatch = serde_json::from_str(r#"{"closed":true}"#).unwrap();
    let changed = posts::state(State(state.clone()), Authed(writer), Path(first), Json(req))
        .await
        .unwrap();
    assert!(changed.closed);
    done(state, path).await;
}

#[tokio::test]
async fn questions_accept_only_visible_replies_and_raw_deletion_clears_the_choice() {
    let (state, path) = temp_state("forum_answer_delete").await;
    let db = &state.db;
    let channel = forum(db).await;
    let root = message(db, channel, None).await;
    let other = message(db, channel, None).await;
    let wrong = message(db, channel, Some(other)).await;
    let first = message(db, channel, Some(root)).await;
    let second = message(db, channel, Some(root)).await;
    sqlx::query("UPDATE forum_posts SET reply_count=2,last_reply_id=$1,last_activity_at=200 WHERE message_id=$2")
        .bind(second).bind(root).execute(db).await.unwrap();
    let choose = |name: &str, message_id| {
        posts::answer(
            State(state.clone()),
            Authed(mem_user(name, false)),
            Path(root),
            Json(AnswerReq { message_id }),
        )
    };
    assert_eq!(
        choose("reader", first).await.unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        choose("writer", wrong).await.unwrap_err().status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        choose("writer", first).await.unwrap().answer_id,
        Some(first)
    );
    let cleared = posts::clear_answer(
        State(state.clone()),
        Authed(mem_user("writer", false)),
        Path(root),
    )
    .await
    .unwrap();
    assert!(!cleared.solved);
    assert!(choose("writer", first).await.unwrap().solved);
    sqlx::query("INSERT INTO channel_moderators(channel_id,subject,account_since,created_at) VALUES($1,'u:reader',1,1)")
        .bind(channel).execute(db).await.unwrap();
    assert_eq!(
        choose("reader", second).await.unwrap().answer_id,
        Some(second)
    );
    sqlx::query("INSERT INTO forum_settings(channel_id,config,updated_at) VALUES($1,$2,1)")
        .bind(channel)
        .bind(r#"{"version":1,"close_solved_after":3600}"#)
        .execute(db)
        .await
        .unwrap();
    let reader = mem_user("reader", false);
    let access = config::forum_channel(db, channel, &reader).await.unwrap();
    let closed = PostQuery {
        status: Some("closed".into()),
        ..Default::default()
    };
    let timed = page(db, &access, Some(&reader), &closed, 4000)
        .await
        .unwrap();
    assert_eq!(timed.posts.len(), 1);
    assert!(timed.posts[0].closed && !timed.posts[0].closed_by_author);
    // Bypass every HTTP delete path. The trigger also covers bulk removal and expiry.
    sqlx::query("DELETE FROM messages WHERE id=$1")
        .bind(second)
        .execute(db)
        .await
        .unwrap();
    let row = sqlx::query("SELECT answer_id, answered_by, reply_count, last_reply_id, last_activity_at FROM forum_posts WHERE message_id=$1")
        .bind(root).fetch_one(db).await.unwrap();
    assert_eq!(row.get::<Option<i64>, _>(0), None);
    assert_eq!(row.get::<Option<String>, _>(1), None);
    assert_eq!(row.get::<i64, _>(2), 1);
    assert_eq!(row.get::<i64, _>(3), first);
    assert_eq!(row.get::<i64, _>(4), 100);
    assert!(!summary(db, &access, root, 4000).await.unwrap().closed);
    done(state, path).await;
}

#[tokio::test]
async fn a_posting_role_is_not_moderation_and_a_stale_moderator_grant_does_not_count() {
    let (state, path) = temp_state("forum_post_roles").await;
    let db = &state.db;
    let channel = forum(db).await;
    let reader = mem_user("reader", false);
    let access = config::forum_channel(db, channel, &reader).await.unwrap();
    let role: i64 = sqlx::query_scalar(
        "INSERT INTO roles(server,name,color) VALUES('rchat','Writer','#222222') RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    let config = ForumConfig {
        posting: ForumPosting::Roles,
        post_roles: vec![role],
        ..Default::default()
    };
    sqlx::query("INSERT INTO forum_settings(channel_id, config, updated_at) VALUES($1,$2,1)")
        .bind(channel)
        .bind(serde_json::to_string(&config).unwrap())
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO channel_moderators(channel_id,subject,account_since,created_at) VALUES($1,'u:reader',0,0)")
        .bind(channel).execute(db).await.unwrap();
    let query = PostQuery::default();
    let read = || page(db, &access, Some(&reader), &query, 200);
    let denied = read().await.unwrap();
    assert!(!denied.can_post && !denied.moderator);
    sqlx::query("INSERT INTO user_roles(server,username,role_id) VALUES('rchat','reader',$1)")
        .bind(role)
        .execute(db)
        .await
        .unwrap();
    let allowed = read().await.unwrap();
    assert!(allowed.can_post && !allowed.moderator);
    assert!(
        config::opening_gate(db, &access, &reader, "discussion", &[])
            .await
            .is_ok()
    );
    sqlx::query("DELETE FROM user_roles WHERE server='rchat' AND username='reader'")
        .execute(db)
        .await
        .unwrap();
    assert!(!read().await.unwrap().can_post);
    done(state, path).await;
}

#[test]
fn null_removes_a_pin_or_faq_while_an_omitted_field_is_unchanged() {
    let update: ForumStatePatch =
        serde_json::from_str(r#"{"pin_position":null,"faq":null}"#).unwrap();
    assert_eq!(update.pin_position, Some(None));
    assert!(matches!(update.faq, Some(None)));
    let empty: ForumStatePatch = serde_json::from_str("{}").unwrap();
    assert!(empty.pin_position.is_none() && empty.faq.is_none());
}

#[tokio::test]
async fn pins_faq_and_answer_ids_obey_the_same_history_floor_as_message_links() {
    let (state, path) = temp_state("forum_history").await;
    let db = &state.db;
    let channel = forum(db).await;
    let old = message(db, channel, None).await;
    let owned = message(db, channel, None).await;
    let answer = message(db, channel, Some(owned)).await;
    sqlx::query("UPDATE messages SET author='reader' WHERE id=$1")
        .bind(owned)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE messages SET author='writer' WHERE id=$1")
        .bind(answer)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE forum_posts SET author='reader',answer_id=$1 WHERE message_id=$2")
        .bind(answer)
        .bind(owned)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE forum_posts SET pin_position=0,faq_position=0 WHERE message_id=$1")
        .bind(old)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE members SET joined_at=200 WHERE server='rchat' AND username='reader'")
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:reader', 1, 1, 0)")
        .bind(channel).execute(db).await.unwrap();
    let reader = mem_user("reader", false);
    let access = config::forum_channel(db, channel, &reader).await.unwrap();
    let mut query = PostQuery::default();
    let shown = page(db, &access, Some(&reader), &query, 300).await.unwrap();
    assert!(shown.pinned.is_empty());
    assert_eq!(shown.posts.len(), 1);
    assert_eq!(shown.posts[0].id, owned);
    assert_eq!(shown.posts[0].answer_id, None);
    assert!(!shown.posts[0].solved);
    for filter in ["faq", "solved"] {
        query.status = Some(filter.into());
        let result = page(db, &access, Some(&reader), &query, 300).await.unwrap();
        assert!(result.pinned.is_empty() && result.posts.is_empty());
    }
    let choose = posts::answer(
        State(state.clone()),
        Authed(reader),
        Path(owned),
        Json(AnswerReq { message_id: answer }),
    )
    .await;
    assert_eq!(choose.unwrap_err().status(), StatusCode::NOT_FOUND);
    done(state, path).await;
}

#[tokio::test]
async fn votes_and_follows_are_private_and_thread_limited() {
    use super::interactions::*;
    use axum::extract::Query;
    let (state, path) = temp_state("forum_choices").await;
    let db = &state.db;
    let id = forum(db).await;
    let root = message(db, id, None).await;
    let reply = message(db, id, Some(root)).await;
    let unrelated = message(db, id, None).await;
    let mut reader = mem_user("reader", false);
    reader.created_at = 1;
    let sender = || Authed(reader.clone());
    let do_vote = |id, value| {
        vote(
            State(state.clone()),
            sender(),
            Path(id),
            Json(ForumVoteReq { value }),
        )
    };
    assert!(do_vote(root, 1).await.is_err());
    sqlx::query("INSERT INTO forum_settings(channel_id,config,updated_at) VALUES($1,$2,1)")
        .bind(id)
        .bind(r#"{"version":1,"votes":"updown"}"#)
        .execute(db)
        .await
        .unwrap();
    assert!(do_vote(reply, 1).await.is_err());
    assert!(do_vote(root, 2).await.is_err());
    assert_eq!(do_vote(root, -1).await.unwrap().downs, 1);
    let tally = do_vote(root, 1).await.unwrap().0;
    assert_eq!((tally.ups, tally.downs, tally.mine), (1, 0, 1));
    let serialized = serde_json::to_value(&tally).unwrap();
    assert_eq!(
        serialized,
        serde_json::json!({"id":root,"ups":1,"downs":0,"mine":1})
    );
    let _ = follow(
        State(state.clone()),
        sender(),
        Path(root),
        Json(ForumFollow {
            level: "mentions".into(),
        }),
    )
    .await
    .unwrap();
    let result = engagement(
        State(state.clone()),
        Authed(mem_user("writer", false)),
        Path(root),
        Query(ForumEngagementQuery {
            replies: Some(format!("{reply},{unrelated}")),
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(result.len(), 2);
    assert_eq!((result[0].id, result[0].mine, result[0].ups), (root, 0, 1));
    assert_eq!(result[1].id, reply);
    let access = config::forum_channel(db, id, &reader).await.unwrap();
    let query = PostQuery {
        status: Some("all".into()),
        following: Some(true),
        ..Default::default()
    };
    let followed = page(db, &access, Some(&reader), &query, 200)
        .await
        .unwrap()
        .posts;
    assert_eq!(followed.len(), 1);
    assert_eq!(followed[0].following.as_deref(), Some("mentions"));
    assert_eq!(followed[0].mine, Some(1));
    let public = page(db, &access, None, &PostQuery::default(), 200)
        .await
        .unwrap();
    assert!(
        public
            .posts
            .iter()
            .all(|p| p.mine.is_none() && p.following.is_none())
    );
    let _ = unfollow(State(state.clone()), sender(), Path(root))
        .await
        .unwrap();
    assert!(
        page(db, &access, Some(&reader), &query, 200)
            .await
            .unwrap()
            .posts
            .is_empty()
    );
    let mut tx = crate::db::begin_write(db).await.unwrap();
    forget(db, &mut tx, "reader", Some("rchat")).await.unwrap();
    tx.commit().await.unwrap();
    let post = summary(db, &access, root, 200).await.unwrap();
    assert_eq!((post.score, post.ups, post.mine), (0, 0, Some(0)));
    done(state, path).await;
}

#[tokio::test]
async fn unfollowing_survives_deleting_the_only_reply_in_either_order() {
    use super::{
        interactions::{ForumFollow, follow, unfollow},
        notifications::{FollowQuery, list, unread},
    };
    use crate::api::{messages, test_util::each_db};
    use axum::extract::Query;

    for (state, temp) in each_db("forum_unfollow").await {
        let db = &state.db;
        let channel = forum(db).await;
        let mut reader = mem_user("reader", false);
        reader.created_at = 1;
        let sender = || Authed(reader.clone());
        let access = config::forum_channel(db, channel, &reader).await.unwrap();
        for delete_first in [true, false] {
            let root = message(db, channel, None).await;
            let post = || summary(db, &access, root, crate::db::now());
            let reply = |who, text: &str| {
                messages::send_thread_message(
                    State(state.clone()),
                    Path(root),
                    who,
                    Json(serde_json::from_value(serde_json::json!({"content":text})).unwrap()),
                )
            };
            let first = reply(sender(), "First").await.unwrap().id;
            assert_eq!(post().await.unwrap().following.as_deref(), Some("all"));
            let delete = || messages::delete_message(State(state.clone()), Path(first), sender());
            if delete_first {
                let _ = delete().await.unwrap();
            }
            let _ = unfollow(State(state.clone()), sender(), Path(root))
                .await
                .unwrap();
            if !delete_first {
                let _ = delete().await.unwrap();
            }
            let _ = reply(sender(), "Back again").await.unwrap();
            let _ = reply(Authed(mem_user("writer", false)), "Update")
                .await
                .unwrap();
            assert!(post().await.unwrap().following.is_none());
            let follows = list(
                State(state.clone()),
                sender(),
                Query(FollowQuery {
                    server: None,
                    cursor: None,
                }),
            )
            .await
            .unwrap();
            assert!(follows.0.iter().all(|f| f.root_id != root));
            assert_eq!(
                unread(State(state.clone()), sender()).await.unwrap().count,
                0
            );
            let _ = follow(
                State(state.clone()),
                sender(),
                Path(root),
                Json(ForumFollow {
                    level: "mentions".into(),
                }),
            )
            .await
            .unwrap();
            assert_eq!(post().await.unwrap().following.as_deref(), Some("mentions"));
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn post_edits_preserve_moderated_tags_and_lock_and_clear_obsolete_answers() {
    let (state, path) = temp_state("forum_post_edit").await;
    let db = &state.db;
    let id = forum(db).await;
    let root = message(db, id, None).await;
    let reply = message(db, id, Some(root)).await;
    sqlx::query("UPDATE forum_posts SET answer_id=$1, answered_by='writer' WHERE message_id=$2")
        .bind(reply)
        .bind(root)
        .execute(db)
        .await
        .unwrap();
    let tag:i64=sqlx::query_scalar("INSERT INTO forum_tags(channel_id,name,moderated,created_at) VALUES($1,'Staff',1,1) RETURNING id").bind(id).fetch_one(db).await.unwrap();
    let change = |value| {
        super::edit::patch(
            State(state.clone()),
            Authed(mem_user("writer", false)),
            Path(root),
            Json(serde_json::from_value(value).unwrap()),
        )
    };
    assert!(change(serde_json::json!({"tags":[tag]})).await.is_err());
    sqlx::query("INSERT INTO forum_post_tags(message_id,tag_id) VALUES($1,$2)")
        .bind(root)
        .bind(tag)
        .execute(db)
        .await
        .unwrap();
    assert!(change(serde_json::json!({"tags":[]})).await.is_err());
    assert!(
        change(serde_json::json!({"slowmode_seconds":3}))
            .await
            .is_err()
    );
    let changed = change(serde_json::json!({"title":"New hours","tags":[tag],"type":"discussion"}))
        .await
        .unwrap()
        .0;
    assert_eq!(changed.title, "New hours");
    assert_eq!(changed.tags, vec![tag]);
    assert!(changed.answer_id.is_none());
    sqlx::query("UPDATE forum_posts SET locked_at=200 WHERE message_id=$1")
        .bind(root)
        .execute(db)
        .await
        .unwrap();
    assert!(
        change(serde_json::json!({"title":"Blocked"}))
            .await
            .is_err()
    );
    done(state, path).await;
}

#[tokio::test]
async fn creation_is_atomic_and_each_post_inherits_its_reply_slowmode() {
    let (state, path) = temp_state("forum_atomic_post").await;
    let db = &state.db;
    let id = forum(db).await;
    sqlx::query("INSERT INTO forum_settings(channel_id,config,updated_at) VALUES($1,$2,1)")
        .bind(id)
        .bind(
            r#"{"version":1,"types":[{"type":"discussion"},{"type":"link"}],"reply_slowmode":30}"#,
        )
        .execute(db)
        .await
        .unwrap();
    let create = |kind| {
        posts::create(
            State(state.clone()),
            Authed(mem_user("writer", false)),
            Path(id),
            Json(
                serde_json::from_value(
                    serde_json::json!({"type":kind,"title":"Hours","content":"No link here"}),
                )
                .unwrap(),
            ),
        )
    };
    assert!(create("link").await.is_err());
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM messages WHERE channel_id=$1")
            .bind(id)
            .fetch_one(db)
            .await
            .unwrap(),
        0
    );
    let post = create("discussion").await.unwrap().0;
    assert_eq!(post.title, "Hours");
    assert_eq!(post.following.as_deref(), Some("all"));
    assert_eq!(post.slowmode_seconds, 30);
    done(state, path).await;
}
