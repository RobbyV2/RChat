use super::*;
use crate::api::controls::ControlSeeds;
use crate::api::reauth::Session;
use crate::api::test_util::{TempDb, done, each_db_one_connection, temp_state_env};
use crate::instance::{Instance, InstanceConfig};
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

#[tokio::test]
async fn split_deployment_routes_are_mounted_on_the_copy_that_receives_them() {
    use crate::config::{AppConfig, Roles};
    use crate::server::client_ip::ClientIp;
    use axum::middleware::{Next, from_fn};

    let (state, path) = temp_state_env("split_media_routes", &[]).await;
    let key = ClientIp(AppConfig::defaults().proxy_trust);
    // Probe method and path registration independently of authentication.
    let router = |roles: Roles| -> axum::Router {
        crate::api::routes(state.clone(), &roles, key.clone(), None)
            .route_layer(from_fn(|_: Request<Body>, _: Next| async {
                StatusCode::NO_CONTENT
            }))
            .with_state(state.clone())
    };
    let api = router(Roles::parse("api").unwrap());
    let media = router(Roles::parse("media").unwrap());
    let gateway = router(Roles::parse("gateway").unwrap());
    for (app, method, uri) in [
        (&api, Method::POST, "/remote/chat.example/media"),
        (&api, Method::GET, "/storage/offer"),
        (&api, Method::GET, "/admin/networks/ens/chat.eth"),
        (&api, Method::GET, "/net/waku/nodes"),
        (&api, Method::POST, "/net/waku/mesh"),
        (&media, Method::GET, "/media/abc/where"),
        (&media, Method::POST, "/media/abc/device-pins"),
        (&media, Method::POST, "/media/abc/ipfs"),
        (&media, Method::POST, "/media/abc/ipfs/1/filecoin"),
        (&gateway, Method::GET, "/ws/g/townhall"),
    ] {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT, "{uri}");
    }
    done(state, path).await;
}

/// Open the same database with a fresh pool, key ring, instance and hub.
/// Tests supply the startup configuration again, never the first copy's caches.
pub(super) async fn reopen_keyed(
    state: AppState,
    temp: &TempDb,
    config: &InstanceConfig,
) -> AppState {
    let clock = state.clock.clone();
    db::close(&state.db).await;
    drop(state);
    let db = db::open_keyed(Some(&temp.url())).await.unwrap();
    let instance = Instance::load(&db, config).await.unwrap();
    let mut fresh =
        AppState::new(db, crate::ws::Hub::new(), None, None, instance).with_clock(clock);
    fresh.domains = domains::Domains::load(&fresh, None).await.unwrap();
    fresh
}

async fn session(state: &AppState, name: &str, admin: bool) -> Session {
    db::NewUser::plain(name).admin(admin).add(&state.db).await;
    let token = format!("infrastructure-{name}");
    let created_at = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token,username,created_at,last_used_at) VALUES($1,$2,$3,$3)")
        .bind(db::secret_key(&token))
        .bind(name)
        .bind(created_at)
        .execute(&state.db)
        .await
        .unwrap();
    Session {
        token,
        created_at,
        user: db::get_user(&state.db, name).await.unwrap().unwrap(),
    }
}

async fn request(
    state: &AppState,
    actor: &Session,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {}", actor.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
        .unwrap();
    let response = Router::new()
        .nest("/api/v1", admin_routes().merge(routes()))
        .with_state(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 256 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
async fn saved_admin_rules_drive_device_and_upload_routes_after_restart() {
    const ADMIN: &str = "/admin/infrastructure";
    const OFFER: &str = "/storage/offer?class=attachment";
    for (state, temp) in each_db_one_connection("infra_restart").await {
        let owner = session(&state, "owner", true).await;
        let reader = session(&state, "reader", false).await;
        let (code, initial) = request(&state, &owner, Method::GET, ADMIN, None).await;
        assert_eq!(code, StatusCode::OK, "{initial}");
        let mut table = initial["storage"]["placement"].clone();
        let attachment = table["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["class"] == "attachment")
            .unwrap();
        attachment["forced"] = json!("ipfs");
        let edit = json!({"mesh_rate_secs":321,"storage_placement":table.to_string()});
        let (code, changed) = request(&state, &owner, Method::PATCH, ADMIN, Some(edit)).await;
        assert_eq!(code, StatusCode::OK, "{changed}");
        assert_eq!(changed["storage"]["placement"], table);
        assert_eq!(changed["mesh"]["mesh_rate_secs"], 321);
        let (code, before) = request(&state, &reader, Method::GET, "/mesh/devices", None).await;
        assert_eq!(code, StatusCode::OK, "{before}");
        assert!(before["kem_public"].as_str().is_some_and(|s| !s.is_empty()));
        let fresh = reopen_keyed(state, &temp, &Default::default()).await;
        let (code, read) = request(&fresh, &owner, Method::GET, ADMIN, None).await;
        assert_eq!(code, StatusCode::OK, "{read}");
        assert_eq!(read["storage"]["placement"], table);
        let (code, devices) = request(&fresh, &reader, Method::GET, "/mesh/devices", None).await;
        assert_eq!(code, StatusCode::OK, "{devices}");
        assert_eq!(devices["instance_id"], before["instance_id"]);
        assert_eq!(devices["kem_public"], before["kem_public"]);
        assert_eq!(devices["rate_secs"], 321);
        let (code, paused) = request(&fresh, &reader, Method::GET, OFFER, None).await;
        assert_eq!(code, StatusCode::OK, "{paused}");
        assert_eq!(paused["selected"], Value::Null);
        assert!(paused["reason"].is_string());
        let reset = json!({"storage_placement":"default"});
        let (code, restored) = request(&fresh, &owner, Method::PATCH, ADMIN, Some(reset)).await;
        assert_eq!(code, StatusCode::OK, "{restored}");
        assert_eq!(
            restored["storage"]["placement"],
            initial["storage"]["placement"]
        );
        assert_eq!(restored["mesh"]["mesh_rate_secs"], 321);
        let (code, offer) = request(&fresh, &reader, Method::GET, OFFER, None).await;
        assert_eq!(code, StatusCode::OK, "{offer}");
        assert_eq!(offer["selected"], "instance");
        temp.done(fresh).await;
    }
}

async fn patch(
    state: &AppState,
    actor: &Session,
    body: serde_json::Value,
) -> Result<Infrastructure, ApiError> {
    admin_update_infrastructure(
        State(state.clone()),
        AuthedSession(actor.clone()),
        Json(serde_json::from_value(body).unwrap()),
    )
    .await
    .map(|Json(status)| status)
}

#[test]
fn seeds_and_admin_edits_share_the_same_controls() {
    let seeds = ControlSeeds::of(&[
        ("MESH", "off"),
        ("MESH_RATE_SECS", "3600"),
        ("STORAGE_PLACEMENT", "default"),
    ])
    .unwrap();
    assert_eq!(seeds.value("mesh"), Some("0"));
    assert_eq!(seeds.value("mesh_rate_secs"), Some("3600"));
    for (name, invalid) in [
        ("MESH_DAYS_AHEAD", "0"),
        ("MESH_RATE_SECS", "3601"),
        ("STORAGE_PLACEMENT", "{}"),
    ] {
        assert!(ControlSeeds::of(&[(name, invalid)]).is_err());
    }
    assert!(serde_json::from_value::<InfrastructureEdit>(json!({"signup":"open"})).is_err());
    assert!(
        MESH_KEYS
            .iter()
            .all(|key| !Control::find(key).unwrap().public)
    );
}

#[tokio::test]
async fn edits_are_atomic_private_and_audited_once() {
    for (state, temp) in each_db_one_connection("infrastructure_edits").await {
        let admin = session(&state, "owner", true).await;
        let user = session(&state, "reader", false).await;
        assert_eq!(
            admin_infrastructure(State(state.clone()), AuthedSession(user.clone()))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            patch(&state, &user, json!({"mesh":false}))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            patch(&state, &admin, json!({"mesh":false,"mesh_days_ahead":31}))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert!(mesh_options(&state).await.unwrap().mesh);
        for _ in 0..2 {
            let changed = patch(&state, &admin, json!({"mesh":false,"mesh_days_ahead":30}))
                .await
                .unwrap();
            assert!(!changed.mesh.mesh);
            assert_eq!(changed.mesh.mesh_days_ahead, 30);
        }
        let changes = sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM instance_audit WHERE actor='owner' AND action='settings.change'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(changes, 2);
        sqlx::query("DELETE FROM tokens WHERE username='owner'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            patch(&state, &admin, json!({"mesh":true}))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(!mesh_options(&state).await.unwrap().mesh);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pinned_controls_stay_locked_and_invalid_rows_refuse_mesh() {
    let (state, path) = temp_state_env(
        "infrastructure_pins",
        &[("MESH_UPLINK", "off"), ("SETTINGS_PINNED", "MESH_UPLINK")],
    )
    .await;
    let admin = session(&state, "owner", true).await;
    let changed = patch(&state, &admin, json!({"mesh_rate_secs":10}))
        .await
        .unwrap();
    assert!(changed.locked.iter().any(|key| key == "mesh_uplink"));
    assert!(!changed.mesh.mesh_uplink);
    assert_eq!(
        patch(&state, &admin, json!({"mesh":false,"mesh_uplink":true}))
            .await
            .err()
            .unwrap()
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert!(mesh_options(&state).await.unwrap().mesh);
    sqlx::query("UPDATE settings SET value='bad' WHERE key='mesh_rate_secs'")
        .execute(&state.db)
        .await
        .unwrap();
    assert_eq!(
        mesh_options(&state).await.err().unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    done(state, path).await;
}

#[tokio::test]
async fn domain_inventory_counts_sessions_without_publishing_the_addresses() {
    use axum::extract::{Path, Query};
    use domains::admin::{DomainPage, admin_domain, admin_domains};
    for (state, temp) in each_db_one_connection("site_domain_inventory").await {
        let admin = session(&state, "operator", true).await;
        let reader = session(&state, "reader", false).await;
        let id:i64=sqlx::query_scalar("INSERT INTO site_domains(host,port,state,listed,created_at) VALUES('staff.example.test',8443,'active',0,7) RETURNING id")
            .fetch_one(&state.db).await.unwrap();
        sqlx::query("INSERT INTO domain_accounts(username,domain_id) VALUES('reader',$1)")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO domain_sessions(token,domain_id) VALUES($1,$2)")
            .bind(db::secret_key(&reader.token))
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO domain_settings(domain_id,key,value,updated_at) VALUES($1,'login_note','visible to staff',7)").bind(id).execute(&state.db).await.unwrap();
        let list = |session, after| {
            admin_domains(
                State(state.clone()),
                AuthedSession(session),
                Query(DomainPage { after }),
            )
        };
        assert_eq!(
            list(reader, None).await.err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let Json(page) = list(admin.clone(), None).await.unwrap();
        assert_eq!(page.domains.len(), 1);
        let entry = json!(page.domains[0]);
        assert_eq!(entry["host"], "staff.example.test:8443");
        assert_eq!(entry["listed"], false);
        assert_eq!(entry["sessions"], 1);
        assert_eq!(entry["accounts"], 1);
        assert_eq!(entry["overrides"], json!(["login_note"]));
        let Json(single) =
            admin_domain(State(state.clone()), AuthedSession(admin.clone()), Path(id))
                .await
                .unwrap();
        assert_eq!(json!(single), entry);
        assert!(
            list(admin.clone(), Some(id))
                .await
                .unwrap()
                .0
                .domains
                .is_empty()
        );
        assert_eq!(
            admin_domain(State(state.clone()), AuthedSession(admin), Path(id + 1))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        temp.done(state).await;
    }
}
