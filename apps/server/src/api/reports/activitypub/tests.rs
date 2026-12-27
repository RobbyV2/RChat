use super::*;
use crate::{
    api::test_util::{done, temp_state},
    db,
};
use axum::http::StatusCode;

const AUTHOR: &str = "https://writer.example/social/zoe";
const BOOSTER: &str = "https://reader.example/users/max";
const POST: &str = "https://writer.example/objects/1";

async fn setup(db: &Db) -> User {
    db::NewUser::plain("reader").add(db).await;
    let reader = db::get_user(db, "reader").await.unwrap().unwrap();
    for (id, host, username) in [
        (AUTHOR, "writer.example", "zoe"),
        (BOOSTER, "reader.example", "max"),
    ] {
        sqlx::query(
            "INSERT INTO ap_actors(id,host,username,name,inbox,key_id,public_key,fetched_at)
            VALUES($1,$2,$3,$3,'inbox','key','public',1)",
        )
        .bind(id)
        .bind(host)
        .bind(username)
        .execute(db)
        .await
        .unwrap();
    }
    sqlx::query("INSERT INTO ap_posts(id,actor,body,url,published_at,updated_at) VALUES($1,$2,'Original post',$1,10,11)")
        .bind(POST).bind(AUTHOR).execute(db).await.unwrap();
    sqlx::query("INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at) VALUES($1,$2,'out','accepted','follow',1)")
        .bind(reader.uid).bind(BOOSTER).execute(db).await.unwrap();
    sqlx::query("INSERT INTO ap_feed(local_uid,post,actor,activity,kind,received_at) VALUES($1,$2,$3,'boost','Announce',12)")
        .bind(reader.uid).bind(POST).bind(BOOSTER).execute(db).await.unwrap();
    reader
}

#[tokio::test]
async fn a_visible_boost_is_attributed_to_its_original_author() {
    let (state, path) = temp_state("ap_evidence").await;
    let db = &state.db;
    let reader = setup(db).await;
    let actor = evidence(db, &reader, AUTHOR, None).await.unwrap();
    assert_eq!(actor.target_kind, "user");
    let placed = evidence(db, &reader, AUTHOR, Some(POST)).await.unwrap();
    assert_eq!(actor.target_key, placed.target_key);
    assert!(placed.target_user.is_none() && placed.message_id.is_none() && placed.source.is_none());
    let msg = placed.snapshot.message.unwrap();
    assert_eq!(
        msg.author.unwrap().username.as_deref(),
        Some("@zoe@writer.example")
    );
    assert_eq!(msg.content, format!("ActivityPub {POST}\nOriginal post"));
    assert_eq!(msg.edited_at, Some(11));
    assert!(evidence(db, &reader, BOOSTER, Some(POST)).await.is_err());
    db::NewUser::plain("other").add(db).await;
    let mut other = db::get_user(db, "other").await.unwrap().unwrap();
    assert!(evidence(db, &other, AUTHOR, Some(POST)).await.is_err());
    other.username = reader.username.clone();
    assert!(evidence(db, &other, AUTHOR, Some(POST)).await.is_err());
    for remote in [AUTHOR, BOOSTER] {
        sqlx::query(
            "INSERT INTO ap_moderation(local_uid,remote,kind,created_at) VALUES($1,$2,'mute',1)",
        )
        .bind(reader.uid)
        .bind(remote)
        .execute(db)
        .await
        .unwrap();
        assert!(evidence(db, &reader, AUTHOR, Some(POST)).await.is_err());
        sqlx::query("DELETE FROM ap_moderation WHERE local_uid=$1")
            .bind(reader.uid)
            .execute(db)
            .await
            .unwrap();
    }
    sqlx::query(
        "INSERT INTO ap_moderation(local_uid,remote,kind,created_at) VALUES($1,$2,'block',1)",
    )
    .bind(reader.uid)
    .bind(AUTHOR)
    .execute(db)
    .await
    .unwrap();
    assert!(evidence(db, &reader, AUTHOR, None).await.is_err());
    sqlx::query("DELETE FROM ap_moderation WHERE local_uid=$1")
        .bind(reader.uid)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("UPDATE ap_posts SET body='',deleted_at=13 WHERE id=$1")
        .bind(POST)
        .execute(db)
        .await
        .unwrap();
    assert!(evidence(db, &reader, AUTHOR, Some(POST)).await.is_err());
    done(state, path).await;
}

#[tokio::test]
async fn activitypub_uses_the_instance_abuse_queue_and_reporter_mutes() {
    let (state, path) = temp_state("ap_reports").await;
    let db = &state.db;
    let reader = setup(db).await;
    let placed = evidence(db, &reader, AUTHOR, Some(POST)).await.unwrap();
    let rules = ReportKind::Instance
        .switches(db, &reader.username)
        .await
        .unwrap();
    let destination = || ReportKind::Instance.destination(&rules).unwrap();
    let mut rx = state.hub.subscribe();
    let id = submit_local(&state, &reader, destination(), &placed, "Spam")
        .await
        .unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(WsEvent::ReportsChanged {
            server: None,
            channel: None,
            about: None
        })
    ));
    let row = sqlx::query(
        "SELECT kind,form,reporter,target_user,message_id,reason,snapshot FROM reports WHERE id=$1",
    )
    .bind(id)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(row.get::<String, _>(0), "instance");
    assert_eq!(row.get::<String, _>(1), "message");
    assert_eq!(row.get::<String, _>(2), "reader");
    assert!(row.get::<Option<String>, _>(3).is_none());
    assert!(row.get::<Option<i64>, _>(4).is_none());
    assert_eq!(row.get::<String, _>(5), OTHER);
    let saved: Snapshot = serde_json::from_str(&row.get::<String, _>(6)).unwrap();
    assert_eq!(saved, placed.snapshot);
    sqlx::query("INSERT INTO instance_report_mutes(username,created_at) VALUES('reader',1)")
        .execute(db)
        .await
        .unwrap();
    let actor = evidence(db, &reader, BOOSTER, None).await.unwrap();
    let err = submit_local(&state, &reader, destination(), &actor, "Spam")
        .await
        .err()
        .unwrap();
    assert_eq!(err.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(rx.try_recv().is_err());
    for note in [" ", "contains\0null", &"x".repeat(501)] {
        let err = activitypub_report(&state, &reader, AUTHOR, None, note)
            .await
            .err()
            .unwrap();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    }
    done(state, path).await;
}
