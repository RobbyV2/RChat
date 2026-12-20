use crate::api::{
    oauth::{authorize::tests::pin, principal, token::tests::signed_in},
    test_util::{
        each_db, each_db_one_connection,
        identity::{call, ok_body, register},
        site_sets,
    },
};
use axum::http::StatusCode;
use rchat_identity::codes::SecretKind;
use serde_json::json;

#[tokio::test]
async fn grant_management_is_private_and_can_only_narrow_access() {
    for (state, temp) in each_db_one_connection("narrow_grant").await {
        let state = pin(state);
        let (http, session, app, _, tokens) = signed_in(&state).await;
        let access = tokens["access_token"].as_str().unwrap();
        let bob = register(&http, "bob").await;
        let grants = ok_body(&http, "GET", "/me/grants", &session, json!({})).await;
        assert_eq!(grants.as_array().unwrap().len(), 1);
        assert_eq!(grants[0]["application"]["id"], app);
        assert_eq!(grants[0]["devices"], 1);
        assert_eq!(grants[0]["scopes"], json!(["openid", "profile", "friends"]));
        let id = grants[0]["id"].as_i64().unwrap();
        let path = format!("/me/grants/{id}");
        assert_eq!(
            ok_body(&http, "GET", "/me/grants", &bob, json!({})).await,
            json!([])
        );
        assert_eq!(
            call(&http, "GET", "/me/grants", access, json!({})).await.0,
            StatusCode::FORBIDDEN
        );
        for (method, url) in [
            ("PATCH", path.clone()),
            ("DELETE", path.clone()),
            ("POST", format!("{path}/sign_out")),
            ("GET", format!("{path}/activity")),
        ] {
            assert_eq!(
                call(&http, method, &url, &bob, json!({})).await.0,
                StatusCode::NOT_FOUND
            );
        }
        for body in [
            json!({"servers":["other"]}),
            json!({"joins":["lobby"]}),
            json!({"scopes":["openid"]}),
            json!({"scopes":["openid","profile","messages.read"]}),
        ] {
            assert_eq!(
                call(&http, "PATCH", &path, &session, body).await.0,
                StatusCode::BAD_REQUEST
            );
        }
        let smaller = ok_body(
            &http,
            "PATCH",
            &path,
            &session,
            json!({"scopes":["openid","profile"]}),
        )
        .await;
        assert_eq!(smaller["scopes"], json!(["openid", "profile"]));
        let prior: Vec<String> =
            sqlx::query_scalar("SELECT scopes FROM grant_tokens WHERE grant_id=$1")
                .bind(id)
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(prior, vec!["openid profile", "openid profile"]);
        let denied = call(
            &http,
            "PATCH",
            &path,
            &session,
            json!({"scopes":["openid","profile","friends"]}),
        )
        .await;
        assert_eq!(denied.0, StatusCode::BAD_REQUEST);
        let caller = principal::resolve(&state, access, SecretKind::Access)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !caller
                .user
                .principal
                .grant()
                .unwrap()
                .scopes
                .contains("friends")
        );
        ok_body(
            &http,
            "POST",
            &format!("{path}/sign_out"),
            &session,
            json!({}),
        )
        .await;
        let retained = ok_body(&http, "GET", "/me/grants", &session, json!({})).await;
        assert_eq!(retained[0]["devices"], 0);
        assert!(
            principal::resolve(&state, access, SecretKind::Access)
                .await
                .unwrap()
                .is_none()
        );
        site_sets(&state, json!({"oauth_provider":false})).await;
        ok_body(&http, "DELETE", &path, &session, json!({})).await;
        assert_eq!(
            ok_body(&http, "GET", "/me/grants", &session, json!({})).await,
            json!([])
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn removing_a_grant_ends_all_credentials_and_only_that_accounts_application_access() {
    for (state, temp) in each_db("remove_grant").await {
        let state = pin(state);
        let (http, session, app, _, tokens) = signed_in(&state).await;
        let id: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE app_id=$1")
            .bind(&app)
            .fetch_one(&state.db)
            .await
            .unwrap();
        let path = format!("/me/grants/{id}");
        let now = state.clock.unix();
        for i in 0..102 {
            sqlx::query("INSERT INTO grant_activity(grant_id,at,action,place,target) VALUES($1,$2,'post','lobby',$3)")
                .bind(id).bind(now).bind(i.to_string()).execute(&state.db).await.unwrap();
        }
        sqlx::query("INSERT INTO grant_activity(grant_id,at,action) VALUES($1,$2,'expired')")
            .bind(id)
            .bind(now - 91 * 86400)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO grant_reads(grant_id,day,scope,count) VALUES($1,$2,'profile',5)")
            .bind(id)
            .bind(now / 86400)
            .execute(&state.db)
            .await
            .unwrap();
        let activity = ok_body(
            &http,
            "GET",
            &format!("{path}/activity"),
            &session,
            json!({}),
        )
        .await;
        assert_eq!(activity["writes"].as_array().unwrap().len(), 100);
        assert_eq!(activity["writes"][0]["target"], "101");
        assert_eq!(activity["reads"][0]["count"], 5);
        let cursor = activity["before"].as_i64().unwrap();
        let older = ok_body(
            &http,
            "GET",
            &format!("{path}/activity?before={cursor}"),
            &session,
            json!({}),
        )
        .await;
        assert_eq!(older["writes"].as_array().unwrap().len(), 2);
        assert_eq!(older["writes"][1]["target"], "0");
        let access = tokens["access_token"].as_str().unwrap();
        assert_eq!(
            call(&http, "GET", &format!("{path}/activity"), access, json!({}))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        ok_body(&http, "DELETE", &path, &session, json!({})).await;
        assert!(
            principal::resolve(&state, access, SecretKind::Access)
                .await
                .unwrap()
                .is_none()
        );
        for query in [
            "SELECT COUNT(*) FROM grant_tokens WHERE grant_id=$1 AND revoked_at IS NULL",
            "SELECT COUNT(*) FROM grant_sessions WHERE grant_id=$1 AND ended_at IS NULL",
        ] {
            let remaining: i64 = sqlx::query_scalar(query)
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(remaining, 0);
        }
        assert_eq!(
            ok_body(&http, "GET", "/me/grants", &session, json!({})).await,
            json!([])
        );
        drop(http);
        temp.done(state).await;
    }
}
