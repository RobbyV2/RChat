use super::*;
use crate::api::{
    oauth::{authorize::tests::pin, token::tests::signed_in},
    test_util::{
        each_db,
        identity::{app, call, ok_body, register},
        site_sets,
    },
};
use axum::Router;

async fn reviewer(http: &Router, state: &AppState) -> String {
    let session = register(http, "riley").await;
    sqlx::query("UPDATE users SET is_site_admin=CASE WHEN username='riley' THEN 1 ELSE 0 END")
        .execute(&state.db)
        .await
        .unwrap();
    session
}

#[tokio::test]
async fn reviews_follow_owner_requests_and_hide_the_reviewer() {
    for (state, temp) in each_db("moderation_request").await {
        let state = pin(state);
        let http = app(&state);
        let owner = register(&http, "alex").await;
        let staff = reviewer(&http, &state).await;
        let made = ok_body(
            &http,
            "POST",
            "/applications",
            &owner,
            json!({"kind":"oauth","name":"Almanac"}),
        )
        .await;
        let id = made["client_id"].as_str().unwrap();
        let edit = format!("/applications/{id}");
        let review = format!("{edit}/admin_request");
        let mark = format!("/admin/applications/{id}/may_ask_admin");
        let pending = "/admin/applications?filter=pending";
        assert_eq!(
            call(&http, "POST", &review, &staff, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ok_body(&http, "GET", &review, &owner, Value::Null).await,
            json!({"status":"none"})
        );
        for _ in 0..2 {
            assert_eq!(
                ok_body(&http, "POST", &review, &owner, Value::Null).await,
                json!({"status":"pending"})
            );
        }
        let queue = ok_body(&http, "GET", pending, &staff, Value::Null).await;
        assert_eq!(queue[0]["id"], id);
        assert_eq!(queue[0]["admin_requested"], true);
        ok_body(
            &http,
            "PATCH",
            &edit,
            &owner,
            json!({"change":"name","name":"Seasons"}),
        )
        .await;
        assert_eq!(
            ok_body(&http, "GET", pending, &staff, Value::Null).await,
            json!([])
        );
        assert_eq!(
            call(&http, "POST", &mark, &staff, Value::Null).await.0,
            StatusCode::CONFLICT
        );
        for (method, answer) in [
            ("DELETE", "declined"),
            ("POST", "approved"),
            ("DELETE", "withdrawn"),
        ] {
            if answer != "withdrawn" {
                ok_body(&http, "POST", &review, &owner, Value::Null).await;
            }
            ok_body(&http, method, &mark, &staff, Value::Null).await;
            assert_eq!(
                ok_body(&http, "GET", &review, &owner, Value::Null).await,
                json!({"status":answer})
            );
        }
        let events = ok_body(&http, "GET", &format!("{edit}/audit"), &owner, Value::Null).await;
        assert_eq!(
            events
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["action"] == "admin.request")
                .count(),
            3
        );
        assert!(!events.to_string().contains("riley"));
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM instance_audit WHERE actor='riley' AND action='application.may_ask_admin' AND target=$1").bind(id).fetch_one(&state.db).await.unwrap();
        assert_eq!(count, 3);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn moderation_is_session_only_and_never_restores_a_removed_grant() {
    for (state, temp) in each_db("application_moderation").await {
        let state = pin(state);
        let (http, owner, id, secret, tokens) = signed_in(&state).await;
        let staff = reviewer(&http, &state).await;
        let _other = register(&http, "drew").await;
        let detail = format!("/admin/applications/{id}");
        let path = format!("{detail}/moderate");
        let edit = format!("/applications/{id}");
        assert_eq!(
            call(&http, "GET", &detail, &owner, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&http, "POST", &path, &owner, json!({"action":"pause"}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(
                &http,
                "POST",
                &path,
                tokens["access_token"].as_str().unwrap(),
                json!({"action":"verify"})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        let info = ok_body(&http, "GET", &detail, &staff, Value::Null).await;
        assert_eq!(info["owners"][0]["username"], "alice");
        assert!(!info.to_string().contains(&secret));
        let mut changes = state.hub.subscribe();
        let mut grant_changes = || {
            std::iter::from_fn(|| changes.try_recv().ok())
                .filter_map(|event| match event {
                    crate::ws::WsEvent::GrantsChanged { username } => Some(username),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        ok_body(&http, "POST", &path, &staff, json!({"action":"pause"})).await;
        assert_eq!(grant_changes(), ["alice"]);
        assert_eq!(
            call(&http, "PATCH", &edit, &owner, json!({"change":"resume"}))
                .await
                .0,
            StatusCode::CONFLICT
        );
        let events = ok_body(&http, "GET", &format!("{edit}/audit"), &owner, Value::Null).await;
        assert_eq!(events[0]["action"], "site.pause");
        assert!(events[0]["actor"].is_null());
        assert!(!events.to_string().contains("riley"));
        for action in ["resume", "verify"] {
            ok_body(&http, "POST", &path, &staff, json!({"action":action})).await;
        }
        assert_eq!(
            ok_body(&http, "GET", &edit, &owner, Value::Null).await["application"]["verified"],
            true
        );
        for enabled in [false, true] {
            ok_body(
                &http,
                "POST",
                &path,
                &staff,
                json!({"action":"permission","scope":"friends","enabled":enabled}),
            )
            .await;
            if !enabled {
                assert_eq!(grant_changes(), ["alice"]);
            }
            let info = ok_body(&http, "GET", &detail, &staff, Value::Null).await;
            assert_eq!(
                info["scopes_off"],
                if enabled {
                    json!([])
                } else {
                    json!(["friends"])
                }
            );
            let scopes: Vec<String> = sqlx::query_scalar(
                "SELECT scopes FROM grant_tokens UNION ALL SELECT scopes FROM grants",
            )
            .fetch_all(&state.db)
            .await
            .unwrap();
            assert!(
                !scopes.is_empty()
                    && scopes
                        .iter()
                        .all(|s| !s.split_ascii_whitespace().any(|word| word == "friends"))
            );
        }
        ok_body(
            &http,
            "POST",
            &path,
            &staff,
            json!({"action":"assign_owner","username":"drew"}),
        )
        .await;
        let info = ok_body(&http, "GET", &detail, &staff, Value::Null).await;
        let uid = &info["owners"][1]["uid"];
        assert_eq!(info["owners"][1]["username"], "drew");
        assert_eq!(
            ok_body(&http, "GET", &edit, &owner, Value::Null).await["application"]["verified"],
            false
        );
        let remove = json!({"action":"remove_lapsed_owner","uid":uid});
        assert_eq!(
            call(&http, "POST", &path, &staff, remove.clone()).await.0,
            StatusCode::CONFLICT
        );
        sqlx::query("UPDATE application_members SET state='lapsed' WHERE app_id=$1 AND uid=$2")
            .bind(&id)
            .bind(uid.as_i64().unwrap())
            .execute(&state.db)
            .await
            .unwrap();
        ok_body(&http, "POST", &path, &staff, remove).await;
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM notices WHERE username='drew' AND text LIKE 'The site removed%'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(count, 1);
        ok_body(&http, "POST", &path, &staff, json!({"action":"delete"})).await;
        assert_eq!(grant_changes(), ["alice"]);
        assert_eq!(
            call(&http, "GET", &detail, &staff, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM grants WHERE app_id=$1 AND revoked_at IS NULL",
        )
        .bind(&id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(count, 0);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn application_reports_have_a_distinct_target_and_only_reach_the_instance() {
    for (state, temp) in each_db("application_reports").await {
        let state = pin(state);
        let http = app(&state);
        let owner = register(&http, "alex").await;
        let staff = reviewer(&http, &state).await;
        let user = register(&http, "drew").await;
        site_sets(
            &state,
            json!({"instance_reports":true,"server_reports":true}),
        )
        .await;
        let made = ok_body(
            &http,
            "POST",
            "/applications",
            &owner,
            json!({"kind":"oauth","name":"Weather map"}),
        )
        .await;
        let id = made["client_id"].as_str().unwrap();
        let report =
            |to| json!({"to":to,"reason":"spam","target":{"kind":"application","application":id}});
        assert_eq!(
            call(&http, "POST", "/reports", &user, report("server"))
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        let filed = ok_body(&http, "POST", "/reports", &user, report("instance")).await;
        let path = format!("/reports/{}", filed["id"]);
        assert_eq!(
            call(&http, "GET", &path, &owner, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        let detail = ok_body(&http, "GET", &path, &staff, Value::Null).await;
        assert_eq!(detail["report"]["target_kind"], "application");
        assert_eq!(detail["report"]["target_key"], format!("a:{id}"));
        assert_eq!(detail["report"]["form"], "application");
        assert_eq!(detail["snapshot"]["application"], "Weather map");
        assert_eq!(
            call(&http, "POST", "/reports", &user, report("instance"))
                .await
                .0,
            StatusCode::TOO_MANY_REQUESTS
        );
        let info = ok_body(
            &http,
            "GET",
            &format!("/admin/applications/{id}"),
            &staff,
            Value::Null,
        )
        .await;
        assert_eq!(info["reports"], 1);
        assert_eq!(info["application"]["id"], id);
        assert_eq!(info["application"]["grants"], 0);
        assert_eq!(info["application"]["admin_requested"], false);
        let list = ok_body(
            &http,
            "GET",
            "/admin/reports?form=application",
            &staff,
            Value::Null,
        )
        .await;
        assert_eq!(list[0]["id"], filed["id"]);
        assert_eq!(
            ok_body(
                &http,
                "GET",
                "/admin/reports?form=server",
                &staff,
                Value::Null
            )
            .await,
            json!([])
        );
        drop(http);
        temp.done(state).await;
    }
}
