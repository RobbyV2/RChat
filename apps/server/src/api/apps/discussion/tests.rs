use super::*;
use crate::api::access::perms::Perm;
use crate::api::test_util::{add_member, each_db_one_connection};
use crate::db::{NewUser, get_user};
use serde_json::json;

fn definition(rule: Option<&str>, see: &str) -> Value {
    let mut collection = json!({
        "name":"notes","see":see,
        "fields":[{"name":"title","type":"text"},{"name":"secret","type":"text"}],
        "see_fields":[{"fields":["secret"],"rule":"author == me"}],
    });
    if let Some(rule) = rule {
        collection["thread"] = json!({"reply":rule});
    }
    json!({"collections":[collection]})
}

async fn setup(state: &AppState) -> (i64, User, User) {
    for (name, bits) in [("alice", Perm::ManageApps as i64), ("bob", 0)] {
        NewUser::plain(name).add(&state.db).await;
        add_member(&state.db, "rchat", name, i64::from(bits != 0), bits, 1).await;
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO installed_apps(server,app_key,definition,created_at)
         VALUES('rchat','notes',$1,1) RETURNING id",
    )
    .bind(definition(Some("true"), "true").to_string())
    .fetch_one(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
         VALUES ($1,'one','notes','alice',1,1,1,$2)",
    )
    .bind(id)
    .bind(json!({"title":"A note","secret":"private"}).to_string())
    .execute(&state.db)
    .await
    .unwrap();
    (
        id,
        get_user(&state.db, "alice").await.unwrap().unwrap(),
        get_user(&state.db, "bob").await.unwrap().unwrap(),
    )
}

async fn change(state: &AppState, id: i64, rule: Option<&str>, see: &str) {
    sqlx::query("UPDATE installed_apps SET definition=$1,revision=revision+1 WHERE id=$2")
        .bind(definition(rule, see).to_string())
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
}

fn missing<T>(result: Result<T, ApiError>) {
    let error = result.err().expect("uniform denial");
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert_eq!(error.error(), not_found().error());
    assert!(error.reason().is_none());
}

#[test]
fn cursors_are_private_and_expire() {
    let app = App {
        id: 1,
        revision: 1,
        ..Default::default()
    };
    let mut actor = Actor {
        now: 10,
        pepper: b"test".to_vec(),
        ..Default::default()
    };
    let list = page::List::new("app-marks-v1", &app, &actor, 7, "read");
    let cursor = list.next(99);
    assert_eq!(list.before(Some(&cursor)).unwrap(), 99);
    let replies = page::List::new("app-replies-v1", &app, &actor, 7, "read");
    assert!(replies.before(Some(&cursor)).is_err());
    let other = App {
        id: 2,
        revision: 1,
        ..Default::default()
    };
    assert!(
        page::List::new("app-marks-v1", &other, &actor, 7, "read")
            .before(Some(&cursor))
            .is_err()
    );
    for (uid, kind) in [(7, "star"), (8, "read")] {
        assert!(
            page::List::new("app-marks-v1", &app, &actor, uid, kind)
                .before(Some(&cursor))
                .is_err()
        );
    }
    actor.now += 3_600_000;
    assert!(
        page::List::new("app-marks-v1", &app, &actor, 7, "read")
            .before(Some(&cursor))
            .is_err()
    );
}

#[tokio::test]
async fn pages_resume_without_skipping_the_extra_row_or_crossing_accounts() {
    for (state, temp) in each_db_one_connection("app_discussion_pages").await {
        let (app, alice, bob) = setup(&state).await;
        let mut tx = state.db.begin().await.unwrap();
        for n in 1..=51_i64 {
            let rec = format!("note{n}");
            sqlx::query("INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data) VALUES($1,$2,'notes','alice',1,1,1,'{}')")
                .bind(app).bind(&rec).execute(&mut *tx).await.unwrap();
            sqlx::query(
                "INSERT INTO app_marks(app,rec,uid,username,kind) VALUES($1,$2,$3,'bob','star')",
            )
            .bind(app)
            .bind(&rec)
            .bind(bob.uid)
            .execute(&mut *tx)
            .await
            .unwrap();
            sqlx::query("INSERT INTO app_replies(app,rec,id,author_uid,body,created_at) VALUES($1,'one',$2,$3,'A reply',1)")
                .bind(app).bind(n).bind(bob.uid).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let marked = |who: &User, cursor| {
            app_marks(
                State(state.clone()),
                Authed(who.clone()),
                Path((app, "star".into())),
                Query(DiscussionQuery { cursor }),
            )
        };
        let replies = |who: &User, cursor| {
            app_replies(
                State(state.clone()),
                Authed(who.clone()),
                Path((app, "one".into())),
                Query(DiscussionQuery { cursor }),
            )
        };
        let first = marked(&bob, None).await.unwrap().0;
        assert!(first.more);
        assert_eq!(first.records.len(), 50);
        assert_eq!(first.records[0].id, "note51");
        assert!(marked(&alice, first.cursor.clone()).await.is_err());
        assert!(replies(&bob, first.cursor.clone()).await.is_err());
        let last = marked(&bob, first.cursor).await.unwrap().0;
        assert_eq!(last.records.len(), 1);
        assert_eq!(last.records[0].id, "note1");
        assert!(!last.more && last.cursor.is_none());
        let first = replies(&bob, None).await.unwrap().0;
        assert!(first.more);
        assert_eq!(first.replies.len(), 50);
        assert_eq!(first.replies[0].id, 51);
        assert!(replies(&alice, first.cursor.clone()).await.is_err());
        let last = replies(&bob, first.cursor).await.unwrap().0;
        assert_eq!(last.replies.len(), 1);
        assert_eq!(last.replies[0].id, 1);
        assert!(!last.more && last.cursor.is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn marks_are_idempotent_private_and_reprojected_even_without_a_thread() {
    for (state, temp) in each_db_one_connection("app_private_marks").await {
        let (app, alice, bob) = setup(&state).await;
        change(&state, app, None, "true").await;
        let marks = |member: &User, kind: &str| {
            app_marks(
                State(state.clone()),
                Authed(member.clone()),
                Path((app, kind.to_owned())),
                Query(DiscussionQuery::default()),
            )
        };
        let mark = |kind: &str| {
            app_mark(
                State(state.clone()),
                Authed(bob.clone()),
                Path((app, "one".into(), kind.to_owned())),
            )
        };
        let unmark = || {
            app_unmark(
                State(state.clone()),
                Authed(bob.clone()),
                Path((app, "one".into(), "read".into())),
            )
        };
        missing(replies::thread(&state, &bob, app, "one").await);
        for kind in ["star", "star", "read"] {
            let _ = mark(kind).await.unwrap();
        }
        assert!(mark("react:x").await.is_err());
        assert!(marks(&alice, "star").await.unwrap().records.is_empty());
        let stars = marks(&bob, "star").await.unwrap();
        assert_eq!(stars.records.len(), 1);
        assert!(stars.records[0].values.get("secret").is_none());
        assert!(!stars.more && stars.cursor.is_none());
        assert_eq!(marks(&bob, "read").await.unwrap().records.len(), 1);
        for _ in 0..2 {
            let _ = unmark().await.unwrap();
        }
        assert!(marks(&bob, "read").await.unwrap().records.is_empty());
        change(&state, app, Some("true"), "author == me").await;
        assert!(marks(&bob, "star").await.unwrap().records.is_empty());
        missing(mark("star").await);
        missing(unmark().await);
        sqlx::query("DELETE FROM app_records WHERE app=$1")
            .bind(app)
            .execute(&state.db)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_marks WHERE app=$1")
            .bind(app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(left, 0);
        sqlx::query("DELETE FROM members WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        missing(marks(&bob, "star").await);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn replies_follow_the_record_rule_account_and_version_on_every_write() {
    for (state, temp) in each_db_one_connection("app_reply_rights").await {
        let (app, alice, bob) = setup(&state).await;
        let post = |member: &User, body: &str| {
            app_reply(
                State(state.clone()),
                Authed(member.clone()),
                Path((app, "one".into())),
                Json(NewAppReply {
                    body: body.to_owned(),
                }),
            )
        };
        let list = || {
            app_replies(
                State(state.clone()),
                Authed(alice.clone()),
                Path((app, "one".into())),
                Query(DiscussionQuery::default()),
            )
        };
        for bad in [
            " \n ",
            "nul\0byte",
            &"x".repeat(state.limits.message_max_chars + 1),
        ] {
            assert_eq!(
                post(&bob, bad).await.unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }
        crate::api::test_util::profanity_on(&state.db).await;
        assert_eq!(
            post(&bob, "well fuck").await.unwrap_err().error(),
            "Content blocked by profanity filter"
        );
        let reply = post(&bob, "First").await.unwrap().0;
        assert_eq!(reply.author, "bob");
        assert_eq!(reply.version, 1);
        let edit = |member: &User, version| {
            app_edit_reply(
                State(state.clone()),
                Authed(member.clone()),
                Path((app, "one".into(), reply.id)),
                Json(EditAppReply {
                    version,
                    body: "Second".into(),
                }),
            )
        };
        let remove = |member: &User, version| {
            app_delete_reply(
                State(state.clone()),
                Authed(member.clone()),
                Path((app, "one".into(), reply.id)),
                Query(DeleteAppReply { version }),
            )
        };
        missing(edit(&alice, 1).await);
        missing(remove(&alice, 1).await);
        let changed = edit(&bob, 1).await.unwrap().0;
        assert_eq!((changed.id, changed.version), (reply.id, 2));
        assert_eq!(changed.created_at, reply.created_at);
        assert_eq!(
            edit(&bob, 1).await.unwrap_err().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            remove(&bob, 1).await.err().unwrap().status(),
            StatusCode::CONFLICT
        );
        assert_eq!(list().await.unwrap().replies[0].body, "Second");
        for rule in ["false", "author == me", "me.admin"] {
            change(&state, app, Some(rule), "true").await;
            assert_eq!(
                post(&bob, "No").await.unwrap_err().status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                edit(&bob, 2).await.unwrap_err().status(),
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                remove(&bob, 2).await.err().unwrap().status(),
                StatusCode::FORBIDDEN
            );
            assert!(!list().await.unwrap().replies.is_empty());
            if rule != "false" {
                let _ = post(&alice, "Allowed").await.unwrap();
            }
        }
        change(&state, app, Some("true"), "author == me").await;
        missing(post(&bob, "").await);
        missing(edit(&bob, 1).await);
        missing(remove(&bob, 2).await);
        missing(replies::thread(&state, &bob, app, "one").await);
        missing(replies::thread(&state, &bob, app, "missing").await);
        change(&state, app, Some("true"), "true").await;
        let _ = remove(&bob, 2).await.unwrap();
        missing(edit(&bob, 2).await);
        let _ = post(&bob, "Still here").await.unwrap();
        sqlx::query("UPDATE users SET password_hash='!purging' WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(list().await.unwrap().replies[0].author, "");
        sqlx::query("DELETE FROM app_records WHERE app=$1")
            .bind(app)
            .execute(&state.db)
            .await
            .unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_replies WHERE app=$1")
            .bind(app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(left, 0);
        temp.done(state).await;
    }
}
