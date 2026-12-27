use super::super::tags::extract;
use super::*;

const SEARCH: &str = "/profile-posts/search";
const TAGS: &str = "/profile-posts/tags";
const TOPIC: &str = "/me/following/tags/Photos";

#[test]
fn references_are_local_bounded_and_independent_of_account_existence() {
    let found = extract(
        "(@Bob) @a.b-c @{Sam Ray} @BOB @unknown name@example.net @remote@example.net \
         #Cafe\u{301} #CAFÉ #日本語_42 https://example.org/#skip `#code @skip`\n~~~\n@skip #skip\n~~~",
    );
    assert_eq!(found.tags, ["café", "日本語_42"]);
    assert_eq!(found.mentions, ["bob", "a.b-c", "sam ray", "unknown"]);
    let body = (0..30)
        .map(|i| format!("#tag{i} @u{i} "))
        .collect::<String>();
    assert_eq!(extract(&body).tags.len(), 20);
    assert_eq!(extract(&body).mentions.len(), 20);
    assert!(extract(&format!("#{} #_", "a".repeat(65))).tags.is_empty());
    assert!(
        extract(&format!("@{}", "a".repeat(101)))
            .mentions
            .is_empty()
    );
}

#[tokio::test]
async fn sealed_search_rechecks_public_access_before_matching_or_emitting_cursors() {
    for (state, temp) in each_db_keyed("profile_tag_search").await {
        let app = setup(&state).await;
        seal::require_site(&state, SiteAdmin::of(mem_user("root", true)).unwrap(), true)
            .await
            .unwrap();
        site_job(&state, Direction::Seal).await;
        let first = post(&app, "alice", "Straße #Photos @bob", "public").await;
        let second = post(&app, "alice", "street #photos #trips", "public").await;
        post(&app, "bob", "street #photos #mine", "private").await;
        post(&app, "alice", "street #photos #signed", "profile").await;
        post(&app, "carol", "street #photos #hidden", "public").await;
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('carol','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        let page = get(&app, &format!("{SEARCH}?tag=PHOTOS&limit=1"), "bob").await;
        assert_eq!(ids(&page), [second]);
        assert_eq!(page["next_before"], second);
        let older = get(
            &app,
            &format!("{SEARCH}?q=%23photos&before={second}"),
            "bob",
        )
        .await;
        assert_eq!(ids(&older), [first]);
        assert!(older["next_before"].is_null());
        assert_eq!(
            ids(&get(&app, &format!("{SEARCH}?q=STRASSE%20%40bob"), "").await),
            [first]
        );
        let page = get(&app, &format!("{TAGS}?limit=1"), "").await;
        assert_eq!(page["tags"], json!([{"name":"photos","following":false}]));
        let cursor = page["next_before"].as_str().unwrap();
        let rest = get(&app, &format!("{TAGS}?before={cursor}"), "").await;
        assert_eq!(rest["tags"], json!([{"name":"trips","following":false}]));
        assert!(rest["next_before"].is_null());
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM profile_posts WHERE body IS NOT NULL OR body_sealed IS NULL",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(count, 0);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM profile_tag_follows")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('alice','bob',1)")
            .execute(&state.db)
            .await
            .unwrap();
        let blocked = get(&app, &format!("{SEARCH}?q=street"), "bob").await;
        assert_eq!(blocked, json!({"posts":[],"next_before":null}));
        assert_eq!(get(&app, TAGS, "bob").await["tags"], json!([]));
        sqlx::query("DELETE FROM blocks")
            .execute(&state.db)
            .await
            .unwrap();
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{second}"),
            "alice",
            json!({"body":"changed #edited"}),
        )
        .await;
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{first}"),
            "alice",
            json!({"audience":"private"}),
        )
        .await;
        assert!(ids(&get(&app, &format!("{SEARCH}?tag=photos"), "bob").await).is_empty());
        assert_eq!(
            get(&app, TAGS, "bob").await["tags"],
            json!([{"name":"edited","following":false}])
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn topic_subscriptions_are_personal_idempotent_and_removable_when_disabled() {
    for (state, temp) in each_db("profile_tag_follow").await {
        let app = setup(&state).await;
        let own = format!("{TAGS}?followed=true");
        let feed = format!("{SEARCH}?followed=true");
        for (method, path) in [
            ("PUT", TOPIC),
            ("DELETE", TOPIC),
            ("GET", &own),
            ("GET", &feed),
        ] {
            assert_eq!(
                call(&app, method, path, "", Value::Null).await.0,
                StatusCode::UNAUTHORIZED
            );
        }
        for path in [TOPIC, "/me/following/tags/photos"] {
            ok_body(&app, "PUT", path, "bob", Value::Null).await;
        }
        assert_eq!(
            get(&app, &own, "bob").await["tags"],
            json!([{"name":"photos","following":true}])
        );
        assert_eq!(get(&app, &own, "alice").await["tags"], json!([]));
        assert_eq!(get(&app, TAGS, "bob").await["tags"], json!([]));
        let published = post(&app, "alice", "hello #Photos", "public").await;
        post(&app, "alice", "hello #photoshop", "public").await;
        post(&app, "alice", "hello #photos", "private").await;
        assert_eq!(ids(&get(&app, &feed, "bob").await), [published]);
        assert!(ids(&get(&app, &feed, "carol").await).is_empty());
        assert_eq!(
            call(
                &app,
                "GET",
                &format!("{TAGS}?before=broken"),
                "bob",
                Value::Null
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        setting(&state.db, "post_tags", "0").await;
        assert_eq!(
            call(
                &app,
                "GET",
                &format!("{SEARCH}?tag=photos"),
                "bob",
                Value::Null
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            ids(&get(&app, &format!("{SEARCH}?q=hello"), "bob").await).len(),
            2
        );
        assert_eq!(
            call(&app, "PUT", TOPIC, "bob", Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
        for _ in 0..2 {
            ok_body(&app, "DELETE", TOPIC, "bob", Value::Null).await;
        }
        assert_eq!(get(&app, &own, "bob").await["tags"], json!([]));
        temp.done(state).await;
    }
}

async fn recipients(db: &Db, post: i64) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT recipient FROM profile_post_notices WHERE kind='mention' AND post_id=$1 ORDER BY recipient",
    ).bind(post).fetch_all(db).await.unwrap()
}

#[tokio::test]
async fn mention_alerts_follow_edits_and_never_target_private_or_blocked_readers() {
    for (state, temp) in each_db("profile_tag_mentions").await {
        let app = setup(&state).await;
        sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('alice','carol',1)")
            .execute(&state.db)
            .await
            .unwrap();
        let id = post(&app, "alice", "@alice @bob @bob @carol @unknown", "profile").await;
        assert_eq!(recipients(&state.db, id).await, ["bob"]);
        let path = format!("/me/posts/{id}");
        ok_body(
            &app,
            "PATCH",
            &path,
            "alice",
            json!({"body":"@carol @unknown"}),
        )
        .await;
        assert!(recipients(&state.db, id).await.is_empty());
        ok_body(
            &app,
            "PATCH",
            &path,
            "alice",
            json!({"body":"@bob","audience":"private"}),
        )
        .await;
        assert!(recipients(&state.db, id).await.is_empty());
        ok_body(&app, "PATCH", &path, "alice", json!({"audience":"profile"})).await;
        assert_eq!(recipients(&state.db, id).await, ["bob"]);
        ok_body(&app, "PATCH", &path, "alice", json!({"audience":"private"})).await;
        assert!(recipients(&state.db, id).await.is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn author_choices_and_warnings_apply_before_topic_discovery() {
    for (state, temp) in each_db("profile_tag_choices").await {
        let app = setup(&state).await;
        let id = post(&app, "alice", "garden #Photos @{Sam Ray}", "public").await;
        ok_body(
            &app,
            "POST",
            "/me/posts",
            "carol",
            json!({"body":"#spoiler", "audience":"public", "content_warning":"Plot"}),
        )
        .await;
        assert_eq!(
            get(&app, TAGS, "bob").await["tags"],
            json!([{"name":"photos","following":false}])
        );
        assert_eq!(
            ids(&get(&app, &format!("{SEARCH}?q=%40%7BSam%20Ray%7D"), "bob").await),
            [id]
        );
        sqlx::query(
            "INSERT INTO social_preferences(username,uid,preferences,updated_at)
             SELECT username,uid,$1,1 FROM users WHERE username='alice'",
        )
        .bind(r#"{"post_tags":false}"#)
        .execute(&state.db)
        .await
        .unwrap();
        assert_eq!(get(&app, TAGS, "bob").await["tags"], json!([]));
        assert!(ids(&get(&app, &format!("{SEARCH}?tag=photos"), "bob").await).is_empty());
        let text = get(&app, &format!("{SEARCH}?q=garden"), "bob").await;
        assert_eq!(ids(&text), [id]);
        assert_eq!(text["posts"][0]["tags"], json!([]));
        assert_eq!(text["posts"][0]["mentions"], json!([]));
        sqlx::query("UPDATE social_preferences SET preferences=$1 WHERE username='alice'")
            .bind(r#"{"post_search":false}"#)
            .execute(&state.db)
            .await
            .unwrap();
        for who in ["bob", ""] {
            let hidden = get(&app, &format!("{SEARCH}?q=garden"), who).await;
            assert_eq!(hidden, json!({"posts":[],"next_before":null}));
            assert_eq!(get(&app, TAGS, who).await["tags"], json!([]));
        }
        temp.done(state).await;
    }
}
