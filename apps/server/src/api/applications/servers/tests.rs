use super::*;
use crate::api::test_util::{
    add_member, each_db_one_connection,
    identity::{app, call, ok_body, register},
};
use axum::Router;

async fn setup(state: &AppState) -> (Router, String, String, String, String) {
    let http = app(state);
    let owner = register(&http, "lee").await;
    let manager = register(&http, "fran").await;
    let outsider = register(&http, "sam").await;
    sqlx::query("UPDATE users SET is_site_admin=CASE WHEN username='sam' THEN 1 ELSE 0 END")
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO servers(name,display_name,created_at) VALUES('club','Club',0)")
        .execute(&state.db)
        .await
        .unwrap();
    for name in ["lee", "fran"] {
        add_member(&state.db, "club", name, 1, 0, 42).await;
    }
    let made = ok_body(
        &http,
        "POST",
        "/applications",
        &owner,
        json!({"kind":"oauth","name":"Local weather"}),
    )
    .await;
    let id = made["client_id"].as_str().unwrap().to_owned();
    (http, owner, manager, outsider, id)
}

#[tokio::test]
async fn one_server_vote_needs_a_manager_who_has_no_owner_vote() {
    for (state, temp) in each_db_one_connection("application_seat_vote").await {
        let (http, owner, manager, staff, id) = setup(&state).await;
        let application = format!("/applications/{id}");
        let seat = format!("/servers/club/app_seats/{id}");
        assert_eq!(
            call(&http, "POST", &seat, &manager, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        let ask = format!("{application}/seat");
        let requested = ok_body(&http, "POST", &ask, &owner, json!({"server":"club"})).await;
        assert_eq!(requested["status"], "applied");
        assert_eq!(
            call(&http, "POST", &ask, &owner, json!({"server":"club"}))
                .await
                .0,
            StatusCode::CONFLICT
        );
        let apps = "/servers/club/applications";
        let requests = ok_body(&http, "GET", apps, &manager, Value::Null).await;
        assert_eq!(requests[0]["status"], "pending");
        assert_eq!(
            call(&http, "GET", apps, &staff, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            call(&http, "POST", &seat, &staff, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        ok_body(&http, "POST", &seat, &manager, Value::Null).await;
        let mine = ok_body(&http, "GET", apps, &owner, Value::Null).await;
        assert_eq!(mine[0]["can_vote"], false);
        assert_eq!(mine[0]["status"], "active");
        let rename = ok_body(
            &http,
            "PATCH",
            &application,
            &owner,
            json!({"change":"name","name":"City weather"}),
        )
        .await;
        assert_eq!(rename["status"], "open");
        let list = ok_body(
            &http,
            "GET",
            &format!("{seat}/proposals"),
            &manager,
            Value::Null,
        )
        .await;
        assert_eq!(list[0]["need"], 2);
        assert_eq!(list[0]["id"], rename["proposal_id"]);
        let vote = format!("{seat}/proposals/{}/vote", list[0]["id"]);
        assert_eq!(
            call(&http, "POST", &vote, &owner, json!({"yes":true}))
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            ok_body(&http, "POST", &vote, &manager, json!({"yes":true})).await["status"],
            "applied"
        );
        let audit:i64=sqlx::query_scalar("SELECT COUNT(*) FROM application_audit a JOIN users u ON u.uid=a.actor WHERE a.app_id=$1 AND a.action='seat.vote' AND u.username='fran'")
            .bind(&id).fetch_one(&state.db).await.unwrap();
        assert_eq!(audit, 1);
        sqlx::query("UPDATE members SET is_admin=0 WHERE server='club' AND username='fran'")
            .execute(&state.db)
            .await
            .unwrap();
        let rename = ok_body(
            &http,
            "PATCH",
            &application,
            &owner,
            json!({"change":"name","name":"Sunny weather"}),
        )
        .await;
        assert_eq!(rename["status"], "applied");
        let mine = ok_body(&http, "GET", &application, &owner, Value::Null).await;
        let leave = format!("{application}/members/{}", mine["application"]["member_id"]);
        assert_eq!(
            call(&http, "DELETE", &leave, &owner, Value::Null).await.0,
            StatusCode::CONFLICT
        );
        ok_body(&http, "DELETE", &seat, &owner, Value::Null).await;
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE server='club' AND action IN ('app.seat_added','app.seat_removed')").fetch_one(&state.db).await.unwrap();
        assert_eq!(count, 2);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn endorsements_are_private_until_visible_and_lapse_on_identity_or_redirect_changes() {
    for (state, temp) in each_db_one_connection("application_endorsement").await {
        let (http, owner, manager, _, id) = setup(&state).await;
        let application = format!("/applications/{id}");
        let request = format!("{application}/endorsement");
        let accept = format!("/servers/club/endorsements/{id}");
        let links = format!("{application}/servers");
        assert_eq!(
            call(&http, "POST", &accept, &manager, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        ok_body(&http, "POST", &request, &owner, json!({"server":"club"})).await;
        let user = db::get_user(&state.db, "lee").await.unwrap().unwrap();
        for edit in [
            json!({"change":"name","name":"Weather today"}),
            json!({"change":"add_redirect","uri":"https://weather.example/signin"}),
        ] {
            ok_body(&http, "POST", &accept, &manager, Value::Null).await;
            let Json(mut card) = application_card(State(state.clone()), Path(id.clone()))
                .await
                .unwrap();
            assert!(card.endorsed_by.is_empty());
            card.with_servers(&state, &user).await.unwrap();
            assert_eq!(card.endorsed_by, ["Club"]);
            ok_body(&http, "PATCH", &application, &owner, edit).await;
            let rows = ok_body(&http, "GET", &links, &owner, Value::Null).await;
            assert_eq!(rows[0]["status"], "lapsed");
            let Json(mut card) = application_card(State(state.clone()), Path(id.clone()))
                .await
                .unwrap();
            card.with_servers(&state, &user).await.unwrap();
            assert!(card.endorsed_by.is_empty());
        }
        ok_body(
            &http,
            "DELETE",
            &format!("{request}/club"),
            &owner,
            Value::Null,
        )
        .await;
        assert_eq!(
            ok_body(&http, "GET", &links, &owner, Value::Null).await,
            json!([])
        );
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE server='club' AND action IN ('app.endorsed','app.endorsement_withdrawn')").fetch_one(&state.db).await.unwrap();
        assert_eq!(count, 3);
        temp.done(state).await;
    }
}
