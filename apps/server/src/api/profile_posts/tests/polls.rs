use super::*;

async fn publish_poll(app: &Router, results: &str, multiple: bool) -> i64 {
    let published = ok_body(
        app,
        "POST",
        "/me/posts",
        "alice",
        json!({
            "body":"Which stops should we visit?", "audience":"public",
            "content_warning":"  Trip spoilers  ", "sensitive":true,
            "poll":{"options":[" Pier ", "Park", "Museum"],"multiple":multiple,
                    "expires_in":60,"results":results}
        }),
    )
    .await;
    assert_eq!(
        published["poll"]["options"],
        json!(["Pier", "Park", "Museum"])
    );
    assert_eq!(published["content_warning"], "Trip spoilers");
    assert_eq!(published["sensitive"], true);
    published["id"].as_i64().unwrap()
}

fn hidden_counts(poll: &Value) {
    assert!(poll.is_object());
    assert!(poll.get("counts").is_none());
    assert!(poll.get("voters").is_none());
}

#[tokio::test]
async fn a_ballot_belongs_to_one_account_and_replacement_is_atomic() {
    for (state, temp) in each_db("profile_poll_ballots").await {
        let app = setup(&state).await;
        let id = publish_poll(&app, "after_vote", true).await;
        let vote = format!("/profile-posts/{id}/poll/vote");
        let close = format!("/profile-posts/{id}/poll/close");
        let link = format!("{POSTS}/{id}");
        let ballot = json!({"choices":[2,0]});
        assert_eq!(
            call(&app, "PUT", &vote, "", ballot.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        for _ in 0..2 {
            let result = ok_body(&app, "PUT", &vote, "bob", ballot.clone()).await;
            assert_eq!(result["choices"], json!([0, 2]));
            assert_eq!(result["counts"], json!([1, 0, 1]));
            assert_eq!(result["voters"], 1);
        }
        for viewer in ["", "alice", "carol"] {
            let item = get(&app, &link, viewer).await;
            hidden_counts(&item["poll"]);
            assert_eq!(item["poll"]["choices"], json!([]));
            assert!(!item["poll"].to_string().contains("bob"));
        }
        for choices in [json!([]), json!([-1]), json!([0, 0]), json!([3])] {
            assert_eq!(
                call(&app, "PUT", &vote, "bob", json!({"choices":choices}))
                    .await
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            get(&app, &link, "bob").await["poll"]["choices"],
            json!([0, 2])
        );
        ok_body(&app, "PUT", &vote, "bob", json!({"choices":[1]})).await;
        let carol = ok_body(&app, "PUT", &vote, "carol", ballot).await;
        assert_eq!(carol["counts"], json!([1, 1, 1]));
        assert_eq!(carol["voters"], 2);
        assert_eq!(
            call(&app, "POST", &close, "bob", Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        for _ in 0..2 {
            let closed = ok_body(&app, "POST", &close, "alice", Value::Null).await;
            assert_eq!(closed["closed"], true);
            assert_eq!(closed["choices"], json!([]));
            assert_eq!(closed["counts"], json!([1, 1, 1]));
            assert_eq!(get(&app, &link, "").await["poll"], closed);
        }
        assert_eq!(
            call(&app, "PUT", &vote, "bob", json!({"choices":[0]}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        ok_body(
            &app,
            "DELETE",
            &format!("/me/posts/{id}"),
            "alice",
            Value::Null,
        )
        .await;
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM profile_post_votes")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn polls_close_at_the_deadline_and_recheck_access_before_each_vote() {
    for (mut state, temp) in each_db("profile_poll_deadline").await {
        state.clock = crate::clock::Clock::fixed(state.clock.unix());
        let app = setup(&state).await;
        let id = publish_poll(&app, "after_close", false).await;
        let link = format!("{POSTS}/{id}");
        let vote = format!("/profile-posts/{id}/poll/vote");
        let ballot = json!({"choices":[1]});
        assert_eq!(
            call(&app, "PUT", &vote, "bob", json!({"choices":[0,1]}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('alice','bob',1)")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            call(&app, "PUT", &vote, "bob", ballot.clone()).await.0,
            StatusCode::NOT_FOUND
        );
        sqlx::query("DELETE FROM blocks")
            .execute(&state.db)
            .await
            .unwrap();
        let edit = format!("/me/posts/{id}");
        ok_body(&app, "PATCH", &edit, "alice", json!({"audience":"private"})).await;
        assert_eq!(
            call(&app, "PUT", &vote, "bob", ballot.clone()).await.0,
            StatusCode::NOT_FOUND
        );
        ok_body(&app, "PATCH", &edit, "alice", json!({"audience":"public"})).await;
        state.clock.advance(59);
        let voted = ok_body(&app, "PUT", &vote, "bob", ballot.clone()).await;
        hidden_counts(&voted);
        assert_eq!(voted["choices"], json!([1]));
        state.clock.advance(1);
        assert_eq!(
            call(&app, "PUT", &vote, "carol", ballot).await.0,
            StatusCode::BAD_REQUEST
        );
        let final_poll = &get(&app, &link, "").await["poll"];
        assert_eq!(final_poll["closed"], true);
        assert_eq!(final_poll["counts"], json!([0, 1, 0]));
        assert_eq!(final_poll["voters"], 1);
        let id = publish_poll(&app, "always", false).await;
        assert_eq!(
            get(&app, &format!("{POSTS}/{id}"), "").await["poll"]["counts"],
            json!([0, 0, 0])
        );
        setting(&state.db, "polls", "0").await;
        let vote = format!("/profile-posts/{id}/poll/vote");
        assert!(
            !call(&app, "PUT", &vote, "bob", json!({"choices":[1]}))
                .await
                .0
                .is_success()
        );
        let close = format!("/profile-posts/{id}/poll/close");
        assert_eq!(
            ok_body(&app, "POST", &close, "alice", Value::Null).await["closed"],
            true
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn disabling_polls_hides_choices_and_denies_votes_without_erasing_the_definition() {
    for (state, temp) in each_db("profile_poll_policy").await {
        let app = setup(&state).await;
        let id = publish_poll(&app, "always", true).await;
        let link = format!("{POSTS}/{id}");
        let vote = format!("/profile-posts/{id}/poll/vote");
        let ballot = json!({"choices":[0,2]});
        ok_body(&app, "PUT", &vote, "bob", ballot.clone()).await;
        for name in ["bob", "alice"] {
            ok_body(
                &app,
                "PATCH",
                "/me/social",
                name,
                json!({"post_polls":false}),
            )
            .await;
            assert!(get(&app, &link, "bob").await["poll"].is_null());
            assert!(
                !call(&app, "PUT", &vote, "bob", json!({"choices":[1]}))
                    .await
                    .0
                    .is_success()
            );
            if name == "alice" {
                assert!(get(&app, &link, "").await["poll"].is_null());
                ok_body(
                    &app,
                    "PATCH",
                    &format!("/me/posts/{id}"),
                    name,
                    json!({"body":"Edited while disabled"}),
                )
                .await;
                let denied = call(
                    &app,
                    "POST",
                    "/me/posts",
                    name,
                    json!({
                        "body":"Question","poll":{"options":["a","b"],"expires_in":60}
                    }),
                )
                .await;
                assert!(!denied.0.is_success());
            }
            ok_body(
                &app,
                "PATCH",
                "/me/social",
                name,
                json!({"post_polls":true}),
            )
            .await;
            let poll = &get(&app, &link, "bob").await["poll"];
            assert_eq!(poll["choices"], ballot["choices"]);
            assert_eq!(poll["counts"], json!([1, 0, 1]));
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn invalid_poll_or_warning_rolls_back_the_entire_post() {
    for (state, temp) in each_db("profile_poll_invalid").await {
        let app = setup(&state).await;
        for fields in [
            json!({"poll":{"options":["a"],"expires_in":60}}),
            json!({"poll":{"options":["a"," A "],"expires_in":60}}),
            json!({"poll":{"options":["a","b"],"expires_in":59}}),
            json!({"poll":{"options":["a","b"],"expires_in":2592001}}),
            json!({"poll":{"options":["a","a\nb"],"expires_in":60}}),
            json!({"poll":{"options":["a","🎉".repeat(101)],"expires_in":60}}),
            json!({"content_warning":"🎉".repeat(201)}),
            json!({"content_warning":"bad\u{1e}line"}),
        ] {
            let mut body = fields;
            body["body"] = json!("Question");
            assert_eq!(
                call(&app, "POST", "/me/posts", "alice", body).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        assert!(ids(&get(&app, POSTS, "alice").await).is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn warning_and_poll_text_use_the_existing_sealed_record() {
    for (state, temp) in each_db_keyed("profile_poll_sealed").await {
        let app = setup(&state).await;
        let id = publish_poll(&app, "after_vote", false).await;
        let own = format!("/me/posts/{id}");
        let link = format!("{POSTS}/{id}");
        seal::require_site(&state, SiteAdmin::of(mem_user("root", true)).unwrap(), true)
            .await
            .unwrap();
        site_job(&state, Direction::Seal).await;
        let vote = format!("/profile-posts/{id}/poll/vote");
        ok_body(&app, "PUT", &vote, "bob", json!({"choices":[2]})).await;
        let updated = ok_body(&app, "PATCH", &own, "alice", json!({"body":"Updated text"})).await;
        assert_eq!(updated["content_warning"], "Trip spoilers");
        assert_eq!(updated["sensitive"], true);
        hidden_counts(&updated["poll"]);
        let sealed: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM profile_posts WHERE id=$1 AND body IS NULL AND body_sealed IS NOT NULL")
            .bind(id).fetch_one(&state.db).await.unwrap();
        assert_eq!(sealed, 1);
        let rss = conditional_rss(&app, StatusCode::OK).await;
        assert!(!rss.contains("Updated text") && !rss.contains("Museum"));
        ok_body(
            &app,
            "PATCH",
            &own,
            "alice",
            json!({"content_warning":"","sensitive":false}),
        )
        .await;
        seal::require_site(
            &state,
            SiteAdmin::of(mem_user("root", true)).unwrap(),
            false,
        )
        .await
        .unwrap();
        site_job(&state, Direction::Unseal).await;
        let reopened = get(&app, &link, "bob").await;
        assert!(reopened["content_warning"].is_null());
        assert_ne!(reopened["sensitive"], true);
        assert_eq!(reopened["body"], "Updated text");
        assert_eq!(reopened["poll"]["choices"], json!([2]));
        assert_eq!(reopened["poll"]["options"][2], "Museum");
        let corrupt = "\u{1e}1:{";
        sqlx::query("UPDATE profile_posts SET body=$1 WHERE id=$2")
            .bind(corrupt)
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(
            !call(&app, "PATCH", &own, "alice", json!({"body":"Overwrite"}))
                .await
                .0
                .is_success()
        );
        let raw: String = sqlx::query_scalar("SELECT body FROM profile_posts WHERE id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(raw, corrupt);
        temp.done(state).await;
    }
}
