use super::*;

fn path(id: i64, kind: &str) -> String {
    format!("/profile-posts/{id}/reactions/{kind}")
}

const BOOKMARKS: &str = "/me/posts/saved/bookmark";
const FAVOURITES: &str = "/me/posts/saved/favourite";

#[tokio::test]
async fn reaction_writes_are_idempotent_and_bookmarks_are_personal() {
    for (state, temp) in each_db("profile_reactions").await {
        let app = setup(&state).await;
        let id = post(&app, "alice", "hello", "public").await;
        let link = format!("{POSTS}/{id}");
        for kind in ["favourite", "boost", "bookmark"] {
            let url = path(id, kind);
            for method in ["PUT", "DELETE"] {
                assert_eq!(
                    call(&app, method, &url, "", Value::Null).await.0,
                    StatusCode::UNAUTHORIZED
                );
            }
            for _ in 0..2 {
                ok_body(&app, "PUT", &url, "bob", Value::Null).await;
            }
        }
        assert_eq!(
            call(&app, "PUT", &path(id, "other"), "bob", Value::Null)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&app, "GET", BOOKMARKS, "", Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            call(&app, "GET", "/me/posts/saved/boost", "bob", Value::Null)
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        for name in ["bob", "alice", "carol", ""] {
            let post = get(&app, &link, name).await;
            let stats = &post["stats"];
            assert_eq!(stats["boosts"], 1);
            assert_eq!(stats["favourites"], 1);
            for flag in ["boosted", "favourited", "bookmarked"] {
                assert_eq!(stats[flag], name == "bob");
            }
            assert!(stats.get("bookmarks").is_none());
            if !name.is_empty() {
                for list in [BOOKMARKS, FAVOURITES] {
                    assert_eq!(
                        ids(&get(&app, list, name).await),
                        if name == "bob" { vec![id] } else { vec![] }
                    );
                }
            }
        }
        let notices: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM profile_post_notices WHERE post_id=$1 ORDER BY kind",
        )
        .bind(id)
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(notices, ["boost", "favourite"]);
        ok_body(&app, "PUT", &path(id, "favourite"), "carol", Value::Null).await;
        for kind in ["favourite", "boost", "bookmark"] {
            for _ in 0..2 {
                ok_body(&app, "DELETE", &path(id, kind), "bob", Value::Null).await;
            }
        }
        let stats = &get(&app, &link, "bob").await["stats"];
        assert_eq!(stats["favourites"], 1);
        assert_eq!(stats["boosts"], 0);
        assert_eq!(stats["favourited"], false);
        assert_eq!(stats["bookmarked"], false);
        assert_eq!(stats["boosted"], false);
        assert_eq!(get(&app, &link, "carol").await["stats"]["favourited"], true);
        ok_body(
            &app,
            "DELETE",
            &format!("/me/posts/{id}"),
            "alice",
            Value::Null,
        )
        .await;
        assert!(
            sqlx::query("SELECT 1 FROM profile_post_reactions")
                .fetch_optional(&state.db)
                .await
                .unwrap()
                .is_none()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn saved_pages_keep_save_order_and_recheck_current_visibility() {
    for (state, temp) in each_db("profile_reactions_saved").await {
        let app = setup(&state).await;
        let first = post(&app, "alice", "first", "profile").await;
        let hidden = post(&app, "carol", "unavailable", "public").await;
        let own = post(&app, "bob", "mine", "private").await;
        let private = post(&app, "alice", "secret", "private").await;
        for kind in ["bookmark", "favourite", "boost"] {
            assert_eq!(
                call(&app, "PUT", &path(private, kind), "bob", Value::Null)
                    .await
                    .0,
                StatusCode::NOT_FOUND
            );
        }
        for id in [own, hidden, first, own] {
            ok_body(&app, "PUT", &path(id, "bookmark"), "bob", Value::Null).await;
        }
        assert_eq!(
            ids(&get(&app, BOOKMARKS, "bob").await),
            [first, hidden, own]
        );
        sqlx::query("INSERT INTO privacy(username,profile) VALUES('carol','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        let page = get(&app, &format!("{BOOKMARKS}?limit=1"), "bob").await;
        assert_eq!(ids(&page), [first]);
        let before = page["next_before"].as_i64().unwrap();
        ok_body(&app, "DELETE", &path(first, "bookmark"), "bob", Value::Null).await;
        let rest = get(&app, &format!("{BOOKMARKS}?before={before}"), "bob").await;
        assert_eq!(ids(&rest), [own]);
        assert!(rest["next_before"].is_null());
        // Cleanup must not reveal whether the original still exists.
        for id in [hidden, private, i64::MAX] {
            ok_body(&app, "DELETE", &path(id, "bookmark"), "bob", Value::Null).await;
        }
        setting(&state.db, "post_bookmarks", "0").await;
        assert_eq!(
            call(&app, "GET", BOOKMARKS, "bob", Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(&app, "PUT", &path(first, "bookmark"), "bob", Value::Null)
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        ok_body(&app, "DELETE", &path(own, "bookmark"), "bob", Value::Null).await;
        setting(&state.db, "post_bookmarks", "1").await;
        assert!(ids(&get(&app, BOOKMARKS, "bob").await).is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn boosts_add_only_still_public_posts_by_visible_accounts() {
    for (state, temp) in each_db("profile_reactions_boosts").await {
        let app = setup(&state).await;
        let id = post(&app, "alice", "public", "public").await;
        let signed = post(&app, "alice", "members", "profile").await;
        let boost = path(id, "boost");
        assert_eq!(
            call(&app, "PUT", &path(signed, "boost"), "bob", Value::Null)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        ok_body(&app, "PUT", "/users/bob/follow", "carol", Value::Null).await;
        ok_body(&app, "PUT", &boost, "bob", Value::Null).await;
        let result = get(&app, FEED, "carol").await;
        assert_eq!(ids(&result), [id]);
        assert_eq!(result["posts"][0]["author"]["username"], "alice");
        assert_eq!(result["posts"][0]["boosted_by"]["username"], "bob");
        assert!(result["posts"][0]["boosted_at"].is_i64());
        let mut public = [super::super::public_item(&state, None, id).await.unwrap()];
        super::super::reactions::annotate_boosts(&state, None, &mut public)
            .await
            .unwrap();
        assert_eq!(public[0].boosted_by.as_ref().unwrap().username, "bob");
        for (blocker, blocked) in [
            ("alice", "bob"),
            ("bob", "alice"),
            ("carol", "alice"),
            ("bob", "carol"),
        ] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(blocker)
                .bind(blocked)
                .execute(&state.db)
                .await
                .unwrap();
            assert!(ids(&get(&app, FEED, "carol").await).is_empty());
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
        }
        for name in ["alice", "bob"] {
            sqlx::query("INSERT INTO privacy(username,profile) VALUES($1,'friends')")
                .bind(name)
                .execute(&state.db)
                .await
                .unwrap();
            assert!(ids(&get(&app, FEED, "carol").await).is_empty());
            assert_eq!(
                call(&app, "PUT", &boost, "bob", Value::Null).await.0,
                StatusCode::NOT_FOUND
            );
            sqlx::query("DELETE FROM privacy WHERE username=$1")
                .bind(name)
                .execute(&state.db)
                .await
                .unwrap();
        }
        ok_body(&app, "PUT", FOLLOW, "carol", Value::Null).await;
        assert_eq!(ids(&get(&app, FEED, "carol").await), [signed, id]);
        ok_body(&app, "DELETE", FOLLOW, "carol", Value::Null).await;
        ok_body(
            &app,
            "PATCH",
            &format!("/me/posts/{id}"),
            "alice",
            json!({"audience":"profile"}),
        )
        .await;
        assert!(ids(&get(&app, FEED, "carol").await).is_empty());
        ok_body(&app, "DELETE", &boost, "bob", Value::Null).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn mutes_filter_both_boost_names_only_in_the_viewers_timelines() {
    use crate::api::social_feed::FeedKind;

    for (state, temp) in each_db("profile_reaction_mutes").await {
        let app = setup(&state).await;
        account(&state, "dave", "dave").await;
        let carol = crate::db::get_user(&state.db, "carol")
            .await
            .unwrap()
            .unwrap();
        let id = post(&app, "alice", "original", "public").await;
        for actor in ["dave", "bob"] {
            ok_body(
                &app,
                "PUT",
                &format!("/users/{actor}/follow"),
                "carol",
                Value::Null,
            )
            .await;
            ok_body(&app, "PUT", &path(id, "boost"), actor, Value::Null).await;
        }
        for kind in ["favourite", "bookmark"] {
            ok_body(&app, "PUT", &path(id, kind), "carol", Value::Null).await;
        }
        let local = |viewer| super::super::candidates(&state, viewer, None, 20, FeedKind::Local);
        let bob = "/me/posts/muted/bob";
        let dave = "/me/posts/muted/dave";
        let alice = "/me/posts/muted/alice";
        ok_body(&app, "PUT", bob, "carol", Value::Null).await;
        let page = get(&app, FEED, "carol").await;
        assert_eq!(ids(&page), [id]);
        assert_eq!(page["posts"][0]["boosted_by"]["username"], "dave");
        let public = local(Some(&carol)).await.unwrap();
        assert_eq!(public[0].boosted_by.as_ref().unwrap().username, "dave");
        ok_body(&app, "PUT", dave, "carol", Value::Null).await;
        assert!(ids(&get(&app, FEED, "carol").await).is_empty());
        let public = local(Some(&carol)).await.unwrap();
        assert_eq!(public[0].id, id);
        assert!(public[0].boosted_by.is_none() && public[0].boosted_at.is_none());
        assert_eq!(
            local(None).await.unwrap()[0]
                .boosted_by
                .as_ref()
                .unwrap()
                .username,
            "bob"
        );

        ok_body(&app, "DELETE", bob, "carol", Value::Null).await;
        ok_body(&app, "PUT", alice, "carol", Value::Null).await;
        assert!(ids(&get(&app, FEED, "carol").await).is_empty());
        assert!(local(Some(&carol)).await.unwrap().is_empty());
        for path in [BOOKMARKS, FAVOURITES, POSTS] {
            assert_eq!(ids(&get(&app, path, "carol").await), [id]);
        }
        let direct = get(&app, &format!("{POSTS}/{id}"), "carol").await;
        assert_eq!(direct["stats"]["boosts"], 2);
        assert_eq!(direct["stats"]["favourited"], true);
        assert_eq!(direct["stats"]["bookmarked"], true);
        ok_body(&app, "DELETE", alice, "carol", Value::Null).await;
        assert_eq!(
            get(&app, FEED, "carol").await["posts"][0]["boosted_by"]["username"],
            "bob"
        );
        temp.done(state).await;
    }
}
