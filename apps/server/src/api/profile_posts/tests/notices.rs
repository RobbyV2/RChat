use super::*;

const NOTICES: &str = "/profile-posts/notices";
const MARK: &str = "/profile-posts/notices/read";

async fn page(app: &Router, user: &str) -> Value {
    get(app, NOTICES, user).await
}

async fn mark(app: &Router, user: &str, id: i64) {
    ok_body(app, "PUT", MARK, user, json!({"ids":[id]})).await;
}

#[tokio::test]
async fn notices_are_scoped_idempotent_and_use_only_visible_page_boundaries() {
    for (state, temp) in each_db("profile_notices").await {
        let app = setup(&state).await;
        assert_eq!(
            call(&app, "GET", NOTICES, "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&app, "PUT", MARK, "", json!({"ids":[1]})).await.0,
            StatusCode::UNAUTHORIZED
        );
        for ids in [vec![], vec![0_i64], vec![1; 51]] {
            assert_eq!(
                call(&app, "PUT", MARK, "alice", json!({"ids":ids})).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let id = post(&app, "alice", "no notification preview", "public").await;
        let reaction = |kind: &str| format!("/profile-posts/{id}/reactions/{kind}");
        for path in [
            FOLLOW.to_owned(),
            reaction("favourite"),
            reaction("boost"),
            reaction("bookmark"),
        ] {
            for _ in 0..2 {
                ok_body(&app, "PUT", &path, "bob", Value::Null).await;
            }
        }
        let all = page(&app, "alice").await;
        assert!(!all.to_string().contains("notification preview"));
        let rows = all["notices"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (row, kind) in rows.iter().zip(["boost", "favourite", "follow"]) {
            assert_eq!(row["kind"], kind);
            assert_eq!(row["actor"]["username"], "bob");
            assert_eq!(row["read"], false);
            if kind == "follow" {
                assert!(row["post_id"].is_null() && row["post_author"].is_null());
            } else {
                assert_eq!(row["post_id"], id);
                assert_eq!(row["post_author"], "alice");
            }
        }
        let first = get(&app, "/profile-posts/notices?limit=1", "alice").await;
        assert_eq!(first["notices"][0], rows[0]);
        assert_eq!(first["next_before"], rows[0]["id"]);
        let boundary = first["next_before"].as_i64().unwrap();
        let next = format!("{NOTICES}?before={boundary}");
        assert_eq!(get(&app, &next, "carol").await["notices"], json!([]));
        mark(&app, "carol", boundary).await;
        assert_eq!(page(&app, "alice").await, all);
        mark(&app, "alice", boundary).await;
        ok_body(&app, "PUT", &reaction("boost"), "bob", Value::Null).await;
        let read = page(&app, "alice").await;
        assert_eq!(read["notices"][0]["read"], true);
        assert_eq!(read["notices"][1]["read"], false);
        ok_body(&app, "DELETE", &reaction("boost"), "bob", Value::Null).await;
        assert_eq!(
            get(&app, &next, "alice").await["notices"],
            json!(&rows[1..])
        );
        ok_body(&app, "DELETE", FOLLOW, "bob", Value::Null).await;
        ok_body(&app, "DELETE", &reaction("favourite"), "bob", Value::Null).await;
        assert_eq!(page(&app, "alice").await["notices"], json!([]));
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        assert!(
            page(&app, "alice").await["notices"][0]["id"]
                .as_i64()
                .unwrap()
                > boundary
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn replies_and_mentions_do_not_retain_withdrawn_or_blocked_activity() {
    for (state, temp) in each_db("profile_notice_privacy").await {
        let app = setup(&state).await;
        let original = post(&app, "alice", "original", "profile").await;
        let reply = ok_body(
            &app,
            "POST",
            "/me/posts",
            "bob",
            json!({
                "body":"sensitive reply", "reply_to":original, "audience":"profile",
                "sensitive":true, "content_warning":"hidden warning"
            }),
        )
        .await;
        let mention = post(&app, "carol", "@alice hidden excerpt", "profile").await;
        let all = page(&app, "alice").await;
        assert_eq!(all["notices"][0]["kind"], "mention");
        assert_eq!(all["notices"][0]["post_id"], mention);
        assert_eq!(all["notices"][1]["kind"], "reply");
        assert_eq!(all["notices"][1]["post_id"], reply["id"]);
        for text in [
            "sensitive reply",
            "hidden warning",
            "hidden excerpt",
            "original",
        ] {
            assert!(!all.to_string().contains(text));
        }
        for (blocker, blocked) in [("alice", "carol"), ("carol", "alice")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(&state.db)
                .await
                .unwrap();
            let visible = get(&app, "/profile-posts/notices?limit=1", "alice").await;
            assert_eq!(visible["notices"], json!([all["notices"][1]]));
            assert!(visible["next_before"].is_null());
            assert!(!visible.to_string().contains("carol"));
            mark(&app, "alice", all["notices"][0]["id"].as_i64().unwrap()).await;
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
        }
        assert_eq!(page(&app, "alice").await, all);
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('bob','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{mention}"),
            "carol",
            json!({"body":"mention withdrawn"}),
        )
        .await;
        assert_eq!(page(&app, "alice").await["notices"], json!([]));
        sqlx::query("DELETE FROM privacy WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        ok_body(
            &app,
            "DELETE",
            &format!("/me/posts/{original}"),
            "alice",
            Value::Null,
        )
        .await;
        assert_eq!(page(&app, "alice").await["notices"], json!([]));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn closed_polls_notify_only_the_owner_and_voters_once_without_ballots() {
    for (state, temp) in each_db("profile_notice_polls").await {
        let app = setup(&state).await;
        let poll = ok_body(&app,"POST","/me/posts","alice",json!({
            "body":"hidden question","audience":"profile",
            "poll":{"options":["hidden option A","hidden option B"],"multiple":true,"expires_in":3600}
        })).await;
        let id = poll["id"].as_i64().unwrap();
        let path = format!("/profile-posts/{id}/poll");
        ok_body(
            &app,
            "PUT",
            &format!("{path}/vote"),
            "bob",
            json!({"choices":[0,1]}),
        )
        .await;
        assert_eq!(page(&app, "bob").await["notices"], json!([]));
        ok_body(&app, "POST", &format!("{path}/close"), "alice", Value::Null).await;
        for name in ["alice", "bob"] {
            let first = page(&app, name).await;
            assert_eq!(first["notices"].as_array().unwrap().len(), 1);
            let notice = &first["notices"][0];
            assert_eq!(notice["kind"], "poll_closed");
            assert_eq!(notice["post_id"], id);
            assert_eq!(notice["actor"]["username"], "alice");
            for text in ["hidden", "bob", "choices", "voters", "counts"] {
                assert!(!first.to_string().contains(text));
            }
            mark(&app, name, notice["id"].as_i64().unwrap()).await;
            let again = page(&app, name).await;
            assert_eq!(again["notices"].as_array().unwrap().len(), 1);
            assert_eq!(again["notices"][0]["read"], true);
        }
        assert_eq!(page(&app, "carol").await["notices"], json!([]));
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{id}"),
            "alice",
            json!({"audience":"private"}),
        )
        .await;
        assert_eq!(page(&app, "bob").await["notices"], json!([]));
        ok_body(
            &app,
            "DELETE",
            &format!("/me/posts/{id}"),
            "alice",
            Value::Null,
        )
        .await;
        assert_eq!(page(&app, "alice").await["notices"], json!([]));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn disabling_notices_prevents_new_activity_and_does_not_prevent_undo() {
    for (state, temp) in each_db("profile_notice_off").await {
        let app = setup(&state).await;
        ok_body(&app, "PUT", FOLLOW, "bob", Value::Null).await;
        let id = page(&app, "alice").await["notices"][0]["id"]
            .as_i64()
            .unwrap();
        setting(&state.db, "post_notices", "0").await;
        assert_eq!(
            call(&app, "GET", NOTICES, "alice", Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&app, "PUT", MARK, "alice", json!({"ids":[id]}))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        ok_body(&app, "DELETE", FOLLOW, "bob", Value::Null).await;
        ok_body(&app, "PUT", FOLLOW, "carol", Value::Null).await;
        setting(&state.db, "post_notices", "1").await;
        assert_eq!(page(&app, "alice").await["notices"], json!([]));
        temp.done(state).await;
    }
}
