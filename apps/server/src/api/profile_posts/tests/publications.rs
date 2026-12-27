use super::*;
use crate::api::{
    profile_posts::{candidates, publication},
    social_feed::FeedKind,
};

async fn local(state: &AppState, user: Option<&crate::db::User>) -> Vec<i64> {
    candidates(state, user, None, 20, FeedKind::Local)
        .await
        .unwrap()
        .into_iter()
        .map(|p| p.id)
        .collect()
}

#[tokio::test]
async fn mutes_are_private_scoped_to_the_reader_and_do_not_change_profile_access() {
    for (state, temp) in each_db("profile_mutes").await {
        let app = setup(&state).await;
        let id = post(&app, "alice", "Local update", "public").await;
        let bob = crate::db::get_user(&state.db, "bob")
            .await
            .unwrap()
            .unwrap();
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        assert_eq!(local(&state, Some(&bob)).await, [id]);
        assert_eq!(ids(&get(&app, FEED, "bob").await), [id]);
        const MUTED: &str = "/me/posts/muted";
        const MUTE: &str = "/me/posts/muted/alice";
        assert_eq!(
            call(&app, "GET", MUTED, "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&app, "PUT", MUTE, "alice", Value::Null).await.0,
            StatusCode::BAD_REQUEST
        );
        for _ in 0..2 {
            ok_body(&app, "PUT", MUTE, "bob", Value::Null).await;
        }
        assert_eq!(get(&app, MUTED, "bob").await, json!(["alice"]));
        assert_eq!(get(&app, MUTED, "carol").await, json!([]));
        assert!(local(&state, Some(&bob)).await.is_empty());
        assert_eq!(local(&state, None).await, [id]);
        assert!(ids(&get(&app, FEED, "bob").await).is_empty());
        assert_eq!(get(&app, POSTS, "bob").await["following"], true);
        assert_eq!(ids(&get(&app, POSTS, "bob").await), [id]);
        for _ in 0..2 {
            ok_body(&app, "DELETE", MUTE, "bob", Value::Null).await;
        }
        assert_eq!(ids(&get(&app, FEED, "bob").await), [id]);
        assert_eq!(local(&state, Some(&bob)).await, [id]);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn old_posts_never_enter_discovery_by_edit_and_guest_revocation_hides_live_posts() {
    for (state, temp) in each_db("profile_publications").await {
        let app = setup(&state).await;
        let first = post(&app, "alice", "Earlier", "public").await;
        sqlx::query("DELETE FROM profile_post_publications WHERE post_id=$1")
            .bind(first)
            .execute(&state.db)
            .await
            .unwrap();
        let path = format!("/me/posts/{first}");
        ok_body(&app, "PATCH", &path, "alice", json!({"body":"An edit"})).await;
        let second = post(&app, "alice", "Current", "public").await;
        assert_eq!(local(&state, None).await, [second]);
        assert!(
            publication(&state, "alice", second)
                .await
                .unwrap()
                .is_none()
        );
        let warned = ok_body(
            &app,
            "POST",
            "/me/posts",
            "alice",
            json!({"body":"Spoiler","audience":"public","content_warning":"Finale"}),
        )
        .await;
        assert_eq!(warned["content_warning"], "Finale");
        assert!(
            !conditional_rss(&app, StatusCode::OK)
                .await
                .contains("Spoiler")
        );
        sqlx::query("INSERT INTO social_preferences(username,uid,preferences,updated_at) SELECT username,uid,$1,1 FROM users WHERE username='alice'")
            .bind(r#"{"guest_posts":false}"#).execute(&state.db).await.unwrap();
        assert!(local(&state, None).await.is_empty());
        hidden(&app, &format!("{POSTS}/{second}"), "").await;
        hidden(&app, RSS, "").await;
        assert_eq!(
            get(&app, &format!("{POSTS}/{second}"), "alice").await["body"],
            "Current"
        );
        temp.done(state).await;
    }
}
