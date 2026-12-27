use super::*;
use crate::{
    api::{
        forum::edit as metadata,
        test_util::{add_member, each_db, each_db_keyed, mem_user},
    },
    db::NewUser,
};
use serde_json::json;

async fn setup(db: &Db) -> (i64, i64) {
    for name in ["writer", "reader", "mod"] {
        NewUser::plain(name).hash("x").at(1).add(db).await;
        add_member(db, "rchat", name, 0, 0, 0).await;
    }
    let channel = sqlx::query_scalar::<_, i64>(
        "INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('rchat','help','text','forum',0) RETURNING id",
    ).fetch_one(db).await.unwrap();
    sqlx::query("INSERT INTO channel_moderators(channel_id,subject,account_since,created_at) VALUES($1,'u:mod',1,1)")
        .bind(channel).execute(db).await.unwrap();
    let root = sqlx::query_scalar::<_, i64>("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'writer','First version',100) RETURNING id")
        .bind(channel).fetch_one(db).await.unwrap();
    sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,created_at,last_activity_at) VALUES($1,$2,'writer','First title',100,100)")
        .bind(root).bind(channel).execute(db).await.unwrap();
    let reply = sqlx::query_scalar("INSERT INTO messages(channel_id,thread_root_id,author,content,created_at) VALUES($1,$2,'reader','Answer',101) RETURNING id")
        .bind(channel).bind(root).fetch_one(db).await.unwrap();
    (root, reply)
}

async fn history(state: &AppState, root: i64, viewer: &str) -> Vec<ForumRevision> {
    list(
        State(state.clone()),
        MaybeAuthed(Some(mem_user(viewer, false))),
        Path(root),
        HeaderMap::new(),
        Query(RevisionQuery { cursor: None }),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn wiki_edits_keep_the_original_author_and_hiding_is_scoped_and_audited() {
    for (state, temp) in each_db("forum_wiki").await {
        let db = &state.db;
        let (id, reply) = setup(db).await;
        let patch = |name: &str, value| {
            metadata::patch(
                State(state.clone()),
                Authed(mem_user(name, false)),
                Path(id),
                Json(serde_json::from_value(value).unwrap()),
            )
        };
        let contribute = |target, text: &str, previous: &str| {
            edit(
                State(state.clone()),
                Authed(mem_user("reader", false)),
                Path(target),
                Json(ForumWikiEdit {
                    content: text.to_owned(),
                    previous: Some(previous.to_owned()),
                }),
            )
        };
        let revert = |name: &str, rev| {
            restore(
                State(state.clone()),
                Authed(mem_user(name, false)),
                Path((id, rev)),
            )
        };
        let conceal = |name: &str, rev| {
            hide(
                State(state.clone()),
                Authed(mem_user(name, false)),
                Path((id, rev)),
            )
        };

        assert!(patch("reader", json!({"wiki":true})).await.is_err());
        assert!(contribute(id, "No wiki", "First version").await.is_err());
        assert!(patch("writer", json!({"wiki":true})).await.unwrap().wiki);
        assert!(contribute(reply, "Not an opening", "Answer").await.is_err());
        let saved = contribute(id, "Reader version", "First version")
            .await
            .unwrap();
        assert_eq!(saved.opening.author.username, "writer");
        assert_eq!(saved.opening.content, "Reader version");
        assert!(contribute(id, "Overwrite", "First version").await.is_err());
        let prior = history(&state, id, "reader").await;
        assert_eq!(prior.len(), 1);
        assert_eq!(prior[0].editor.as_deref(), Some("writer"));
        assert_eq!(prior[0].created_at, 100);
        assert_eq!(prior[0].current_editor.as_deref(), Some("reader"));
        let first = prior[0].id;
        assert!(revert("reader", first).await.is_err());
        assert!(conceal("writer", first).await.is_err());
        let other = sqlx::query_scalar::<_, i64>(
            "INSERT INTO post_revisions(message_id,content,created_at) VALUES($1,'Other message',100) RETURNING id",
        ).bind(reply).fetch_one(db).await.unwrap();
        assert!(revert("mod", other).await.is_err());
        assert!(conceal("mod", other).await.is_err());

        let _ = patch("writer", json!({"title":"New title"})).await.unwrap();
        let saved = revert("writer", first).await.unwrap();
        assert_eq!(saved.post.title, "First title");
        assert_eq!(saved.opening.content, "First version");
        let prior = history(&state, id, "writer").await;
        assert_eq!(prior.len(), 3);
        assert_eq!(prior[0].title.as_deref(), Some("New title"));
        assert_eq!(prior[1].editor.as_deref(), Some("reader"));
        assert_eq!(prior[1].content, "Reader version");
        let hidden = prior[1].id;
        let earlier = list(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("reader", false))),
            Path(id),
            HeaderMap::new(),
            Query(RevisionQuery {
                cursor: Some(hidden),
            }),
        )
        .await
        .unwrap();
        assert_eq!(earlier.len(), 1);
        assert_eq!(earlier[0].id, first);
        let _ = conceal("mod", hidden).await.unwrap();
        let _ = conceal("mod", hidden).await.unwrap();
        sqlx::query("UPDATE post_revisions SET hidden_by=NULL")
            .execute(db)
            .await
            .unwrap();
        assert!(
            history(&state, id, "writer")
                .await
                .iter()
                .all(|r| r.id != hidden)
        );
        assert!(revert("writer", hidden).await.is_err());
        assert!(history(&state, id, "mod").await[1].hidden);
        let logs = sqlx::query("SELECT details FROM audit_log WHERE action='message.post_revision_hide' AND target_id=$1")
            .bind(id).fetch_all(db).await.unwrap();
        assert_eq!(logs.len(), 1);
        let details: String = logs[0].get(0);
        assert!(!details.contains("Reader version"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&details).unwrap()["revision_id"],
            hidden
        );

        sqlx::query("UPDATE forum_posts SET locked_at=102 WHERE message_id=$1")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        assert!(contribute(id, "Locked", "First version").await.is_err());
        assert!(!patch("writer", json!({"wiki":false})).await.unwrap().wiki);
        assert!(revert("mod", first).await.is_ok());
        sqlx::query("UPDATE members SET joined_at=200 WHERE server='rchat' AND username='reader'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO channel_perms(channel_id,subject,can_view,can_send,can_read_history)
            SELECT channel_id,'u:reader',1,1,0 FROM forum_posts WHERE message_id=$1",
        )
        .bind(id)
        .execute(db)
        .await
        .unwrap();
        assert!(
            list(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("reader", false))),
                Path(id),
                HeaderMap::new(),
                Query(RevisionQuery { cursor: None }),
            )
            .await
            .is_err()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn ordinary_edits_keep_the_latest_fifty_and_seal_snapshots() {
    for (state, temp) in each_db_keyed("wiki_sealed").await {
        let db = &state.db;
        let (id, _) = setup(db).await;
        seal::make_ready(&state).await.unwrap();
        sqlx::query("UPDATE servers SET seal=1 WHERE name='rchat'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE forum_posts SET wiki=1 WHERE message_id=$1")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        for i in 0..WIKI_REVISIONS_MAX {
            sqlx::query("INSERT INTO post_revisions(message_id,editor,content,created_at) VALUES($1,'writer','Earlier',$2)")
                .bind(id).bind(i).execute(db).await.unwrap();
        }
        let _ = messages::edit_message(
            State(state.clone()),
            Path(id),
            Authed(mem_user("writer", false)),
            Json(serde_json::from_value(json!({"content":"Second version"})).unwrap()),
        )
        .await
        .unwrap();
        let rows = history(&state, id, "reader").await;
        assert_eq!(rows.len(), WIKI_REVISIONS_MAX as usize);
        assert_eq!(rows.last().unwrap().created_at, 1);
        assert_eq!(rows[0].content, "First version");
        assert_eq!(rows[0].title.as_deref(), Some("First title"));
        let row = sqlx::query("SELECT r.title,r.content,s.sealed FROM post_revisions r JOIN post_revision_seals s ON r.id=s.revision_id WHERE r.id=$1")
            .bind(rows[0].id).fetch_one(db).await.unwrap();
        assert!(row.get::<Option<String>, _>(0).is_none());
        assert_eq!(row.get::<String, _>(1), "");
        assert!(!row.get::<Vec<u8>, _>(2).is_empty());
        sqlx::query("DELETE FROM messages WHERE id=$1")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM post_revision_seals")
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        temp.done(state).await;
    }
}
