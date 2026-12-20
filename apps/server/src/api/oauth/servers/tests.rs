use super::*;
use crate::api::{
    oauth::{
        authorize::tests::{
            URI, VERIFIER, fields, json_response, parameter, pin, request_path, send, setup,
        },
        keys,
        token::tests::signed_in,
    },
    test_util::{
        add_member, each_db, each_db_one_connection,
        identity::{call, ok_body},
    },
};
use serde_json::json;
use url::Url;

async fn room(state: &AppState, name: &str, member: bool) -> i64 {
    let db = &state.db;
    sqlx::query("INSERT INTO servers(name,display_name,created_at) VALUES($1,$1,0)")
        .bind(name)
        .execute(db)
        .await
        .unwrap();
    if member {
        add_member(db, name, "alice", 1, 0, 42).await;
    }
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES($1,'general',0) RETURNING id",
    )
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn only_the_selected_servers_and_the_accounts_own_membership_are_visible() {
    for (state, temp) in each_db_one_connection("app_servers").await {
        let state = pin(state);
        let (http, session, _, _, tokens) = signed_in(&state).await;
        let token = tokens["access_token"].as_str().unwrap();
        room(&state, "lobby", true).await;
        room(&state, "other", true).await;
        let path = "/oauth/servers";
        for denied in [&session, token] {
            assert_eq!(
                call(&http, "GET", path, denied, json!({})).await.0,
                StatusCode::FORBIDDEN
            );
        }
        for query in [
            "UPDATE grants SET scopes='openid profile servers',servers='[\"lobby\"]'",
            "UPDATE grant_tokens SET scopes='openid profile servers servers.members.read'",
        ] {
            sqlx::query(query).execute(&state.db).await.unwrap();
        }
        let list = ok_body(&http, "GET", path, token, json!({})).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["key"], "lobby");
        assert_eq!(list[0]["owner"], false);
        let member = "/oauth/servers/lobby/member";
        assert_eq!(
            call(&http, "GET", member, token, json!({})).await.0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE grants SET scopes='openid profile servers servers.members.read'")
            .execute(&state.db)
            .await
            .unwrap();
        let info = ok_body(&http, "GET", member, token, json!({})).await;
        assert_eq!(info["joined"], 42);
        assert_eq!(info["is_admin"], true);
        assert!(info.get("is_site_admin").is_none());
        assert_eq!(
            call(
                &http,
                "GET",
                "/oauth/servers/other/member",
                token,
                json!({})
            )
            .await,
            call(
                &http,
                "GET",
                "/oauth/servers/absent/member",
                token,
                json!({})
            )
            .await
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_application_joins_as_an_ordinary_member_and_budget_refusals_roll_back() {
    for (state, temp) in each_db("app_joins").await {
        let state = pin(state);
        let (http, session, _, _, tokens) = signed_in(&state).await;
        let token = tokens["access_token"].as_str().unwrap();
        room(&state, "lobby", false).await;
        room(&state, "other", false).await;
        for query in [
            "UPDATE grants SET scopes='openid profile servers servers.join',servers='[]',joins='[\"lobby\"]'",
            "UPDATE grant_tokens SET scopes='openid profile servers servers.join'",
        ] {
            sqlx::query(query).execute(&state.db).await.unwrap();
        }
        let id: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE kind='application'")
            .fetch_one(&state.db)
            .await
            .unwrap();
        let narrow = format!("/me/grants/{id}");
        assert_eq!(
            call(&http, "PATCH", &narrow, &session, json!({"joins":[]}))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(&http, "POST", "/servers/other/join", token, json!({}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let path = "/servers/lobby/join";
        let result = call(&http, "POST", path, token, json!({})).await;
        assert_eq!(result.0, StatusCode::NO_CONTENT, "{result:?}");
        let list = ok_body(&http, "GET", "/oauth/servers", token, json!({})).await;
        assert_eq!(list[0]["key"], "lobby");
        let _ = ok_body(&http, "POST", "/servers/lobby/leave", token, json!({})).await;
        sqlx::query("UPDATE application_joins SET count=10")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            call(&http, "POST", path, token, json!({})).await.0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM members WHERE username='alice' AND server='lobby'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(count, 0);
        sqlx::query("UPDATE application_joins SET day=day-1")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            call(&http, "POST", path, token, json!({})).await.0,
            StatusCode::NO_CONTENT
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_webhook_is_made_only_once_at_exchange_and_removal_obeys_the_accounts_choice() {
    for (state, temp) in each_db_one_connection("app_webhook").await {
        let state = pin(state);
        keys::initialize(&state, None, None).await.unwrap();
        let (http, session, _, _) = setup(&state, false).await;
        let channel = room(&state, "lobby", true).await;
        for (name, remove) in [("Weekly notes", false), ("Weekly calendar", true)] {
            let made=ok_body(&http,"POST","/applications",&session,json!({"kind":"oauth","name":name,"redirect_uris":[URI],"scopes":["openid","profile","webhook.incoming"]})).await;
            let client = made["client_id"].as_str().unwrap();
            let secret = made["client_secret"].as_str().unwrap();
            let query = fields(client).replace("friends", "webhook.incoming");
            let path = request_path(&send(&http, "/oauth/authorize", Some(&query), None).await);
            let response=ok_body(&http,"POST",&format!("{path}/decision"),&session,json!({"approve":true,"scopes":["openid","profile","webhook.incoming"],"webhook":{"server":"lobby","channel":channel},"reauth":{"password":"pw"}})).await;
            let target: Url = response["redirect_to"].as_str().unwrap().parse().unwrap();
            let code = parameter(&target, "code");
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM webhooks WHERE name=$1")
                .bind(name)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(n, 0);
            let exchange = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs([
                    ("grant_type", "authorization_code"),
                    ("code", &code),
                    ("redirect_uri", URI),
                    ("code_verifier", VERIFIER),
                ])
                .finish();
            let tokens = json_response(
                send(
                    &http,
                    "/oauth/token",
                    Some(&exchange),
                    Some((client, secret)),
                )
                .await,
            )
            .await;
            let hook = &tokens["webhook"];
            assert_eq!(
                hook["channel"],
                channel,
                "{:?}",
                tokens.get("error_description")
            );
            assert_eq!(hook["server"], "lobby");
            assert!(
                hook["url"]
                    .as_str()
                    .unwrap()
                    .starts_with("https://chat.example/api/v1/webhooks/")
            );
            let replay = json_response(
                send(
                    &http,
                    "/oauth/token",
                    Some(&exchange),
                    Some((client, secret)),
                )
                .await,
            )
            .await;
            assert_eq!(replay["error"], "invalid_grant");
            let id: i64 = sqlx::query_scalar("SELECT id FROM grants WHERE app_id=$1")
                .bind(client)
                .fetch_one(&state.db)
                .await
                .unwrap();
            let path = format!("/me/grants/{id}?webhooks={remove}");
            let _ = ok_body(&http, "DELETE", &path, &session, json!({})).await;
            let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM webhooks WHERE name=$1")
                .bind(name)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(n, if remove { 0 } else { 1 });
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn silent_consent_cannot_broaden_join_access_or_issue_a_webhook() {
    for (state, temp) in each_db_one_connection("app_silent_joins").await {
        let state = pin(state);
        let (http, session, _, _) = setup(&state, false).await;
        let made = ok_body(
            &http,
            "POST",
            "/applications",
            &session,
            json!({
                "kind":"oauth","name":"Show events","redirect_uris":[URI],
                "scopes":["openid","profile","servers.join","webhook.incoming"]
            }),
        )
        .await;
        let client = made["client_id"].as_str().unwrap();
        for (scope, suffix, joins) in [
            ("servers.join", "&join_servers=lobby", vec!["lobby"]),
            ("servers.join", "&prompt=none", vec![]),
            ("webhook.incoming", "&prompt=none", vec![]),
        ] {
            let query = fields(client).replace("friends", scope) + suffix;
            let path = request_path(&send(&http, "/oauth/authorize", Some(&query), None).await);
            let screen = ok_body(&http, "GET", &path, &session, json!({})).await;
            assert_eq!(screen["covered"], false);
            let response = ok_body(
                &http,
                "POST",
                &format!("{path}/decision"),
                &session,
                json!({
                    "approve":true,"scopes":["openid","profile",scope],"joins":joins,
                    "reauth":{"password":"pw"}
                }),
            )
            .await;
            let target: Url = response["redirect_to"].as_str().unwrap().parse().unwrap();
            if suffix == "&prompt=none" {
                assert_eq!(parameter(&target, "error"), "consent_required");
            } else {
                assert!(!parameter(&target, "code").is_empty());
            }
        }
        let joins: String = sqlx::query_scalar("SELECT joins FROM grants WHERE app_id=$1")
            .bind(client)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(joins, r#"["lobby"]"#);
        drop(http);
        temp.done(state).await;
    }
}
