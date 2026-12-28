use std::net::SocketAddr;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, StatusCode, header};
use rchat_identity::codes::new_secret;
use serde_json::Value;
use tower_service::Service;

use super::*;
use crate::api::test_util::each_db;
use crate::config::Roles;
use crate::db::NewUser;
use crate::server::client_ip::{ClientIp, ProxyTrust};

fn routes(state: &AppState) -> Router {
    let trusted = ProxyTrust::from_config(false, None).unwrap();
    let app = crate::api::routes(state.clone(), &Roles::ALL, ClientIp(trusted), None);
    Router::new().nest("/api/v1", app).with_state(state.clone())
}

async fn ask(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
) -> (StatusCode, HeaderMap, String) {
    ask_with(app, method, path, token, "{}").await
}

async fn ask_with(
    app: &Router,
    method: &str,
    path: &str,
    token: &str,
    json: &'static str,
) -> (StatusCode, HeaderMap, String) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()))
        .body(Body::from(json))
        .unwrap();
    let res = app.clone().call(request).await.unwrap();
    let (parts, body) = res.into_parts();
    let body = to_bytes(body, 1024 * 1024).await.unwrap();
    (
        parts.status,
        parts.headers,
        String::from_utf8(body.to_vec()).unwrap(),
    )
}

async fn grant(state: &AppState, owner: &str, application: Option<&str>, scopes: &str) -> String {
    let db = &state.db;
    let (kind, token_kind, secret) = if application.is_some() {
        ("application", "access", SecretKind::Access)
    } else {
        ("personal", "personal", SecretKind::Personal)
    };
    if let Some(id) = application {
        sqlx::query("INSERT INTO applications(id, kind, name, subject_group, subject_key_v, created_at, updated_at) VALUES($1,'oauth',$1,$1,1,1,1) ON CONFLICT(id) DO NOTHING")
            .bind(id).execute(db).await.unwrap();
        if scopes.split_ascii_whitespace().any(|s| s == "admin") {
            crate::api::test_util::site_sets(
                state,
                serde_json::json!({"application_admin_scope":true}),
            )
            .await;
            sqlx::query("UPDATE applications SET may_ask_admin=1 WHERE id=$1")
                .bind(id)
                .execute(db)
                .await
                .unwrap();
        }
    }
    let token = new_secret(secret);
    let id:i64 = sqlx::query_scalar(
        "INSERT INTO grants(uid,app_id,kind,scopes,created_at,updated_at) VALUES((SELECT uid FROM users WHERE username=$1),$2,$3,$4,1,1) RETURNING id"
    ).bind(owner).bind(application).bind(kind).bind(scopes).fetch_one(db).await.unwrap();
    sqlx::query(
        "INSERT INTO grant_tokens(key,grant_id,kind,scopes,created_at) VALUES($1,$2,$3,$4,1)",
    )
    .bind(secret_key(&token))
    .bind(id)
    .bind(token_kind)
    .bind(scopes)
    .execute(db)
    .await
    .unwrap();
    token
}

#[test]
fn operation_comes_from_the_route_template() {
    assert_eq!(
        operation(&Method::GET, "/api/v1/servers/{server}"),
        Some("get_server")
    );
    assert_eq!(
        operation(&Method::HEAD, "/servers/{name}"),
        Some("get_server")
    );
    assert_eq!(
        operation(&Method::POST, "/servers/{name}/join"),
        Some("join_server")
    );
    assert_eq!(operation(&Method::GET, "/unknown"), None);
    for (method, path) in crate::api::openapi::tests::registered_routes() {
        if path.starts_with("/api/v1/") {
            let method = Method::from_bytes(method.to_ascii_uppercase().as_bytes()).unwrap();
            let documented = !matches!(
                path.as_str(),
                "/api/v1/openapi.json" | "/api/v1/internal/bridge/link"
            );
            assert_eq!(
                operation(&method, &path).is_some(),
                documented,
                "{method} {path}"
            );
        }
    }
}

#[tokio::test]
async fn token_walk_admin_equals_non_admin() {
    for (state, temp) in each_db("token_route_walk").await {
        let db = &state.db;
        NewUser::plain("alice").admin(true).add(db).await;
        NewUser::plain("bob").admin(false).add(db).await;
        sqlx::query("INSERT INTO servers(name,display_name,created_at,password_hash,join_mode) VALUES('closed','Closed',1,'locked','password')")
            .execute(db).await.unwrap();
        let permissions = "servers.read servers.manage moderation account";
        let alice = grant(&state, "alice", Some("app"), permissions).await;
        let bob = grant(&state, "bob", Some("app"), permissions).await;
        let app = routes(&state);
        for (method, path) in [
            ("GET", "/servers/closed"),
            ("GET", "/servers/closed/members"),
            ("GET", "/servers/closed/bans"),
            ("GET", "/servers/closed/audit"),
            ("DELETE", "/servers/closed"),
            ("DELETE", "/admin/messages/1"),
            ("GET", "/me/sessions"),
            ("POST", "/auth/logout"),
            ("GET", "/admin/overview"),
            ("PUT", "/me/recovery"),
        ] {
            let (a, _, one) = ask(&app, method, path, &alice).await;
            let (b, _, two) = ask(&app, method, path, &bob).await;
            assert_eq!((a, &one), (b, &two), "{method} {path}");
            assert!(a.is_client_error(), "{method} {path} {a} {one}");
            if path.starts_with("/servers/") {
                assert_eq!(a, StatusCode::NOT_FOUND, "{method} {path} {one}");
            }
        }
        let (status, _, body) = ask(&app, "GET", "/me", &alice).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["username"], "alice");
        for key in [
            "is_site_admin",
            "password_kind",
            "has_password",
            "two_factor",
            "protections",
            "password_temporary",
            "delete_at",
            "servers",
            "dms",
        ] {
            assert!(body.get(key).is_none(), "{key}");
        }
        let (status, headers, body) = ask(&app, "GET", "/friends", &alice).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            headers[header::WWW_AUTHENTICATE],
            r#"Bearer error="insufficient_scope""#
        );
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["error"], "insufficient_scope");
        assert_eq!(body["reason"]["kind"], "off_account");
        assert_eq!(body["reason"]["control"], "scope:friends");
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn admin_grant_uses_staff_powers_only_while_the_owner_has_them() {
    for (state, temp) in each_db("token_admin").await {
        let db = &state.db;
        NewUser::plain("alice").admin(true).add(db).await;
        let admin = grant(&state, "alice", Some("app"), "admin").await;
        let personal = grant(&state, "alice", None, "admin").await;
        let app = routes(&state);
        assert_eq!(
            ask(&app, "GET", "/admin/overview", &admin).await.0,
            StatusCode::OK
        );
        for path in [
            "/me/sessions",
            "/admin/e2ee/compliance/export",
            "/admin/brand/logo",
        ] {
            let method = if path.ends_with("logo") { "PUT" } else { "GET" };
            assert_eq!(
                ask(&app, method, path, &admin).await.0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            ask(&app, "GET", "/admin/overview", &personal).await.0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE users SET is_site_admin=0 WHERE username='alice'")
            .execute(db)
            .await
            .unwrap();
        assert_eq!(
            ask(&app, "GET", "/admin/overview", &admin).await.0,
            StatusCode::FORBIDDEN
        );
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn revoked_expired_restricted_and_narrowed_grants_take_effect_at_once() {
    for (state, temp) in each_db("token_expiry").await {
        let db = &state.db;
        NewUser::plain("alice").add(db).await;
        let token = grant(&state, "alice", None, "account friends").await;
        let app = routes(&state);
        assert_eq!(ask(&app, "GET", "/me", &token).await.0, StatusCode::OK);
        for (sql, status) in [
            ("UPDATE grants SET scopes='friends'", StatusCode::FORBIDDEN),
            ("UPDATE grants SET scopes='account'", StatusCode::OK),
            (
                "UPDATE grant_tokens SET scopes='friends'",
                StatusCode::FORBIDDEN,
            ),
            ("UPDATE grant_tokens SET scopes='account'", StatusCode::OK),
            ("UPDATE grants SET revoked_at=2", StatusCode::UNAUTHORIZED),
            (
                "UPDATE grants SET revoked_at=NULL,expires_at=2",
                StatusCode::UNAUTHORIZED,
            ),
            ("UPDATE grants SET expires_at=NULL", StatusCode::OK),
            (
                "UPDATE grant_tokens SET expires_at=2",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "UPDATE grant_tokens SET expires_at=NULL,revoked_at=2",
                StatusCode::UNAUTHORIZED,
            ),
            ("UPDATE grant_tokens SET revoked_at=NULL", StatusCode::OK),
            (
                "UPDATE users SET suspended_at=1 WHERE username='alice'",
                StatusCode::UNAUTHORIZED,
            ),
            (
                "UPDATE users SET suspended_at=NULL WHERE username='alice'",
                StatusCode::OK,
            ),
        ] {
            sqlx::query(sql).execute(db).await.unwrap();
            assert_eq!(ask(&app, "GET", "/me", &token).await.0, status, "{sql}");
        }
        sqlx::query(
            "INSERT INTO temp_passwords(username,issued_at,expires_at) VALUES('alice',1,2)",
        )
        .execute(db)
        .await
        .unwrap();
        let (status, _, body) = ask(&app, "GET", "/me", &token).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["setup"][0], "new_password");
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn token_audit_actor_never_staff() {
    use crate::api::access::{Proof, resolve_server};
    use crate::api::test_util::add_member;

    for (state, temp) in each_db("grant_actor").await {
        let db = &state.db;
        NewUser::plain("alice").admin(true).add(db).await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        for app in [Some("app"), None] {
            let token = grant(&state, "alice", app, "servers.read moderation").await;
            let caller = resolve(&state, &token, kind(&token).unwrap())
                .await
                .unwrap()
                .unwrap();
            assert!(caller.user.staff().is_none());
            let access = resolve_server(db, "rchat", Some(&caller.user), &Proof::none())
                .await
                .unwrap();
            assert!(access.is_member());
            assert!(!access.site_admin());
            let actor = access.channel_actor(false);
            assert!(!actor.is_staff());
            assert_eq!(actor.named(), Some("alice"));
        }
        temp.done(state).await;
    }
}

async fn picked(state: &AppState, scopes: &str, servers: &[&str]) -> String {
    let token = grant(state, "alice", Some(&crate::identity::random_id()), scopes).await;
    sqlx::query("UPDATE grants SET servers = $1 WHERE id = (SELECT grant_id FROM grant_tokens WHERE key = $2)")
        .bind(serde_json::to_string(servers).unwrap())
        .bind(secret_key(&token))
        .execute(&state.db).await.unwrap();
    token
}

async fn room(state: &AppState, name: &str, at: i64) -> i64 {
    let db = &state.db;
    sqlx::query("INSERT INTO servers(name,display_name,created_at) VALUES($1,$1,0)")
        .bind(name)
        .execute(db)
        .await
        .unwrap();
    crate::api::test_util::add_member(db, name, "alice", 1, 0, at).await;
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES($1,'general',0) RETURNING id",
    )
    .bind(name)
    .fetch_one(db)
    .await
    .unwrap()
}

async fn as_user(state: &AppState, token: &str) -> User {
    resolve(state, token, kind(token).unwrap())
        .await
        .unwrap()
        .unwrap()
        .user
}

#[tokio::test]
async fn narrowing_is_uniform_404_and_applies_before_pagination() {
    for (state, temp) in each_db("picked_servers").await {
        NewUser::plain("alice").add(&state.db).await;
        let hidden = room(&state, "hidden", 1).await;
        room(&state, "lobby", 2).await;
        let token = picked(&state, "servers servers.read messages.read", &["lobby"]).await;
        let none = picked(&state, "servers servers.read messages.read", &[]).await;
        let app = routes(&state);
        for (path, missing) in [
            ("/servers/hidden".to_string(), "/servers/absent"),
            (
                "/servers/HIDDEN/members".to_string(),
                "/servers/absent/members",
            ),
            (
                format!("/channels/{hidden}/messages"),
                "/channels/99999999/messages",
            ),
        ] {
            let (a, _, one) = ask(&app, "GET", &path, &token).await;
            let (b, _, two) = ask(&app, "GET", missing, &token).await;
            assert_eq!((a, &one), (b, &two), "{path}");
            assert_eq!(a, StatusCode::NOT_FOUND, "{path} {one}");
        }
        let (status, headers, body) = ask(&app, "GET", "/me/servers?limit=1", &token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(!headers.contains_key("x-next-cursor"));
        let rows: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(rows[0]["name"], "lobby", "{body}");
        assert_eq!(ask(&app, "GET", "/me/servers", &none).await.2, "[]");
        assert_eq!(
            ask(&app, "GET", "/servers/lobby", &none).await.0,
            StatusCode::NOT_FOUND
        );
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn lookups_use_only_narrowed_proofs() {
    use crate::api::access::{
        Proof,
        subjects::{Caller, Seen, resolve_user, seen_among},
    };
    for (state, temp) in each_db("picked_proofs").await {
        let db = &state.db;
        for name in ["alice", "bob", "carol", "dave", "eve"] {
            NewUser::plain(name).add(db).await;
        }
        room(&state, "alpha", 1).await;
        room(&state, "lobby", 2).await;
        for (server, peer) in [("alpha", "bob"), ("alpha", "carol"), ("lobby", "carol")] {
            crate::api::test_util::add_member(db, server, peer, 0, 0, 1).await;
        }
        sqlx::query("INSERT INTO friends(username,friend,created_at) VALUES ('alice','dave',1)")
            .execute(db)
            .await
            .unwrap();
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES ('alice','eve') RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO messages(dm_id,author,content,created_at) VALUES ($1,'eve','hi',5)",
        )
        .bind(dm)
        .execute(db)
        .await
        .unwrap();
        let names: Vec<_> = ["alice", "bob", "carol", "dave", "eve"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        for (scopes, friend, direct) in [
            ("servers.read", false, false),
            ("servers.read friends", true, false),
            ("servers.read dms.read", false, true),
        ] {
            let token = picked(&state, scopes, &["lobby"]).await;
            let user = as_user(&state, &token).await;
            let caller = Caller {
                user: Some(&user),
                proof: &Proof::none(),
                server: None,
                badge: None,
            };
            let batch = seen_among(&state, &caller, &names).await.unwrap();
            let expected = [
                Some(Seen::Myself),
                None,
                Some(Seen::Common("lobby".to_string())),
                friend.then_some(Seen::Friend),
                direct.then_some(Seen::Dm),
            ];
            for (name, want) in names.iter().zip(expected) {
                let found = resolve_user(&state, &caller, name)
                    .await
                    .ok()
                    .map(|s| s.seen().clone());
                assert_eq!(found, want, "{scopes}: {name}");
                assert_eq!(batch.get(name), want.as_ref(), "{scopes}: {name}");
            }
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn search_only_picked_servers() {
    for (state, temp) in each_db("picked_search").await {
        NewUser::plain("alice").add(&state.db).await;
        for (name, at) in [("roombad", 1), ("roomgood", 2)] {
            let channel = room(&state, name, at).await;
            sqlx::query("INSERT INTO messages(channel_id,author,content,created_at) VALUES ($1,'alice',$2,10)").bind(channel).bind(format!("needle {name}")).execute(&state.db).await.unwrap();
        }
        let app = routes(&state);
        let token = picked(&state, "servers.read messages.read", &["roomgood"]).await;
        for path in ["/server_search?q=room", "/search?q=needle"] {
            let (status, _, body) = ask(&app, "GET", path, &token).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            assert!(body.contains("roomgood"), "{path}: {body}");
            assert!(!body.contains("roombad"), "{path}: {body}");
        }
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn media_follows_the_message_place() {
    use crate::api::{access::Proof, media::media_view_ok};
    for (state, temp) in each_db("picked_media").await {
        let db = &state.db;
        for owner in ["alice", "bob"] {
            NewUser::plain(owner).add(db).await;
        }
        let public = room(&state, "lobby", 1).await;
        let hidden = room(&state, "hidden", 1).await;
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES ('alice','bob') RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        for (file, channel, direct) in [
            ("photo", Some(public), None),
            ("secret", Some(hidden), None),
            ("private", None, Some(dm)),
            ("mine", None, None),
        ] {
            sqlx::query("INSERT INTO media(id,filename,mime,size,data,uploader,uploaded_at) VALUES ($1,'a','text/plain',1,$2,'alice',1)").bind(file).bind(vec![42u8]).execute(db).await.unwrap();
            if channel.is_some() || direct.is_some() {
                sqlx::query("INSERT INTO messages(channel_id,dm_id,author,content,media_id,media_filename,created_at) VALUES ($1,$2,'alice','',$3,'a',2)").bind(channel).bind(direct).bind(file).execute(db).await.unwrap();
            }
        }
        for (scope, visible) in [("messages.read", "photo"), ("dms.read", "private")] {
            let token = picked(&state, scope, &["lobby"]).await;
            let user = as_user(&state, &token).await;
            for file in ["photo", "secret", "private", "mine"] {
                let access = media_view_ok(db, &Proof::none(), file, Some(&user)).await;
                if file == visible {
                    assert!(access.is_ok(), "{scope}: {file}");
                } else {
                    assert_eq!(
                        access.unwrap_err().status(),
                        StatusCode::NOT_FOUND,
                        "{scope}: {file}"
                    );
                }
            }
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn two_use_routes() {
    for (state, temp) in each_db("two_use_routes").await {
        let db = &state.db;
        for owner in ["alice", "bob"] {
            NewUser::plain(owner).add(db).await;
        }
        let channel = room(&state, "lobby", 1).await;
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES ('alice','bob') RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        let mut ids = Vec::new();
        for (author, channel, dm) in [
            ("alice", Some(channel), None),
            ("bob", Some(channel), None),
            ("alice", None, Some(dm)),
            ("bob", None, Some(dm)),
        ] {
            let id:i64=sqlx::query_scalar("INSERT INTO messages(channel_id,dm_id,author,content,created_at) VALUES ($1,$2,$3,'test',5) RETURNING id")
                .bind(channel).bind(dm).bind(author).fetch_one(db).await.unwrap();
            ids.push(id);
        }
        let app = routes(&state);
        let send = picked(&state, "messages.send", &["lobby"]).await;
        let moderate = picked(&state, "moderation", &["lobby"]).await;
        let direct = picked(&state, "dms.send", &["lobby"]).await;
        for (index, token, method, tail) in [
            (0, &moderate, "DELETE", ""),
            (1, &send, "DELETE", ""),
            (2, &send, "DELETE", ""),
            (3, &moderate, "DELETE", ""),
            (3, &direct, "DELETE", ""),
            (1, &send, "PATCH", ""),
            (0, &send, "PUT", "/pin"),
            (2, &moderate, "PUT", "/pin"),
        ] {
            let (status, _, body) = ask(
                &app,
                method,
                &format!("/messages/{}{tail}", ids[index]),
                token,
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{index} {method}: {body}");
            assert!(body.contains("insufficient_scope"), "{body}");
        }
        for (index, token) in [(0, &send), (2, &direct)] {
            let (status, _, body) =
                ask(&app, "DELETE", &format!("/messages/{}", ids[index]), token).await;
            assert!(status.is_success(), "{index} {body}");
        }
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn report_evidence_withheld_without_encrypted_read() {
    use crate::api::access::perms::Perm;
    for (state, temp) in each_db("report_evidence").await {
        let db = &state.db;
        for owner in ["alice", "bob"] {
            NewUser::plain(owner).add(db).await;
        }
        let channel = room(&state, "lobby", 1).await;
        sqlx::query("UPDATE members SET perms=$1 WHERE username='alice' AND server='lobby'")
            .bind(Perm::ManageReports as i64)
            .execute(db)
            .await
            .unwrap();
        let message = serde_json::json!({"id":1,"kind":"user","content":"protected text","created_at":1,"franked":{"verified":true,"author_mismatch":false,"ping_mismatch":false}});
        let snap = serde_json::json!({"message":message,"context":[message]});
        let id:i64=sqlx::query_scalar("INSERT INTO reports(kind,server,target_kind,target_key,target_user,channel_id,reporter,form,form_label,reason,snapshot,created_at,updated_at) VALUES ('server','lobby','message','u:bob','bob',$1,'bob','test','Test','abuse',$2,1,1) RETURNING id")
            .bind(channel).bind(snap.to_string()).fetch_one(db).await.unwrap();
        let owner = crate::api::test_util::mem_user("alice", false);
        let original = crate::db::reports::query::detail(db, &owner, id)
            .await
            .unwrap();
        assert_eq!(original.report.excerpt, "protected text");
        assert!(original.franked);
        let token = picked(&state, "moderation", &["lobby"]).await;
        let app = routes(&state);
        for path in [
            format!("/reports/{id}"),
            "/servers/lobby/reports".to_owned(),
        ] {
            let (status, _, body) = ask(&app, "GET", &path, &token).await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            assert!(body.contains("abuse"), "{path}: {body}");
            assert!(!body.contains("protected text"), "{path}: {body}");
        }
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn application_admin_cannot_change_proof_of_work() {
    use crate::api::{Authed, trust::admin::patch_pow};
    use axum::{Json, extract::State};
    for (state, temp) in each_db("application_admin_pow").await {
        NewUser::plain("alice").admin(true).add(&state.db).await;
        let token = grant(&state, "alice", Some("app"), "admin").await;
        let app = routes(&state);
        let (status, _, before) = ask(&app, "GET", "/admin/pow", &token).await;
        assert_eq!(status, StatusCode::OK, "{before}");
        for (path, patch) in [
            ("/admin/pow", r#"{"pow":"on"}"#),
            ("/admin/pow", r#"{"pow_k":"8"}"#),
            ("/admin/settings", r#"{"pow":"on"}"#),
            (
                "/admin/settings",
                r#"{"application_admin_scope":false,"p2p":false}"#,
            ),
        ] {
            let (status, headers, body) = ask_with(&app, "PATCH", path, &token, patch).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {body}");
            assert_eq!(
                headers[header::WWW_AUTHENTICATE],
                r#"Bearer error="insufficient_scope""#
            );
            assert_eq!(
                serde_json::from_str::<Value>(&body).unwrap()["error"],
                "insufficient_scope"
            );
        }
        // The same body-dependent denial must run before applying *any*
        // setting when the input and the refusal are negotiated as Protobuf.
        use rchat_fed::pb::api::{ACCEPT, MEDIA_TYPE, decode, encode};
        let patch = br#"{"application_admin_scope":false,"p2p":false}"#;
        let request = Request::builder()
            .method("PATCH")
            .uri("/api/v1/admin/settings")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, MEDIA_TYPE)
            .header(header::ACCEPT, ACCEPT)
            .extension(ConnectInfo("127.0.0.1:5555".parse::<SocketAddr>().unwrap()))
            .body(Body::from(encode(patch, 4096).unwrap()))
            .unwrap();
        let res = app.clone().call(request).await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
        assert_eq!(res.headers()[header::CONTENT_TYPE], MEDIA_TYPE);
        assert_eq!(
            res.headers()[header::WWW_AUTHENTICATE],
            r#"Bearer error="insufficient_scope""#
        );
        let bytes = to_bytes(res.into_body(), 4096).await.unwrap();
        let refusal: Value = serde_json::from_slice(&decode(&bytes, 4096).unwrap()).unwrap();
        assert_eq!(refusal["error"], "insufficient_scope");
        let user = as_user(&state, &token).await;
        let direct = patch_pow(
            State(state.clone()),
            Authed(user),
            Json([("pow_k".to_owned(), "8".to_owned())].into()),
        )
        .await;
        assert_eq!(
            direct
                .expect_err("token reached the proof-of-work writer")
                .status(),
            StatusCode::FORBIDDEN
        );
        let (_, _, after) = ask(&app, "GET", "/admin/pow", &token).await;
        let values = |body: &str| serde_json::from_str::<Value>(body).unwrap()["values"].clone();
        assert_eq!(values(&before), values(&after));
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn encrypted_dm_pages_pins_and_threads_keep_only_metadata_for_basic_grants() {
    for (state, temp) in each_db("encrypted_grant_messages").await {
        let db = &state.db;
        for name in ["alice", "bob"] {
            NewUser::plain(name).add(db).await;
        }
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES ('alice','bob') RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        let mut root = None;
        for at in [3i64, 4] {
            let id:i64=sqlx::query_scalar("INSERT INTO messages(dm_id,thread_root_id,author,content,created_at,pinned_at,media_id,media_filename,media_mime,media_size,e2ee) VALUES($1,$2,'bob',$3,$4,5,'encrypted-file','file','application/octet-stream',512,1) RETURNING id")
                .bind(dm).bind(root).bind(crate::e2ee::content::PLACEHOLDER).bind(at).fetch_one(db).await.unwrap();
            sqlx::query("INSERT INTO e2ee_bodies(message_id,group_id,epoch,sender_leaf,device_id,timer,env,frank) VALUES($1,$2,1,0,$3,0,$4,'commitment')")
                .bind(id).bind("ab".repeat(16)).bind("cd".repeat(16)).bind(vec![1u8,2,3]).execute(db).await.unwrap();
            root.get_or_insert(id);
        }
        let root = root.unwrap();
        let routes = routes(&state);
        for who in [Some("reader"), None] {
            let token = grant(&state, "alice", who, "dms.read").await;
            for path in [
                format!("/dms/{dm}/messages"),
                format!("/dms/{dm}/pins"),
                format!("/dms/{dm}/threads"),
                format!("/messages/{root}/thread"),
            ] {
                let (status, _, body) = ask(&routes, "GET", &path, &token).await;
                assert_eq!(status, StatusCode::OK, "{path}: {body}");
                let messages: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(messages.as_array().unwrap().len(), 1);
                let row = &messages[0];
                let message = row.get("root").unwrap_or(row);
                assert_eq!(message["content"], crate::e2ee::content::PLACEHOLDER);
                assert!(message["media"].is_null() && message["e2ee"].is_null());
                assert!(message["annotations"].is_null());
                assert!(!body.contains("encrypted-file") && !body.contains("commitment"));
            }
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn application_sessions_read_only_selected_dms_since_joining_and_lose_access_on_disable() {
    encrypted_grant("application_encrypted_grant", false).await;
}

#[tokio::test]
async fn activity_after_idle_expiry_cannot_restore_encrypted_permissions() {
    encrypted_grant("application_idle", true).await;
}

async fn encrypted_grant(name: &str, idle: bool) {
    for (state, temp) in each_db(name).await {
        let db = &state.db;
        for name in ["alice", "bob"] {
            NewUser::plain(name).add(db).await;
        }
        crate::api::test_util::site_sets(
            &state,
            serde_json::json!({"e2ee":true,"application_encrypted_access":true}),
        )
        .await;
        let token = grant(
            &state,
            "alice",
            Some("board"),
            "dms.read encrypted.read encrypted.send",
        )
        .await;
        let dm: i64 =
            sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
                .fetch_one(db)
                .await
                .unwrap();
        let now = state.clock.unix();
        let device = "aa".repeat(16);
        let gid = "ab".repeat(16);
        let grant_id: i64 = sqlx::query_scalar("UPDATE grants SET e2ee_device_id=$1, created_at=$2, updated_at=$2 WHERE app_id='board' RETURNING id")
            .bind(&device).bind(now).fetch_one(db).await.unwrap();
        sqlx::query("INSERT INTO e2ee_spaces(id,dm_id,generation,state,created_by,created_at,updated_at) VALUES('space',$1,1,'on','alice',1,1)")
            .bind(dm).execute(db).await.unwrap();
        sqlx::query("INSERT INTO e2ee_groups(id,space_id,audience,state,epoch,leaves,last_epoch_at,created_at) VALUES($1,'space','dm','live',2,1,1,1)")
            .bind(&gid).execute(db).await.unwrap();
        sqlx::query("INSERT INTO e2ee_devices(id,username,signature_pub,history_pub,cert,state,created_at,last_seen_at,app_grant,app_id,cert_version,cert_versions) VALUES($1,'alice','sign','history','{}','active',1,1,$2,'board',2,2)")
            .bind(&device).bind(grant_id).execute(db).await.unwrap();
        sqlx::query("INSERT INTO e2ee_app_chats(device_id,grant_id,seq,list,sig,at,updated_at) VALUES($1,$2,1,$3,'sig',1,1)")
            .bind(&device).bind(grant_id).bind(vec![1u8]).execute(db).await.unwrap();
        sqlx::query(
            "INSERT INTO e2ee_app_device_groups(device_id,group_id,added_at) VALUES($1,$2,1)",
        )
        .bind(&device)
        .bind(&gid)
        .execute(db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO e2ee_leaves(group_id,leaf,device_id,username,kind,added_epoch) VALUES($1,0,$2,'alice','device',2)")
            .bind(&gid).bind(&device).execute(db).await.unwrap();
        for epoch in [1i64, 2] {
            let id: i64 = sqlx::query_scalar("INSERT INTO messages(dm_id,author,content,created_at,e2ee) VALUES($1,'bob',$2,$3,1) RETURNING id")
                .bind(dm).bind(crate::e2ee::content::PLACEHOLDER).bind(epoch).fetch_one(db).await.unwrap();
            sqlx::query("INSERT INTO e2ee_bodies(message_id,group_id,epoch,sender_leaf,device_id,timer,env,frank) VALUES($1,$2,$3,1,'bob',0,$4,$5)")
                .bind(id).bind(&gid).bind(epoch).bind(vec![1u8,2,3]).bind(format!("commitment-{epoch}")).execute(db).await.unwrap();
        }
        let app = routes(&state);
        let path = format!("/dms/{dm}/messages");
        let (status, _, body) = ask(&app, "GET", &path, &token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            !body.contains("commitment-1") && body.contains("commitment-2"),
            "{body}"
        );
        let (status, _, body) = ask(&app, "GET", &format!("/e2ee/groups/{gid}"), &token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, _, body) = ask(&app, "GET", "/e2ee/application_state", &token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "id":device,"state":"active","keypackages":0,"last_resort_at":null
            })
        );
        assert_eq!(
            ask(&app, "GET", "/e2ee/me", &token).await.0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE e2ee_app_device_groups SET state='waiting'")
            .execute(db)
            .await
            .unwrap();
        let (status, _, body) = ask(&app, "GET", &path, &token).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.contains("commitment-"));
        assert_eq!(
            ask(&app, "GET", "/e2ee/application_state", &token).await.0,
            StatusCode::FORBIDDEN
        );
        sqlx::query("UPDATE e2ee_app_device_groups SET state='listed'")
            .execute(db)
            .await
            .unwrap();
        if idle {
            let cutoff = now - rchat_identity::application_device::UNUSED_GRANT_DAYS * 86400;
            sqlx::query("UPDATE grants SET created_at=$1,last_used_at=$1 WHERE id=$2")
                .bind(cutoff)
                .bind(grant_id)
                .execute(db)
                .await
                .unwrap();
            assert_eq!(
                ask(&app, "GET", "/e2ee/application_state", &token).await.0,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                ask(&app, "GET", "/e2ee/application_state", &token).await.0,
                StatusCode::FORBIDDEN
            );
        } else {
            crate::api::test_util::site_sets(
                &state,
                serde_json::json!({"application_encrypted_access":false}),
            )
            .await;
        }
        let result: (String, String, Option<String>, String, String, i64) = sqlx::query_as(
            "SELECT d.state,d.revoked_reason,g.e2ee_device_id,g.scopes,t.scopes,p.urgent FROM e2ee_devices d
             JOIN grants g ON g.id=d.app_grant JOIN grant_tokens t ON t.grant_id=g.id
             JOIN e2ee_pending p ON p.device_id=d.id WHERE d.id=$1 AND p.op='remove'")
            .bind(&device).fetch_one(db).await.unwrap();
        assert_eq!(
            result,
            (
                "revoked".into(),
                "retired".into(),
                None,
                "dms.read".into(),
                "dms.read".into(),
                1
            )
        );
        crate::api::test_util::site_sets(
            &state,
            serde_json::json!({"application_encrypted_access":true}),
        )
        .await;
        let (status, _, body) = ask(&app, "GET", &path, &token).await;
        assert_eq!(status, StatusCode::OK);
        assert!(!body.contains("commitment-"));
        temp.done(state).await;
    }
}
