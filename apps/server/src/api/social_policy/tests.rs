use super::*;
use crate::api::test_util::{
    each_db,
    identity::{app, call, ok_body},
};
use axum::http::StatusCode;
use serde_json::{Value, json};

const PATH: &str = "/me/social";

async fn user(state: &AppState, name: &str) {
    db::NewUser::plain(name).hash("x").add(&state.db).await;
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,$2,$3)")
        .bind(db::secret_key(name))
        .bind(name)
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .unwrap();
}

async fn switch(state: &AppState, key: &str, on: bool) {
    sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(key).bind(if on{"1"}else{"0"}).execute(&state.db).await.unwrap();
    // Deliberately leave the site cache untouched. External delivery and
    // membership checks must read the latest values, even within a write.
}

#[test]
fn malformed_edits_never_opt_anyone_in() {
    for raw in [
        r#"{"activitypub_publish":null}"#,
        r#"{"activitypub":"on"}"#,
        r#"{"allowed":true}"#,
        r#"{"username":"other"}"#,
        r#"{"activitypub":true,"activitypub":false}"#,
    ] {
        assert!(
            serde_json::from_str::<SocialPolicyPatch>(raw).is_err(),
            "{raw}"
        );
    }
    let current = SocialPreferences::default();
    let open = SocialPreferences {
        activitypub: true,
        activitypub_publish: true,
        activitypub_receive: true,
        ..current
    };
    for raw in [
        json!({}),
        json!({"activitypub_publish":true}),
        json!({"activitypub_receive":true}),
        json!({"social_ranking":false,"chronological":false}),
        json!({"activitypub":true,"guest_posts":false,"activitypub_publish":true}),
    ] {
        let patch = serde_json::from_value::<SocialPolicyPatch>(raw).unwrap();
        assert!(patch.apply(current, &open).is_err());
    }
}

#[tokio::test]
async fn consent_is_separate_per_account_and_can_be_revoked_with_the_site_off() {
    for (state, tmp) in each_db("social_consent").await {
        user(&state, "ann").await;
        user(&state, "beck").await;
        switch(&state, "activitypub", false).await;
        let router = app(&state);
        assert_eq!(
            call(&router, "GET", PATH, "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        let initial = ok_body(&router, "GET", PATH, "ann", Value::Null).await;
        assert_eq!(initial["chronological"], true);
        assert_eq!(initial["activitypub_publish"], false);
        assert_eq!(initial["recommend_posts"], false);
        assert_eq!(
            call(&router, "PATCH", PATH, "ann", json!({"activitypub":true}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        switch(&state, "activitypub", true).await;
        let pick = ok_body(&router, "PATCH", PATH, "ann", json!({"activitypub":true})).await;
        assert_eq!(pick["activitypub"], true);
        assert_eq!(pick["activitypub_publish"], false);
        assert_eq!(pick["activitypub_receive"], false);
        let yes = ok_body(
            &router,
            "PATCH",
            PATH,
            "ann",
            json!({"activitypub_publish":true,"activitypub_receive":true,"recommend_posts":true}),
        )
        .await;
        assert_eq!(yes["activitypub_publish"], true);
        assert_eq!(yes["recommend_posts"], true);
        assert!(!author(&state, "beck").await.unwrap().activitypub_publish);
        let mut tx = db::begin_write(&state.db).await.unwrap();
        sqlx::query("UPDATE settings SET value='0' WHERE key='guest_posts'")
            .execute(&mut *tx)
            .await
            .unwrap();
        let paused = author_in(&mut tx, "ann").await.unwrap();
        assert!(
            !paused.guest_posts
                && !paused.post_rss
                && !paused.activitypub_publish
                && !paused.recommend_posts
        );
        tx.rollback().await.unwrap();
        switch(&state, "activitypub", false).await;
        let blocked = author(&state, "ann").await.unwrap();
        assert!(!blocked.activitypub_publish && blocked.preferences.activitypub_publish);
        ok_body(&router, "PATCH", PATH, "ann", json!({"activitypub":false})).await;
        switch(&state, "activitypub", true).await;
        let off = author(&state, "ann").await.unwrap();
        assert!(
            !off.preferences.activitypub_publish
                && !off.preferences.activitypub_receive
                && !off.activitypub
        );
        drop(router);
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn a_cap_or_a_personal_choice_can_only_reduce_access() {
    for (state, tmp) in each_db("social_limits").await {
        user(&state, "ann").await;
        let router = app(&state);
        let first = ok_body(
            &router,
            "PATCH",
            PATH,
            "ann",
            json!({"post_media":false,"chronological":false,"guest_posts":false}),
        )
        .await;
        assert_eq!(first["post_audio"], false);
        assert_eq!(first["post_video"], false);
        assert_eq!(first["post_rss"], false);
        assert_eq!(first["chronological"], false);
        let before = db::get_user(&state.db, "ann").await.unwrap().unwrap();
        sqlx::query(
            "INSERT INTO user_policy(uid,key,value,set_at) VALUES ($1,'social_ranking','false',1)",
        )
        .bind(before.uid)
        .execute(&state.db)
        .await
        .unwrap();
        let restrained = load(&state, Some(&before)).await.unwrap();
        assert!(
            restrained.chronological && !restrained.social_ranking && !restrained.recommendations
        );
        assert!(!restrained.preferences.chronological);
        switch(&state, "profile_posts", false).await;
        assert!(!load(&state, None).await.unwrap().profile_posts);
        assert!(!load(&state, Some(&before)).await.unwrap().social_feed);
        assert!(!author(&state, "ann").await.unwrap().public_posts);
        assert!(author(&state, "missing").await.is_err());
        let mut stale = before.clone();
        stale.uid += 1;
        assert!(load(&state, Some(&stale)).await.is_err());
        sqlx::query("UPDATE users SET suspended_at=1 WHERE uid=$1")
            .bind(before.uid)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(author(&state, "ann").await.is_err());
        drop(router);
        tmp.done(state).await;
    }
}

#[tokio::test]
async fn a_page_uses_the_same_author_policy_as_a_single_read() {
    for (state, tmp) in each_db("social_authors").await {
        for name in ["ann", "beck", "pending", "paused"] {
            user(&state, name).await;
        }
        let router = app(&state);
        ok_body(
            &router,
            "PATCH",
            PATH,
            "ann",
            json!({"post_tags":false,"post_media":false}),
        )
        .await;
        sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'post_search','false',1 FROM users WHERE username='beck'").execute(&state.db).await.unwrap();
        sqlx::query("UPDATE users SET password_hash='!purging' WHERE username='pending'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE users SET suspended_at=1 WHERE username='paused'")
            .execute(&state.db)
            .await
            .unwrap();
        let keys = ["ann", "beck", "missing", "pending", "ann", "paused"].map(str::to_owned);
        let page = authors(&state, &keys).await.unwrap();
        assert_eq!(page.len(), 2);
        assert!(!page["ann"].post_tags && page["ann"].post_search);
        assert!(!page["ann"].post_media && !page["ann"].post_video);
        assert!(page["beck"].post_tags && !page["beck"].post_search);
        for (name, policy) in &page {
            let single = author(&state, name).await.unwrap();
            assert_eq!(json!(policy), json!(single));
        }
        assert!(authors(&state, &[]).await.unwrap().is_empty());
        assert!(authors(&state, &vec!["ann".to_owned(); 101]).await.is_err());
        drop(router);
        tmp.done(state).await;
    }
}
