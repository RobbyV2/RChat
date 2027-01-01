//! Exercise real transactions and the last checks before transport. No
//! discovery, signing or network endpoint is needed to inspect a delivery.
use super::*;
use crate::{
    api::{Settings, SettingsExt, test_util::each_db},
    clock::Clock,
    instance::Instance,
};

const BASE: &str = "https://home.example";
const NOW: i64 = 1_750_000_000;

async fn setup(state: AppState) -> (AppState, i64, RemoteActor) {
    let state = state
        .with_instance(Instance::ephemeral_at(BASE))
        .with_clock(Clock::fixed(NOW));
    db::NewUser::plain("alice").hash("x").add(&state.db).await;
    for (key, value) in [
        ("activitypub", "1"),
        ("profile_posts", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("guests_enabled", "1"),
        ("post_follows", "1"),
        ("fed_allowlist", "0"),
    ] {
        sqlx::query(
            "INSERT INTO settings(key,value) VALUES($1,$2)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&state.db)
        .await
        .unwrap();
    }
    Settings::forget(&state.db);
    let uid: i64 = sqlx::query_scalar(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
         SELECT username,uid,$1,0 FROM users WHERE username='alice' RETURNING uid",
    )
    .bind(
        json!({"activitypub":true,"activitypub_publish":true,"activitypub_receive":true})
            .to_string(),
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    let peer = RemoteActor {
        id: "https://peer.example/users/bob".into(),
        host: "peer.example".into(),
        username: "bob".into(),
        name: "Bob".into(),
        inbox: "https://peer.example/inbox".into(),
        key_id: "https://peer.example/users/bob#main-key".into(),
        public_key: String::new(),
    };
    sqlx::query(
        "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(&peer.id)
    .bind(&peer.host)
    .bind(&peer.username)
    .bind(&peer.name)
    .bind(&peer.inbox)
    .bind(&peer.key_id)
    .bind(&peer.public_key)
    .bind(NOW)
    .execute(&state.db)
    .await
    .unwrap();
    (state, uid, peer)
}

async fn queued(db: &Db) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM ap_deliveries")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn followed_post(db: &Db, uid: i64) -> i64 {
    let post: i64 = sqlx::query_scalar(
        "INSERT INTO profile_posts(author,author_uid,body,audience,created_at)
         VALUES('alice',$1,'original','public',$2) RETURNING id",
    )
    .bind(uid)
    .bind(NOW)
    .fetch_one(db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
         SELECT $1,id,'in','accepted',id || '/follow',0 FROM ap_actors",
    )
    .bind(uid)
    .execute(db)
    .await
    .unwrap();
    post
}

async fn publish_post(db: &Db, post: i64) {
    let mut tx = db::begin_write(db).await.unwrap();
    sqlx::query("INSERT INTO profile_post_publications(post_id,activitypub) VALUES($1,1)")
        .bind(post)
        .execute(&mut *tx)
        .await
        .unwrap();
    changed(&mut tx, "alice", post, "create", NOW)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn edit_post(state: &AppState, post: i64, text: &str) {
    state.clock.advance(1);
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await.unwrap();
    sqlx::query("UPDATE profile_posts SET body=$1,edited_at=$2 WHERE id=$3")
        .bind(text)
        .bind(now)
        .bind(post)
        .execute(&mut *tx)
        .await
        .unwrap();
    changed(&mut tx, "alice", post, "update", now)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn prepared(state: &AppState, job: &Job) -> Value {
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower::ServiceExt;

    let (_, body) = job.prepare(state).await.unwrap().unwrap();
    let sent: Value = serde_json::from_slice(&body).unwrap();
    let path = sent["id"].as_str().unwrap().strip_prefix(BASE).unwrap();
    let response = routes()
        .with_state(state.clone())
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), MAX_PAYLOAD).await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), sent);
    sent
}

#[tokio::test]
async fn edits_reach_each_follower_as_one_current_create_or_update() {
    for (state, temp) in each_db("ap_pending_create").await {
        let (state, uid, bob) = setup(state).await;
        let db = &state.db;
        let carol = "https://peer.example/users/carol";
        sqlx::query(
            "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
             SELECT $1,host,'carol','Carol',inbox,$2,public_key,fetched_at FROM ap_actors WHERE id=$3",
        )
        .bind(carol)
        .bind(format!("{carol}#main-key"))
        .bind(&bob.id)
        .execute(db)
        .await
        .unwrap();
        let post = followed_post(db, uid).await;
        publish_post(db, post).await;
        edit_post(&state, post, "first edit").await;
        assert_eq!(queued(db).await, 2);
        let now = state.clock.unix();
        let first = claim(db, now).await.unwrap().pop().unwrap();
        assert_eq!(first.remote, bob.id);
        let sent = prepared(&state, &first).await;
        assert_eq!(sent["type"], "Create");
        assert_eq!(sent["object"]["content"], "<p>first edit</p>");
        settle(db, &first, Outcome::Delivered, now).await.unwrap();

        edit_post(&state, post, "second edit").await;
        edit_post(&state, post, "latest").await;
        assert_eq!(queued(db).await, 2);
        let now = state.clock.unix();
        let update = claim(db, now).await.unwrap().pop().unwrap();
        assert_eq!(update.remote, bob.id);
        let edited = prepared(&state, &update).await;
        assert_eq!(edited["type"], "Update");
        assert_eq!(edited["object"]["id"], sent["object"]["id"]);
        assert_eq!(edited["object"]["content"], "<p>latest</p>");
        settle(db, &update, Outcome::Delivered, now).await.unwrap();
        let create = claim(db, now).await.unwrap().pop().unwrap();
        assert_eq!(create.remote, carol);
        let initial = prepared(&state, &create).await;
        assert_eq!(initial["type"], "Create");
        assert_ne!(initial["id"], edited["id"]);
        assert_eq!(initial["object"], edited["object"]);
        settle(db, &create, Outcome::Delivered, now).await.unwrap();
        assert_eq!(queued(db).await, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_pending_create_is_bound_to_the_original_follow() {
    for (state, temp) in each_db("ap_pending_follow").await {
        let (state, uid, _) = setup(state).await;
        let db = &state.db;
        let post = followed_post(db, uid).await;
        publish_post(db, post).await;
        sqlx::query("UPDATE ap_follows SET activity='replacement'")
            .execute(db)
            .await
            .unwrap();
        edit_post(&state, post, "edit").await;
        assert_eq!(queued(db).await, 1);
        let job = claim(db, state.clock.unix()).await.unwrap().pop().unwrap();
        assert_eq!(job.kind, "Update");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn withdrawal_replaces_an_edited_post_waiting_for_first_delivery() {
    for (state, temp) in each_db("ap_pending_withdrawal").await {
        let (state, uid, _) = setup(state).await;
        let db = &state.db;
        let post = followed_post(db, uid).await;
        publish_post(db, post).await;
        edit_post(&state, post, "edit").await;
        let now = state.clock.unix();
        let mut tx = db::begin_write(db).await.unwrap();
        changed(&mut tx, "alice", post, "delete", now)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(queued(db).await, 1);
        let delete = claim(db, now).await.unwrap().pop().unwrap();
        let sent = prepared(&state, &delete).await;
        assert_eq!(sent["type"], "Delete");
        assert_eq!(sent["object"]["type"], "Tombstone");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn consent_is_transactional_and_only_current_revisions_can_leave() {
    for (state, temp) in each_db("ap_publication_consent").await {
        let (state, uid, peer) = setup(state).await;
        let db = &state.db;
        let post = followed_post(db, uid).await;
        let mut tx = db::begin_write(db).await.unwrap();
        changed(&mut tx, "alice", post, "create", NOW)
            .await
            .unwrap();
        sqlx::query("INSERT INTO profile_post_publications(post_id,activitypub) VALUES($1,1)")
            .bind(post)
            .execute(&mut *tx)
            .await
            .unwrap();
        // An edit cannot enroll an older publication, even with a later grant.
        changed(&mut tx, "alice", post, "update", NOW)
            .await
            .unwrap();
        assert!(
            sqlx::query("SELECT 1 FROM ap_publications")
                .fetch_optional(&mut *tx)
                .await
                .unwrap()
                .is_none()
        );
        changed(&mut tx, "alice", post, "create", NOW)
            .await
            .unwrap();
        assert!(
            sqlx::query("SELECT 1 FROM ap_deliveries WHERE payload IS NULL AND kind='Create'")
                .fetch_optional(&mut *tx)
                .await
                .unwrap()
                .is_some()
        );
        tx.rollback().await.unwrap();
        assert_eq!(queued(db).await, 0);
        publish_post(db, post).await;
        let create = claim(db, NOW).await.unwrap().pop().unwrap();
        assert_eq!(create.activity.len(), 32);
        assert!(create.payload.is_none());
        let (_, body) = create.prepare(&state).await.unwrap().unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["object"]["content"], "<p>original</p>");
        assert_eq!(
            sent["id"],
            format!("{}/activities/{}", actor(BASE, "alice"), create.activity)
        );
        let mut tx = db::begin_write(db).await.unwrap();
        sqlx::query("UPDATE profile_posts SET body='edited',edited_at=$1 WHERE id=$2")
            .bind(NOW)
            .bind(post)
            .execute(&mut *tx)
            .await
            .unwrap();
        changed(&mut tx, "alice", post, "update", NOW)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(create.prepare(&state).await.unwrap().is_none());
        settle(db, &create, Outcome::Cancelled, NOW).await.unwrap();
        let update = claim(db, NOW).await.unwrap().pop().unwrap();
        assert_ne!(create.activity, update.activity);
        let (_, body) = update.prepare(&state).await.unwrap().unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["type"], "Update");
        assert_eq!(sent["object"]["content"], "<p>edited</p>");
        sqlx::query("UPDATE profile_post_publications SET activitypub=0")
            .execute(db)
            .await
            .unwrap();
        assert!(update.authorized(&state).await.unwrap().is_none());
        sqlx::query("UPDATE profile_post_publications SET activitypub=1")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE ap_follows SET activity='replacement'")
            .execute(db)
            .await
            .unwrap();
        assert!(update.prepare(&state).await.unwrap().is_none());
        settle(db, &update, Outcome::Cancelled, NOW).await.unwrap();
        let mut tx = db::begin_write(db).await.unwrap();
        sqlx::query("DELETE FROM profile_posts WHERE id=$1")
            .bind(post)
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("DELETE FROM social_preferences")
            .execute(&mut *tx)
            .await
            .unwrap();
        changed(&mut tx, "alice", post, "delete", NOW)
            .await
            .unwrap();
        changed(&mut tx, "alice", post, "delete", NOW)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(queued(db).await, 1);
        let delete = claim(db, NOW).await.unwrap().pop().unwrap();
        let (_, body) = delete.prepare(&state).await.unwrap().unwrap();
        let sent: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(sent["type"], "Delete");
        assert_eq!(sent["object"]["type"], "Tombstone");
        assert_eq!(sent["object"]["id"], object(BASE, post));
        assert!(sent["object"].get("content").is_none());
        sqlx::query(
            "INSERT INTO ap_moderation(local_uid,remote,kind,created_at) VALUES($1,$2,'block',$3)",
        )
        .bind(uid)
        .bind(&peer.id)
        .bind(NOW)
        .execute(db)
        .await
        .unwrap();
        assert!(delete.authorized(&state).await.unwrap().is_none());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn leased_follow_is_bound_to_the_request_and_cannot_be_settled_twice() {
    for (state, temp) in each_db("ap_delivery_leases").await {
        let (state, uid, peer) = setup(state).await;
        let db = &state.db;
        let original = fresh_id(BASE, "alice").unwrap();
        let follow = json!({"type":"Follow","id":original,"actor":actor(BASE,"alice"),"object":peer.id,"to":[peer.id]});
        let mut tx = db::begin_write(db).await.unwrap();
        sqlx::query(
            "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
            VALUES($1,$2,'out','pending',$3,$4)",
        )
        .bind(uid)
        .bind(&peer.id)
        .bind(&original)
        .bind(NOW)
        .execute(&mut *tx)
        .await
        .unwrap();
        for _ in 0..2 {
            enqueue(&mut tx, "alice", &peer, &follow, NOW)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        assert_eq!(queued(db).await, 1);
        let old = claim(db, NOW).await.unwrap().pop().unwrap();
        assert!(old.prepare(&state).await.unwrap().is_some());
        assert!(claim(db, NOW + LEASE - 1).await.unwrap().is_empty());
        state.clock.advance(LEASE);
        let now = state.clock.unix();
        let job = claim(db, now).await.unwrap().pop().unwrap();
        assert_ne!(old.lease, job.lease);
        assert_eq!(old.activity, job.activity);
        settle(db, &old, Outcome::Delivered, now).await.unwrap();
        assert!(old.prepare(&state).await.unwrap().is_none());
        assert!(job.prepare(&state).await.unwrap().is_some());
        settle(db, &job, status(429), now).await.unwrap();
        assert!(claim(db, now + 59).await.unwrap().is_empty());
        state.clock.advance(60);
        let job = claim(db, state.clock.unix()).await.unwrap().pop().unwrap();
        sqlx::query("UPDATE ap_follows SET activity='another'")
            .execute(db)
            .await
            .unwrap();
        assert!(job.prepare(&state).await.unwrap().is_none());
        settle(db, &job, Outcome::Cancelled, state.clock.unix())
            .await
            .unwrap();
        assert_eq!(queued(db).await, 0);
        temp.done(state).await;
    }
}

#[test]
fn only_success_statuses_acknowledge_delivery() {
    assert_eq!(status(202), Outcome::Delivered);
    for code in [302, 401, 403, 404, 410] {
        assert_eq!(status(code), Outcome::Refused);
    }
    for code in [408, 425, 429, 500, 503] {
        assert_eq!(status(code), Outcome::Retry);
    }
}
