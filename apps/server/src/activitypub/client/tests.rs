use super::*;

#[test]
fn activitypub_client_rejects_implicit_publication_and_untrusted_fields() {
    assert!(
        serde_json::from_value::<ApReply>(json!({"post":"https://peer.example/1","body":"draft"}))
            .is_err()
    );
    assert!(serde_json::from_value::<ApReaction>(json!({"post":"https://peer.example/1","kind":"like","active":true,"inbox":"https://other.example/"})).is_err());
    assert!(actions::text(" \t\n ", "body").is_err());
    assert!(actions::text(&"x".repeat(501), "body").is_err());
    assert_eq!(
        actions::text(" plain\ntext ", "body").unwrap(),
        "plain\ntext"
    );
}

use crate::{
    api::{
        Settings, SettingsExt,
        test_util::{
            done,
            identity::{call, ok_body},
            temp_state,
        },
    },
    instance::Instance,
};

const AUTHOR: &str = "https://peer.example/users/author";
const BOOSTER: &str = "https://peer.example/users/booster";
const POST: &str = "https://peer.example/notes/1";

async fn setup(tag: &str) -> (AppState, std::path::PathBuf, User, Router) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_instance(Instance::ephemeral_at("https://home.example"));
    for (key, value) in [
        ("guests_enabled", "1"),
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("activitypub", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("profile_posts", "1"),
        ("fed_allowlist", "0"),
    ] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(value).execute(&state.db).await.unwrap();
    }
    Settings::forget(&state.db);
    for name in ["alice", "bob"] {
        db::NewUser::plain(name).hash("x").add(&state.db).await;
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,$2,$3)")
            .bind(db::secret_key(name))
            .bind(name)
            .bind(state.clock.unix())
            .execute(&state.db)
            .await
            .unwrap();
    }
    let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    let consent = json!({"activitypub":true,"activitypub_receive":true,"activitypub_publish":true})
        .to_string();
    sqlx::query("INSERT INTO social_preferences(username,uid,preferences,updated_at) SELECT username,uid,$1,1 FROM users")
        .bind(consent).execute(&state.db).await.unwrap();
    for (id, name) in [(AUTHOR, "author"), (BOOSTER, "booster")] {
        sqlx::query(
            "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
            VALUES($1,'peer.example',$2,$2,'https://peer.example/inbox',$3,'public',1)",
        )
        .bind(id)
        .bind(name)
        .bind(format!("{id}#main-key"))
        .execute(&state.db)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO ap_posts(id,actor,body,url,published_at,updated_at) VALUES($1,$2,'Visible',$1,2,2)")
        .bind(POST).bind(AUTHOR).execute(&state.db).await.unwrap();
    let app = Router::new()
        .nest("/api/v1", routes())
        .with_state(state.clone());
    (state, path, alice, app)
}

async fn queued(state: &AppState, kind: &str) -> Value {
    let bytes: Vec<u8> = sqlx::query_scalar(
        "SELECT payload FROM ap_deliveries WHERE kind=$1 ORDER BY id DESC LIMIT 1",
    )
    .bind(kind)
    .fetch_one(&state.db)
    .await
    .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test]
async fn activitypub_client_scopes_follows_feed_and_blocks_to_current_account() {
    let (state, path, alice, app) = setup("ap_client_visibility").await;
    let feed = "/activitypub/feed";
    assert_eq!(
        call(&app, "GET", feed, "", Value::Null).await.0,
        StatusCode::UNAUTHORIZED
    );
    let follow = json!({"actor":BOOSTER,"follow":true});
    for _ in 0..2 {
        let account = ok_body(&app, "POST", "/activitypub/follow", "alice", follow.clone()).await;
        assert_eq!(account["following"], "pending");
        assert!(account.get("inbox").is_none());
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM ap_deliveries WHERE kind='Follow'")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(count, 1);
    assert_eq!(queued(&state, "Follow").await["object"], BOOSTER);
    sqlx::query(
        "INSERT INTO ap_feed(local_uid,post,actor,activity,kind,received_at)
        VALUES($1,$2,$3,'boost','Announce',8)",
    )
    .bind(alice.uid)
    .bind(POST)
    .bind(BOOSTER)
    .execute(&state.db)
    .await
    .unwrap();
    assert_eq!(
        ok_body(&app, "GET", feed, "alice", Value::Null).await["posts"],
        json!([])
    );
    sqlx::query("UPDATE ap_follows SET state='accepted'")
        .execute(&state.db)
        .await
        .unwrap();
    let response = ok_body(&app, "GET", feed, "alice", Value::Null).await;
    assert_eq!(response["posts"][0]["author"]["id"], AUTHOR);
    assert_eq!(response["posts"][0]["announced_by"]["id"], BOOSTER);
    assert_eq!(
        ok_body(&app, "GET", feed, "bob", Value::Null).await["posts"],
        json!([])
    );
    assert!(reportable(&state, &alice, AUTHOR, Some(POST)).await.is_ok());
    assert!(
        reportable(&state, &alice, BOOSTER, Some(POST))
            .await
            .is_err()
    );
    let mut stale = alice.clone();
    stale.uid += 100;
    assert!(writer(&state, &stale, Need::Manage).await.is_err());
    for (kind, who) in [("mute", AUTHOR), ("block", BOOSTER)] {
        for active in [true, false] {
            ok_body(
                &app,
                "POST",
                "/activitypub/moderate",
                "alice",
                json!({"kind":kind,"actor":who,"active":active}),
            )
            .await;
            let hidden = active || kind == "block";
            assert_eq!(
                reportable(&state, &alice, AUTHOR, Some(POST))
                    .await
                    .is_err(),
                hidden
            );
        }
    }
    assert!(
        sqlx::query("SELECT 1 FROM ap_deliveries")
            .fetch_optional(&state.db)
            .await
            .unwrap()
            .is_none()
    );
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn activitypub_client_undo_survives_revocation_and_never_crosses_accounts() {
    let (state, path, alice, app) = setup("ap_client_revoke").await;
    let op = |name: &str| format!("/activitypub/{name}");
    ok_body(
        &app,
        "POST",
        &op("follow"),
        "alice",
        json!({"actor":AUTHOR,"follow":true}),
    )
    .await;
    sqlx::query("UPDATE ap_follows SET state='accepted'")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ap_feed(local_uid,post,actor,activity,kind,received_at)
        VALUES($1,$2,$3,'create','Create',3)",
    )
    .bind(alice.uid)
    .bind(POST)
    .bind(AUTHOR)
    .execute(&state.db)
    .await
    .unwrap();
    let like = |active: bool| json!({"post":POST,"kind":"like","active":active});
    assert_eq!(
        call(&app, "POST", &op("reaction"), "bob", like(true))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    for _ in 0..2 {
        ok_body(&app, "POST", &op("reaction"), "alice", like(true)).await;
    }
    let original = queued(&state, "Like").await;
    ok_body(
        &app,
        "POST",
        &op("reply"),
        "alice",
        json!({"post":POST,"body":"<tag> & hi","publish":true}),
    )
    .await;
    let reply = queued(&state, "Create").await;
    assert_eq!(reply["object"]["content"], "<p>&lt;tag&gt; &amp; hi</p>");
    assert_eq!(reply["object"]["inReplyTo"], POST);
    assert_eq!(reply["object"]["to"], json!([PUBLIC]));
    sqlx::query("UPDATE settings SET value='0' WHERE key='activitypub'")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("UPDATE ap_posts SET deleted_at=4")
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        call(&app, "GET", &op("feed"), "alice", Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    let removal = json!({"id":reply["object"]["id"]});
    ok_body(&app, "POST", &op("remove_reply"), "bob", removal.clone()).await;
    assert_eq!(
        ok_body(&app, "GET", &op("interactions"), "alice", Value::Null).await["interactions"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    ok_body(&app, "POST", &op("remove_reply"), "alice", removal.clone()).await;
    assert_eq!(
        queued(&state, "Delete").await["object"]["id"],
        removal["id"]
    );
    ok_body(&app, "POST", &op("reaction"), "alice", like(false)).await;
    assert_eq!(queued(&state, "Undo").await["object"], original);
    ok_body(
        &app,
        "POST",
        &op("follow"),
        "alice",
        json!({"actor":AUTHOR,"follow":false}),
    )
    .await;
    assert_eq!(queued(&state, "Undo").await["object"]["type"], "Follow");
    assert_eq!(
        ok_body(&app, "GET", &op("interactions"), "alice", Value::Null).await["interactions"],
        json!([])
    );
    drop(app);
    done(state, path).await;
}
