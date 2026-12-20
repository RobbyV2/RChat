use super::*;
use crate::api::test_util::{
    each_db,
    identity::{app, call, ok_body, register},
    site_sets,
};
use crate::clock::Clock;
use axum::Router;

const NOW: i64 = 1_800_000_000;
const DAY: i64 = 86400;

async fn setup(state: &AppState) -> (Router, String, String, String) {
    let http = app(state);
    let alice = register(&http, "alice").await;
    let bob = register(&http, "bob").await;
    site_sets(state, json!({"profile_visibility":"everyone"})).await;
    let made=ok_body(&http,"POST","/applications",&alice,json!({"kind":"oauth","name":"Reading list",
        "redirect_uris":["https://read.example/first"],"scopes":["openid","profile","friends"],"optional_scopes":["friends"]})).await;
    let id = made["client_id"].as_str().unwrap();
    (http, alice, bob, format!("/applications/{id}"))
}

async fn add_bob(http: &Router, alice: &str, bob: &str, path: &str, role: &str) -> i64 {
    let invited = ok_body(
        http,
        "POST",
        &format!("{path}/members"),
        alice,
        json!({"username":"bob","role":role}),
    )
    .await;
    assert_eq!(invited["status"], "applied");
    let inbox = ok_body(http, "GET", "/applications/invitations", bob, Value::Null).await;
    assert_eq!(inbox[0]["role"], role);
    assert_eq!(
        call(http, "GET", path, bob, Value::Null).await.0,
        StatusCode::NOT_FOUND
    );
    ok_body(
        http,
        "POST",
        &format!("{path}/invitation"),
        bob,
        json!({"accept":true}),
    )
    .await;
    let mine = ok_body(http, "GET", path, bob, Value::Null).await;
    assert_eq!(mine["application"]["role"], role);
    if role != "owner" {
        assert_eq!(mine["secrets"], json!([]));
    }
    mine["application"]["member_id"].as_i64().unwrap()
}

#[tokio::test]
async fn two_owners_cannot_remove_one_another_and_agree_per_field() {
    for (state, temp) in each_db("application_agreement").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, alice, bob, path) = setup(&state).await;
        let uid = add_bob(&http, &alice, &bob, &path, "owner").await;
        let remove = format!("{path}/members/{uid}");
        assert_eq!(
            call(&http, "DELETE", &remove, &alice, Value::Null).await.0,
            StatusCode::CONFLICT
        );
        let mut ids = vec![];
        for name in ["Coastal news", "Metro news"] {
            let proposal = ok_body(
                &http,
                "PATCH",
                &path,
                &alice,
                json!({"change":"name","name":name}),
            )
            .await;
            assert_eq!(proposal["status"], "open");
            ids.push(proposal["proposal_id"].as_i64().unwrap());
        }
        let direct = ok_body(
            &http,
            "PATCH",
            &path,
            &bob,
            json!({"change":"description","description":"Keep this text"}),
        )
        .await;
        assert_eq!(direct["status"], "applied");
        let items = ok_body(
            &http,
            "GET",
            &format!("{path}/proposals"),
            &bob,
            Value::Null,
        )
        .await;
        assert_eq!(items[0]["need"], 2);
        let vote = |id| format!("{path}/proposals/{id}/vote");
        let result = ok_body(&http, "POST", &vote(ids[0]), &bob, json!({"yes":true})).await;
        assert_eq!(result["status"], "applied");
        assert_eq!(
            call(&http, "POST", &vote(ids[1]), &bob, json!({"yes":true}))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let app = ok_body(&http, "GET", &path, &bob, Value::Null).await;
        assert_eq!(app["settings"]["name"], "Coastal news");
        assert_eq!(app["settings"]["description"], "Keep this text");
        ok_body(&http, "DELETE", &remove, &bob, Value::Null).await;
        let uid =
            ok_body(&http, "GET", &path, &alice, Value::Null).await["application"]["member_id"]
                .as_i64()
                .unwrap();
        assert_eq!(
            call(
                &http,
                "DELETE",
                &format!("{path}/members/{uid}"),
                &alice,
                Value::Null
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn developer_may_edit_description_but_cannot_propose_or_issue_a_secret() {
    for (state, temp) in each_db("application_developer").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, alice, bob, path) = setup(&state).await;
        let uid = add_bob(&http, &alice, &bob, &path, "developer").await;
        ok_body(
            &http,
            "PATCH",
            &path,
            &bob,
            json!({"change":"description","description":"Book notes"}),
        )
        .await;
        assert_eq!(
            call(
                &http,
                "PATCH",
                &path,
                &bob,
                json!({"change":"name","name":"Other notes"})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            call(
                &http,
                "POST",
                &format!("{path}/secrets"),
                &bob,
                json!({"reauth":{"password":"pw"}})
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        ok_body(
            &http,
            "DELETE",
            &format!("{path}/members/{uid}"),
            &alice,
            Value::Null,
        )
        .await;
        ok_body(
            &http,
            "POST",
            &format!("{path}/members"),
            &alice,
            json!({"username":"bob","role":"viewer"}),
        )
        .await;
        state.clock.advance(14 * DAY);
        proposals::sweep(&state).await.unwrap();
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM application_members WHERE state='invited'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(n, 0);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn single_owner_removals_are_restorable_once_and_secrets_are_replaced() {
    for (state, temp) in each_db("application_restores").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, alice, bob, path) = setup(&state).await;
        add_bob(&http, &alice, &bob, &path, "owner").await;
        let app = ok_body(&http, "GET", &path, &bob, Value::Null).await;
        let key = app["secrets"][0]["id"].as_str().unwrap();
        let proof = json!({"reauth":{"password":"pw"}});
        ok_body(
            &http,
            "DELETE",
            &format!("{path}/secrets/{key}"),
            &alice,
            proof.clone(),
        )
        .await;
        for data in [
            json!({"change":"remove_redirect","uri":"https://read.example/first"}),
            json!({"change":"remove_scope","scope":"friends"}),
            json!({"change":"pause"}),
        ] {
            let outcome = ok_body(&http, "PATCH", &path, &alice, data).await;
            assert_eq!(outcome["status"], "applied");
        }
        let list = format!("{path}/removals");
        let removed = ok_body(&http, "GET", &list, &bob, Value::Null).await;
        assert_eq!(removed.as_array().unwrap().len(), 4);
        for item in removed.as_array().unwrap() {
            let restore = format!("{list}/{}/restore", item["id"]);
            if item["removed"]["kind"] == "secret" {
                assert_eq!(
                    call(&http, "POST", &restore, &bob, json!({})).await.0,
                    StatusCode::UNAUTHORIZED
                );
                let body = ok_body(&http, "POST", &restore, &bob, proof.clone()).await;
                assert_ne!(body["replacement"]["id"], key);
                assert!(
                    body["replacement"]["secret"]
                        .as_str()
                        .unwrap()
                        .starts_with("rck_")
                );
            } else {
                ok_body(&http, "POST", &restore, &bob, json!({})).await;
            }
            assert_eq!(
                call(&http, "POST", &restore, &bob, json!({})).await.0,
                StatusCode::NOT_FOUND
            );
        }
        let app = ok_body(&http, "GET", &path, &alice, Value::Null).await;
        assert_eq!(app["application"]["paused"], false);
        assert_eq!(app["settings"]["optional_scopes"], json!(["friends"]));
        assert_eq!(
            app["settings"]["redirect_uris"],
            json!(["https://read.example/first"])
        );
        let notices: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM notices WHERE username='bob' AND kind='security'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert!(notices >= 4);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn only_appearance_changes_can_time_lock_and_a_suspension_forbids_silence() {
    for (state, temp) in each_db("application_time_locks").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, alice, bob, path) = setup(&state).await;
        add_bob(&http, &alice, &bob, &path, "owner").await;
        for data in [
            json!({"change":"name","name":"Fresh news"}),
            json!({"change":"add_redirect","uri":"https://read.example/new"}),
        ] {
            ok_body(&http, "PATCH", &path, &alice, data).await;
        }
        state.clock.advance(14 * DAY);
        proposals::sweep(&state).await.unwrap();
        let (name, redirects): (String, String) =
            sqlx::query_as("SELECT name,redirect_uris FROM applications")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(name, "Fresh news");
        assert!(!redirects.contains("/new"));
        let statuses: Vec<String> =
            sqlx::query_scalar("SELECT status FROM application_proposals ORDER BY id")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(statuses, vec!["applied", "expired"]);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn lapsed_owner_retains_control_and_silence_during_suspension_never_counts() {
    for (state, temp) in each_db("application_lapse").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, alice, bob, path) = setup(&state).await;
        add_bob(&http, &alice, &bob, &path, "owner").await;
        ok_body(
            &http,
            "PATCH",
            &path,
            &alice,
            json!({"change":"name","name":"Silent news"}),
        )
        .await;
        state.clock.advance(DAY);
        crate::sso::accounts::suspend(&state, "bob").await.unwrap();
        state.clock.advance(30 * DAY);
        proposals::sweep(&state).await.unwrap();
        let name: String = sqlx::query_scalar("SELECT name FROM applications")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(name, "Reading list");
        let status: String =
            sqlx::query_scalar("SELECT status FROM application_proposals WHERE change='name'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(status, "expired");
        let mut conn = state.db.acquire().await.unwrap();
        let id = path.strip_prefix("/applications/").unwrap();
        let people = members::roster(&mut conn, id).await.unwrap();
        let app = rchat_identity::owners::Application::new(&people);
        let uid = app.active_owners()[0].uid;
        use rchat_identity::owners::{Change, Refusal};
        assert_eq!(app.direct(uid, Change::Name), Ok(()));
        for change in [Change::OwnerAdd, Change::Delete, Change::SubjectGroup] {
            assert_eq!(app.direct(uid, change), Err(Refusal::NeedsAgreement));
        }
        drop(conn);
        crate::sso::accounts::unsuspend(&state, "bob")
            .await
            .unwrap();
        let n: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM application_members WHERE state='active'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(n, 2);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn orphan_application_pauses_then_retires_revoking_grants_and_holding_the_name() {
    for (state, temp) in each_db("application_orphan").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let (http, _, _, _) = setup(&state).await;
        sqlx::query("INSERT INTO grants(uid,app_id,kind,scopes,created_at,updated_at)
                SELECT u.uid,a.id,'application','openid',1,1 FROM applications a CROSS JOIN users u WHERE u.username='bob'")
            .execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO grant_tokens(key,grant_id,kind,scopes,created_at) SELECT 'example',id,'access','openid',1 FROM grants")
            .execute(&state.db).await.unwrap();
        crate::sso::accounts::suspend(&state, "alice")
            .await
            .unwrap();
        state.clock.advance(30 * DAY - 1);
        proposals::sweep(&state).await.unwrap();
        let paused = || {
            sqlx::query_scalar::<_, Option<String>>("SELECT paused_by FROM applications")
                .fetch_one(&state.db)
        };
        assert_eq!(paused().await.unwrap(), None);
        state.clock.advance(1);
        proposals::sweep(&state).await.unwrap();
        assert_eq!(paused().await.unwrap().as_deref(), Some("orphan"));
        state.clock.advance(150 * DAY);
        proposals::sweep(&state).await.unwrap();
        for query in [
            "SELECT deleted_at FROM applications",
            "SELECT revoked_at FROM grants",
            "SELECT revoked_at FROM grant_tokens",
            "SELECT revoked_at FROM application_secrets",
        ] {
            let ended: i64 = sqlx::query_scalar(query)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(ended, state.clock.unix());
        }
        let held: i64 = sqlx::query_scalar("SELECT MIN(held_until) FROM application_name_keys")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(held, state.clock.unix() + 30 * DAY);
        drop(http);
        temp.done(state).await;
    }
}
