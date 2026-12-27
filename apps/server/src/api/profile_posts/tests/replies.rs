use super::*;

fn context(id: i64) -> String {
    format!("/profile-posts/{id}/context")
}

fn reply_body(parent: i64, audience: &str) -> Value {
    json!({"body":format!("{audience} reply"), "reply_to":parent, "audience":audience})
}

async fn reply(app: &Router, name: &str, parent: i64, audience: &str) -> i64 {
    let p = ok_body(app, "POST", "/me/posts", name, reply_body(parent, audience)).await;
    assert_eq!(p["reply_to"], parent);
    assert_eq!(p["author"]["username"], name);
    p["id"].as_i64().unwrap()
}

fn thread_ids(page: &Value, key: &str) -> Vec<i64> {
    page[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_i64().unwrap())
        .collect()
}

#[tokio::test]
async fn thread_cursor_and_counts_consider_only_visible_direct_replies() {
    for (state, temp) in each_db("profile_thread_pages").await {
        let app = setup(&state).await;
        let root = post(&app, "alice", "topic", "public").await;
        let first = reply(&app, "bob", root, "public").await;
        let second = reply(&app, "carol", root, "public").await;
        let nested = reply(&app, "alice", second, "public").await;
        let restricted = reply(&app, "bob", root, "profile").await;
        let private = reply(&app, "bob", root, "private").await;
        let path = context(root);
        let guest = get(&app, &format!("{path}?limit=1"), "").await;
        assert_eq!(guest["post"]["stats"]["replies"], 2);
        assert_eq!(guest["replies"][0]["stats"]["replies"], 1);
        assert_eq!(thread_ids(&guest, "replies"), [second]);
        assert_eq!(guest["next_before"], second);
        let rest = get(&app, &format!("{path}?before={second}&limit=1"), "").await;
        assert_eq!(thread_ids(&rest, "replies"), [first]);
        assert_eq!(rest["next_before"], Value::Null);
        let author = get(&app, &path, "alice").await;
        assert_eq!(thread_ids(&author, "replies"), [restricted, second, first]);
        assert_eq!(author["post"]["stats"]["replies"], 3);
        let own = get(&app, &path, "bob").await;
        assert_eq!(
            thread_ids(&own, "replies"),
            [private, restricted, second, first]
        );
        assert_eq!(own["post"]["stats"]["replies"], 4);
        hidden(&app, &context(private), "alice").await;
        hidden(&app, &context(restricted), "").await;
        let thread = get(&app, &context(nested), "").await;
        assert_eq!(thread_ids(&thread, "ancestors"), [root, second]);
        assert_eq!(thread["post"]["thread_root"], root);
        assert_eq!(thread["post"]["reply_to"], second);
        let notices: Vec<i64> = sqlx::query_scalar(
            "SELECT post_id FROM profile_post_notices WHERE recipient='alice' AND kind='reply' ORDER BY post_id"
        ).fetch_all(&state.db).await.unwrap();
        assert_eq!(notices, [first, second, restricted]);
        ok_body(
            &app,
            "PATCH",
            "/me/social",
            "bob",
            json!({"guest_posts":false}),
        )
        .await;
        let guest = get(&app, &format!("{path}?limit=1"), "").await;
        assert_eq!(thread_ids(&guest, "replies"), [second]);
        assert_eq!(guest["next_before"], Value::Null);
        assert_eq!(guest["post"]["stats"]["replies"], 1);
        hidden(&app, &context(first), "").await;
        assert_eq!(
            get(&app, &path, "carol").await["post"]["stats"]["replies"],
            3
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn thread_paging_crosses_a_whole_batch_of_hidden_replies() {
    for (state, temp) in each_db("profile_thread_hidden_batch").await {
        let app = setup(&state).await;
        let root = post(&app, "alice", "topic", "public").await;
        let first = reply(&app, "alice", root, "public").await;
        let second = reply(&app, "carol", root, "public").await;
        sqlx::query(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<101)
             INSERT INTO profile_posts(author,author_uid,audience,body,created_at)
             SELECT username,uid,'public','hidden',1 FROM users CROSS JOIN seq WHERE username='bob'",
        ).execute(&state.db).await.unwrap();
        sqlx::query(
            "INSERT INTO profile_post_replies(post_id,parent_id)
             SELECT id,$1 FROM profile_posts WHERE author='bob'",
        )
        .bind(root)
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('bob','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        let path = context(root);
        let page = get(&app, &format!("{path}?limit=1"), "carol").await;
        assert_eq!(page["post"]["stats"]["replies"], 2);
        assert_eq!(thread_ids(&page, "replies"), [second]);
        assert_eq!(page["next_before"], second);
        let older = get(&app, &format!("{path}?before={second}"), "carol").await;
        assert_eq!(thread_ids(&older, "replies"), [first]);
        assert_eq!(older["next_before"], Value::Null);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn cannot_forge_or_broaden_a_restricted_reply() {
    for (state, temp) in each_db("profile_thread_audience").await {
        let app = setup(&state).await;
        let restricted = post(&app, "alice", "members only", "profile").await;
        let private = post(&app, "alice", "mine", "private").await;
        for (name, target, audience, expected) in [
            ("", restricted, "profile", StatusCode::UNAUTHORIZED),
            ("bob", restricted, "public", StatusCode::BAD_REQUEST),
            ("bob", private, "private", StatusCode::NOT_FOUND),
            ("alice", private, "profile", StatusCode::BAD_REQUEST),
            ("bob", 0, "public", StatusCode::NOT_FOUND),
        ] {
            assert_eq!(
                call(
                    &app,
                    "POST",
                    "/me/posts",
                    name,
                    reply_body(target, audience)
                )
                .await
                .0,
                expected
            );
        }
        let reply = reply(&app, "bob", restricted, "profile").await;
        let path = format!("/me/posts/{reply}");
        assert_eq!(
            call(&app, "PATCH", &path, "bob", json!({"audience":"public"}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&app, "PATCH", &path, "bob", json!({"reply_to":private}))
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        ok_body(
            &app,
            "PATCH",
            "/me/social",
            "alice",
            json!({"post_replies":false}),
        )
        .await;
        hidden(&app, &context(restricted), "bob").await;
        assert_eq!(
            call(
                &app,
                "POST",
                "/me/posts",
                "bob",
                reply_body(restricted, "profile")
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        ok_body(&app, "PATCH", &path, "bob", json!({"audience":"private"})).await;
        ok_body(&app, "DELETE", &path, "bob", Value::Null).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn missing_parents_break_the_chain_and_hidden_authors_cannot_supply_cursors() {
    for (state, temp) in each_db("profile_thread_edges").await {
        let app = setup(&state).await;
        let root = post(&app, "alice", "first", "public").await;
        let other = reply(&app, "alice", root, "public").await;
        let middle = reply(&app, "bob", root, "public").await;
        let child = reply(&app, "alice", middle, "public").await;
        let link = format!("{POSTS}/{child}");
        let check = || async {
            let page = get(&app, &format!("{}?limit=1", context(root)), "carol").await;
            assert_eq!(thread_ids(&page, "replies"), [other]);
            assert_eq!(page["post"]["stats"]["replies"], 1);
            assert_eq!(page["next_before"], Value::Null);
            let visible = get(&app, &link, "carol").await;
            assert!(visible["parent_unavailable"].as_bool().unwrap());
            assert!(visible["reply_to"].is_null() && visible["thread_root"].is_null());
            assert_eq!(
                get(&app, &context(child), "carol").await["ancestors"],
                json!([])
            );
            hidden(&app, &context(middle), "carol").await;
            assert_eq!(
                call(
                    &app,
                    "POST",
                    "/me/posts",
                    "carol",
                    reply_body(middle, "profile")
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
        };
        for (blocker, blocked) in [("bob", "carol"), ("carol", "bob")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(&state.db)
                .await
                .unwrap();
            check().await;
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('bob','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        check().await;
        sqlx::query("DELETE FROM privacy WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        let path = format!("/me/posts/{middle}");
        ok_body(&app, "PATCH", &path, "bob", json!({"audience":"private"})).await;
        check().await;
        ok_body(&app, "DELETE", &path, "bob", Value::Null).await;
        check().await;
        assert_eq!(get(&app, &link, "").await["body"], "public reply");
        setting(&state.db, "guests_enabled", "0").await;
        assert_eq!(
            call(&app, "GET", &context(child), "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        temp.done(state).await;
    }
}
