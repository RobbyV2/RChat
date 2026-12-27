use super::*;
use crate::api::test_util::each_db;

#[tokio::test]
async fn a_saved_address_cannot_silently_follow_its_replacement() {
    for (state, temp) in each_db("remote_follow_pins").await {
        let db = &state.db;
        db::NewUser::plain("alice").add(db).await;
        let me = db::get_user(db, "alice").await.unwrap().unwrap();
        let mut page = RemoteProfilePosts {
            host: "elsewhere.example".into(),
            username: "alice".into(),
            display_name: "Another Alice".into(),
            account: "a".repeat(32),
            following: false,
            can_follow: true,
            posts: Vec::new(),
            next_before: None,
        };
        let old = page.account.clone();
        let site = "original";
        // Same spelling on a different host is a distinct identity. A
        // replacement between viewing and following must not be selected.
        assert!(subscribe(&state, &me, &page, site, "stale").await.is_err());
        for _ in 0..2 {
            subscribe(&state, &me, &page, site, &old).await.unwrap();
        }
        assert!(
            subscribe(&state, &me, &page, "replacement", &old)
                .await
                .is_err()
        );
        page.account = "b".repeat(32);
        assert!(
            subscribe(&state, &me, &page, site, &page.account)
                .await
                .is_err()
        );
        let pins: Vec<(String, String)> = sqlx::query_as(
            "SELECT instance_id,account FROM profile_remote_follows WHERE follower_uid=$1",
        )
        .bind(me.uid)
        .fetch_all(db)
        .await
        .unwrap();
        assert_eq!(pins, [(site.to_owned(), old)]);
        sqlx::query("INSERT INTO letter_blocks(username,pattern,subdomains,created_at) VALUES('alice','elsewhere.example',1,1)")
            .execute(db).await.unwrap();
        page.host = "sub.elsewhere.example:8443".into();
        assert!(
            subscribe(&state, &me, &page, site, &page.account)
                .await
                .is_err()
        );
        page.host = "unrelated.example".into();
        subscribe(&state, &me, &page, site, &page.account)
            .await
            .unwrap();
        temp.done(state).await;
    }
}
