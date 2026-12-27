use super::*;

const ACCOUNTS: &str = "/me/following";

#[tokio::test]
async fn followed_accounts_include_nonposters_and_apply_visibility_before_the_cursor() {
    for (state, temp) in each_db("followed_accounts").await {
        let app = setup(&state).await;
        assert_eq!(
            call(&app, "GET", ACCOUNTS, "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        for path in ["/users/bob/follow", FOLLOW] {
            ok_body(&app, "PUT", path, "carol", Value::Null).await;
        }
        assert_eq!(get(&app, ACCOUNTS, "bob").await["accounts"], json!([]));
        assert_eq!(get(&app, FEED, "carol").await["posts"], json!([]));
        let first = get(&app, "/me/following?limit=1", "carol").await;
        assert_eq!(first["accounts"][0]["username"], "alice");
        let before = first["next_before"].as_str().unwrap();
        let next = format!("{ACCOUNTS}?limit=1&before={before}");
        let second = get(&app, &next, "carol").await;
        assert_eq!(second["accounts"][0]["username"], "bob");
        assert_eq!(second["next_before"], Value::Null);
        assert_eq!(get(&app, &next, "alice").await["accounts"], json!([]));
        assert_eq!(
            call(
                &app,
                "GET",
                "/me/following?before=broken",
                "carol",
                Value::Null
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );

        for (blocker, blocked) in [("carol", "bob"), ("bob", "carol")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(&state.db)
                .await
                .unwrap();
            let page = get(&app, "/me/following?limit=1", "carol").await;
            assert_eq!(page["accounts"][0]["username"], "alice");
            assert_eq!(page["next_before"], Value::Null);
            assert_eq!(get(&app, &next, "carol").await["accounts"], json!([]));
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
        }
        ok_body(&app, "DELETE", FOLLOW, "carol", Value::Null).await;
        // Changing or removing the boundary entry cannot lose the next one.
        assert_eq!(get(&app, &next, "carol").await, second);
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('bob','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            get(&app, ACCOUNTS, "carol").await,
            json!({"accounts":[],"next_before":null})
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_full_hidden_batch_cannot_end_the_list_or_feed_early() {
    for (state, temp) in each_db("followed_hidden_batch").await {
        let app = setup(&state).await;
        let mut tx = state.db.begin().await.unwrap();
        for i in 0..101 {
            NewUser::plain(&format!("hidden{i:03}")).add(&mut *tx).await;
        }
        sqlx::query("INSERT INTO privacy(username,profile) SELECT username,'friends' FROM users WHERE username LIKE 'hidden%'")
            .execute(&mut *tx).await.unwrap();
        sqlx::query(
            "INSERT INTO profile_follows(follower,follower_uid,author,author_uid)
                     SELECT f.username,f.uid,a.username,a.uid FROM users f CROSS JOIN users a
                     WHERE f.username='carol' AND a.username LIKE 'hidden%'",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        account(&state, "zoe", "zoe").await;
        for path in [FOLLOW, "/users/zoe/follow"] {
            ok_body(&app, "PUT", path, "carol", Value::Null).await;
        }
        let first = post(&app, "alice", "earlier", "profile").await;
        let latest = post(&app, "zoe", "latest", "profile").await;
        let list = get(&app, "/me/following?limit=1", "carol").await;
        let cursor = list["next_before"].as_str().unwrap();
        assert!(
            !String::from_utf8(hex::decode(cursor).unwrap())
                .unwrap()
                .contains("hidden")
        );
        let rest = get(&app, &format!("{ACCOUNTS}?before={cursor}"), "carol").await;
        assert_eq!(rest["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(rest["accounts"][0]["username"], "zoe");
        let page = get(&app, "/me/following/posts?limit=1", "carol").await;
        assert_eq!(ids(&page), [latest]);
        assert_eq!(page["next_before"], latest);
        assert_eq!(
            ids(&get(&app, &format!("{FEED}?before={latest}"), "carol").await),
            [first]
        );
        temp.done(state).await;
    }
}

async fn channel(db: &Db) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

async fn message(db: &Db, channel: i64, author: &str, body: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,$2,$3,100) RETURNING id")
        .bind(channel).bind(author).bind(body).fetch_one(db).await.unwrap()
}

async fn channel_rss(app: &Router, id: i64, token: &str, expected: StatusCode) -> String {
    let mut request = Request::builder()
        .uri(format!("/api/v1/channels/{id}/messages.rss"))
        .extension(ConnectInfo(
            "203.0.113.51:8080".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .header(header::HOST, "spoof.invalid")
        .header(header::IF_NONE_MATCH, "*")
        .header(header::IF_MODIFIED_SINCE, "Thu, 31 Dec 2099 23:59:59 GMT")
        .header("x-guest-grant", test_grant("feed"))
        .header("x-widget-session", "ignored");
    if !token.is_empty() {
        request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .call(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status(), expected);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert!(!response.headers().contains_key(header::ETAG));
    if expected == StatusCode::OK {
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/rss+xml; charset=utf-8"
        );
    }
    String::from_utf8(
        to_bytes(response.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn rss_requires_explicit_public_reading_even_with_a_session_or_guest_grant() {
    for (state, temp) in each_db("channel_rss_access").await {
        let app = setup(&state).await;
        let db = &state.db;
        let id = channel(db).await;
        add_member(db, "rchat", "alice", 1, 0, 1).await;
        message(db, id, "alice", "channel text").await;
        sqlx::query("UPDATE servers SET public_read=NULL WHERE name='rchat'")
            .execute(db)
            .await
            .unwrap();
        let missing = channel_rss(&app, id + 999, "", StatusCode::NOT_FOUND).await;
        assert_eq!(
            channel_rss(&app, id, "", StatusCode::NOT_FOUND).await,
            missing
        );
        sqlx::query("UPDATE servers SET public_read=1 WHERE name='rchat'")
            .execute(db)
            .await
            .unwrap();
        let public = channel_rss(&app, id, "", StatusCode::OK).await;
        assert!(public.contains("channel text"));
        assert!(!public.contains("spoof.invalid"));
        for (restricted, sensitive) in [(1_i64, 0_i64), (0, 1)] {
            sqlx::query("UPDATE channels SET restrict_view=$1,sensitive=$2 WHERE id=$3")
                .bind(restricted)
                .bind(sensitive)
                .bind(id)
                .execute(db)
                .await
                .unwrap();
            assert_eq!(
                channel_rss(&app, id, "alice", StatusCode::NOT_FOUND).await,
                missing
            );
        }
        sqlx::query("UPDATE channels SET sensitive=0 WHERE id=$1")
            .bind(id)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE servers SET password_hash='hash',public_read=0 WHERE name='rchat'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query(r#"INSERT INTO guest_grants("grant",server,created_at,last_used_at) VALUES($1,'rchat',0,4000000000)"#)
            .bind(secret_key(&test_grant("feed"))).execute(db).await.unwrap();
        for token in ["", "alice"] {
            assert_eq!(
                channel_rss(&app, id, token, StatusCode::NOT_FOUND).await,
                missing
            );
        }
        setting(db, "guests_enabled", "0").await;
        channel_rss(&app, id, "alice", StatusCode::UNAUTHORIZED).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn channel_rss_is_stable_plain_and_rechecks_blocks_edits_and_deletion() {
    for (state, temp) in each_db("channel_rss_content").await {
        let app = setup(&state).await;
        let db = &state.db;
        let id = channel(db).await;
        sqlx::query("UPDATE servers SET public_read=1 WHERE name='rchat'")
            .execute(db)
            .await
            .unwrap();
        let a = message(db, id, "alice", "first <img> ||hidden spoiler||").await;
        let b = message(db, id, "bob", "second").await;
        let timed = message(db, id, "bob", "timed text").await;
        let encrypted = message(db, id, "bob", "encrypted placeholder").await;
        let forwarded = message(db, id, "bob", "copied text").await;
        sqlx::query("UPDATE messages SET e2ee=1 WHERE id=$1")
            .bind(encrypted)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE messages SET fwd_source_id=$1, fwd_created_at=1 WHERE id=$2")
            .bind(timed)
            .bind(forwarded)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE messages SET expires_at=$1 WHERE id=$2")
            .bind(state.clock.unix() + 600)
            .bind(timed)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE messages SET reply_to=$1,media_id='private-upload-id',media_filename='secret.png' WHERE id=$2")
            .bind(timed).bind(b).execute(db).await.unwrap();
        let public = channel_rss(&app, id, "", StatusCode::OK).await;
        let guid = format!("rchat:{}:message:{a}", state.instance.id);
        let link = format!("/s/rchat/{id}/{a}/</link>");
        assert!(public.contains(&guid) && public.contains(&link));
        assert!(public.contains("first &amp;lt;img&amp;gt; [spoiler]"));
        assert!(public.find("second").unwrap() < public.find("first").unwrap());
        for hidden in [
            "timed text",
            "encrypted placeholder",
            "copied text",
            "hidden spoiler",
            "private-upload-id",
            "secret.png",
        ] {
            assert!(!public.contains(hidden), "{hidden}");
        }
        for (by, other) in [("carol", "alice"), ("alice", "carol")] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(by)
                .bind(other)
                .execute(db)
                .await
                .unwrap();
            let narrowed = channel_rss(&app, id, "carol", StatusCode::OK).await;
            assert!(narrowed.contains("second"));
            assert!(!narrowed.contains(&guid));
            sqlx::query("DELETE FROM blocks").execute(db).await.unwrap();
        }
        sqlx::query("UPDATE messages SET content='updated',edited_at=200 WHERE id=$1")
            .bind(a)
            .execute(db)
            .await
            .unwrap();
        let edited = channel_rss(&app, id, "", StatusCode::OK).await;
        assert!(edited.contains(&guid) && edited.contains(&link) && edited.contains("updated"));
        sqlx::query("DELETE FROM messages WHERE id=$1")
            .bind(a)
            .execute(db)
            .await
            .unwrap();
        let deleted = channel_rss(&app, id, "", StatusCode::OK).await;
        assert!(!deleted.contains(&guid));
        assert!(!deleted.contains("updated"));
        temp.done(state).await;
    }
}
