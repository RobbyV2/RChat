use super::*;
use permit::Approval;
use rchat_fed::call::Ports;
use serde_json::json;
use sqlx::Connection;
use std::collections::BTreeMap;

const NOW: i64 = 1_800_000_000_000;
const INSTANCE: &str = "remote-installation";
const MEMBER: &str = "alice@remote.example:8844";

fn peer() -> Origin {
    Origin::accept("https://remote.example:8844", &Ports::Any).unwrap()
}

fn actor() -> Actor {
    Actor {
        name: MEMBER.into(),
        remote: true,
        now: NOW,
        pepper: b"remote-lease-test".to_vec(),
        roles: vec!["Reader".into()],
        ..Default::default()
    }
}

fn app(id: i64) -> App {
    App {
        id,
        server: "club".into(),
        revision: 7,
        state: "on".into(),
        definition: json!({
            "roles":[{"name":"Reader","bind":"none"},{"name":"Everyone","bind":"everyone"}],
            "collections":[{"name":"items","fields":[],"see":"!me.member && me.role(\"Reader\") && !me.role(\"Everyone\") && !me.admin && !me.owner"}]
        }),
        ..Default::default()
    }
}

fn approvals(roles: &[&str]) -> BTreeMap<String, Approval> {
    BTreeMap::from([(
        MEMBER.into(),
        Approval {
            origin: peer().as_str().to_owned(),
            instance: INSTANCE.into(),
            roles: roles.iter().map(|s| (*s).to_owned()).collect(),
        },
    )])
}

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys=ON",
        "CREATE TABLE servers(name TEXT PRIMARY KEY,creator TEXT,password_hash TEXT,
         seal INTEGER DEFAULT 0,seal_forced INTEGER DEFAULT 0)",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY,server TEXT,dm INTEGER,state TEXT,revision INTEGER,removed_until INTEGER)",
        "CREATE TABLE users(
            uid INTEGER PRIMARY KEY AUTOINCREMENT,username TEXT UNIQUE,suspended_at INTEGER,
            display_name TEXT,password_hash TEXT,password_kind TEXT,avatar_kind TEXT,avatar_color TEXT,
            is_site_admin INTEGER,created_at INTEGER,username_key TEXT,username_key_alt TEXT,
            site_admin_at INTEGER,site_admin_source TEXT)",
        "CREATE TABLE members(server TEXT,username TEXT,gate INTEGER DEFAULT 0,PRIMARY KEY(server,username))",
        "CREATE TABLE server_bans(server TEXT,username TEXT,expires_at INTEGER)",
        "CREATE TABLE member_timeouts(server TEXT,username TEXT,until INTEGER)",
        "CREATE TABLE server_fed_hosts(server TEXT,list TEXT,host TEXT)",
        "CREATE TABLE fed_people(name TEXT,host TEXT,gone_at INTEGER)",
        "CREATE TABLE e2ee_spaces(server TEXT,state TEXT)",
        "INSERT INTO servers(name,creator) VALUES ('club','owner'),('else','owner')",
        "INSERT INTO members(server,username) VALUES ('club','owner'),('else','owner')",
        "INSERT INTO installed_apps VALUES (1,'club',NULL,'on',7,NULL),(2,'club',NULL,'on',7,NULL),(3,'else',NULL,'on',7,NULL)",
    ] {
        sqlx::query(statement).execute(&mut conn).await.unwrap();
    }
    db::NewUser::plain("owner").hash("ok").add(&mut conn).await;
    let ddl = include_str!("../remote.sql").replace("{INT}", "INTEGER");
    for statement in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn
}

async fn approve(conn: &mut AnyConnection, app: &App, version: i64) {
    permit::save(conn, app, 1, version, true, &approvals(&["Reader"]))
        .await
        .unwrap();
}

async fn roles(conn: &mut AnyConnection, app: &App) -> Result<Vec<String>, ApiError> {
    permit::authorized(conn, app, &peer(), INSTANCE, MEMBER, NOW).await
}

#[test]
fn exact_peer_suffix_and_local_account_spelling_are_required() {
    assert!(permit::qualified(MEMBER, &peer()));
    for bad in [
        "alice",
        "alice@remote.example",
        "alice@other.example:8844",
        "Alice@remote.example:8844",
        "alice@remote.example:8844@remote.example:8844",
        "alice\u{200b}@remote.example:8844",
        " alice@remote.example:8844",
        "@remote.example:8844",
    ] {
        assert!(!permit::qualified(bad, &peer()));
    }
    for value in [
        json!({"member":MEMBER,"roles":[],"manager":true}),
        json!({"member":MEMBER,"owner":true}),
    ] {
        assert!(serde_json::from_value::<AppRemoteMember>(value).is_err());
    }
}

#[tokio::test]
async fn server_opt_in_and_explicit_roles_do_not_create_a_local_membership() {
    let mut db = database().await;
    let app = app(1);
    let initial = permit::read(&mut db, &app, 1).await.unwrap();
    assert!(!initial.enabled);
    assert_eq!(initial.revision, 0);
    assert!(roles(&mut db, &app).await.is_err());
    approve(&mut db, &app, 0).await;
    assert_eq!(roles(&mut db, &app).await.unwrap(), ["Reader"]);
    let projection =
        super::super::rules::visible(&app.definition, "items", &actor(), "owner", &json!({}));
    assert_eq!(projection, Some(json!({})));
    assert!(
        permit::authorized(&mut db, &app, &peer(), "replacement", MEMBER, NOW)
            .await
            .is_err()
    );
    assert!(
        permit::authorized(
            &mut db,
            &app,
            &peer(),
            INSTANCE,
            "bob@remote.example:8844",
            NOW
        )
        .await
        .is_err()
    );
    assert!(!permit::read(&mut db, &app, 2).await.unwrap().enabled);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM members WHERE username=$1")
        .bind(MEMBER)
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(count, 0);
    let mut no_role = app;
    no_role.definition["roles"] = json!([]);
    assert!(roles(&mut db, &no_role).await.is_err());
}

#[tokio::test]
async fn leases_rotate_expire_and_cannot_be_spent_on_another_session_or_revision() {
    let mut db = database().await;
    let target = app(1);
    let mut who = actor();
    approve(&mut db, &target, 0).await;
    let s = "a".repeat(64);
    let other = "b".repeat(64);
    assert!(
        leases::verify(&mut db, &target, &peer(), INSTANCE, &who, &s, None)
            .await
            .is_ok()
    );
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_remote_sessions")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    let (old, end) = subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, None)
        .await
        .unwrap();
    assert_eq!(end, NOW + 300_000);
    assert!(leases::nonce(&old));
    assert!(
        subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, None)
            .await
            .is_err()
    );
    let stored: (String, String) =
        sqlx::query_as("SELECT lease_key,sealed_lease FROM app_remote_sessions")
            .fetch_one(&mut db)
            .await
            .unwrap();
    assert!(stored.0 != old && stored.1 != old);
    let targets = push_targets(&mut db, 1, 7, NOW, &who.pepper).await.unwrap();
    assert_eq!(targets.len(), 1);
    let t = &targets[0];
    assert_eq!(next_push(&mut db, t).await.unwrap(), 1);
    assert_eq!(next_push(&mut db, t).await.unwrap(), 2);
    assert!(
        push_targets(&mut db, 1, 7, NOW, b"wrong")
            .await
            .unwrap()
            .is_empty()
    );
    let mut newer = app(1);
    newer.revision += 1;
    for wrong in [app(2), newer] {
        assert!(
            leases::verify(&mut db, &wrong, &peer(), INSTANCE, &who, &s, Some(&old))
                .await
                .is_err()
        );
    }
    for malformed in ["", "short", &"x".repeat(64)] {
        assert!(!leases::nonce(malformed));
    }
    assert!(
        leases::verify(
            &mut db,
            &target,
            &peer(),
            "replacement",
            &who,
            &s,
            Some(&old)
        )
        .await
        .is_err()
    );
    assert!(
        leases::verify(
            &mut db,
            &target,
            &peer(),
            INSTANCE,
            &who,
            &other,
            Some(&old)
        )
        .await
        .is_err()
    );
    let mut bob = actor();
    bob.name = "bob@remote.example:8844".into();
    assert!(
        leases::verify(&mut db, &target, &peer(), INSTANCE, &bob, &s, Some(&old))
            .await
            .is_err()
    );
    who.now += 5;
    let (new, end) = subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, Some(&old))
        .await
        .unwrap();
    assert!(new != old);
    assert_eq!(next_push(&mut db, t).await.unwrap(), 0);
    assert!(
        subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, Some(&old))
            .await
            .is_err()
    );
    let fresh = push_targets(&mut db, 1, 7, who.now, &who.pepper)
        .await
        .unwrap();
    assert_eq!(next_push(&mut db, &fresh[0]).await.unwrap(), 1);
    who.now = end - 1;
    leases::verify(&mut db, &target, &peer(), INSTANCE, &who, &s, Some(&new))
        .await
        .unwrap();
    who.now = end;
    assert!(
        subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, Some(&new))
            .await
            .is_err()
    );
    leases::sweep(&mut db, end, true).await.unwrap();
    assert!(
        subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn replacement_retires_every_session_and_refuses_reentry_until_every_ack() {
    let mut db = database().await;
    let target = app(1);
    let who = actor();
    approve(&mut db, &target, 0).await;
    let (s, t) = ("a".repeat(64), "b".repeat(64));
    let (token, _) = subscribe(&mut db, &peer(), INSTANCE, &who, &target, &s, None)
        .await
        .unwrap();
    subscribe(&mut db, &peer(), INSTANCE, &who, &target, &t, None)
        .await
        .unwrap();
    // A failed owner edit rolls back both grant changes and the durable jobs.
    let mut tx = db.begin().await.unwrap();
    permit::save(&mut tx, &target, 1, 1, true, &approvals(&[]))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    leases::verify(&mut db, &target, &peer(), INSTANCE, &who, &s, Some(&token))
        .await
        .unwrap();
    permit::save(&mut db, &target, 1, 1, true, &approvals(&[]))
        .await
        .unwrap();
    assert_eq!(permit::read(&mut db, &target, 1).await.unwrap().pending, 2);
    assert!(roles(&mut db, &target).await.is_err());
    assert!(
        leases::verify(&mut db, &target, &peer(), INSTANCE, &who, &s, Some(&token))
            .await
            .is_err()
    );
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM app_remote_sessions WHERE sealed_lease IS NOT NULL OR lease_key IS NOT NULL")
        .fetch_one(&mut db).await.unwrap();
    assert_eq!(count, 0);
    let first = leases::reserve(&mut db, s.clone(), NOW)
        .await
        .unwrap()
        .unwrap();
    assert!(
        leases::reserve(&mut db, s.clone(), NOW)
            .await
            .unwrap()
            .is_none()
    );
    let retry = leases::reserve(&mut db, s.clone(), NOW + 60_000)
        .await
        .unwrap()
        .unwrap();
    // A late response from a worker which lost the job cannot clear it.
    leases::finish(&mut db, &first, NOW + 61_000, true)
        .await
        .unwrap();
    leases::finish(&mut db, &retry, NOW + 62_000, false)
        .await
        .unwrap();
    assert!(
        leases::reserve(&mut db, s.clone(), NOW + 62_001)
            .await
            .unwrap()
            .is_none()
    );
    leases::sweep(&mut db, NOW + 100_000_000, true)
        .await
        .unwrap();
    let retry = leases::reserve(&mut db, s.clone(), NOW + 100_000_000)
        .await
        .unwrap()
        .unwrap();
    leases::finish(&mut db, &retry, NOW + 100_000_000, true)
        .await
        .unwrap();
    assert!(roles(&mut db, &target).await.is_err());
    let last = leases::reserve(&mut db, t, NOW + 100_000_000)
        .await
        .unwrap()
        .unwrap();
    leases::finish(&mut db, &last, NOW + 100_000_000, true)
        .await
        .unwrap();
    assert!(roles(&mut db, &target).await.unwrap().is_empty());
    assert!(
        leases::verify(&mut db, &target, &peer(), INSTANCE, &who, &s, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn the_server_switch_and_access_revision_span_apps_but_never_servers() {
    let mut db = database().await;
    let one = app(1);
    let two = app(2);
    let mut other = app(3);
    other.server = "else".into();
    approve(&mut db, &one, 0).await;
    assert!(roles(&mut db, &two).await.is_err());
    approve(&mut db, &two, 1).await;
    approve(&mut db, &other, 0).await;
    let stale = permit::save(&mut db, &one, 1, 1, false, &BTreeMap::new())
        .await
        .unwrap_err();
    assert_eq!(stale.status(), StatusCode::CONFLICT);
    for (app, session) in [(&one, "1"), (&two, "2"), (&other, "3")] {
        subscribe(
            &mut db,
            &peer(),
            INSTANCE,
            &actor(),
            app,
            &session.repeat(64),
            None,
        )
        .await
        .unwrap();
    }
    permit::save(&mut db, &one, 1, 2, false, &BTreeMap::new())
        .await
        .unwrap();
    let access = permit::read(&mut db, &two, 1).await.unwrap();
    assert!(!access.enabled && access.members.is_empty());
    assert_eq!(access.pending, 2);
    assert_eq!(access.revision, 3);
    assert!(roles(&mut db, &one).await.is_err());
    assert!(roles(&mut db, &two).await.is_err());
    assert!(roles(&mut db, &other).await.is_ok());
    invalidate(&mut db, 3).await.unwrap();
    sqlx::query("DELETE FROM installed_apps WHERE id=3")
        .execute(&mut db)
        .await
        .unwrap();
    leases::sweep(&mut db, NOW + 500_000, true).await.unwrap();
    assert!(
        leases::reserve(&mut db, "3".repeat(64), NOW + 500_000)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn host_bans_place_gates_and_identity_changes_block_existing_approvals() {
    let mut db = database().await;
    let one = app(1);
    approve(&mut db, &one, 0).await;
    for change in [
        "INSERT INTO server_fed_hosts VALUES ('club','ban','remote.example:8844')",
        "INSERT INTO member_timeouts VALUES ('club','alice@remote.example:8844',1800000001)",
        "INSERT INTO server_bans VALUES ('club','alice@remote.example:8844',NULL)",
        "INSERT INTO fed_people VALUES ('alice@remote.example:8844','remote.example:8844',1)",
        "INSERT INTO members VALUES ('club','alice@remote.example:8844',2)",
        "INSERT INTO e2ee_spaces VALUES ('club','on')",
        "UPDATE members SET gate=2 WHERE username='owner'",
        "UPDATE servers SET creator='replacement'",
        "UPDATE users SET suspended_at=1",
        "UPDATE installed_apps SET state='paused'",
        "UPDATE installed_apps SET revision=8",
    ] {
        let mut tx = db.begin().await.unwrap();
        sqlx::query(change).execute(&mut *tx).await.unwrap();
        assert!(roles(&mut tx, &one).await.is_err(), "{change}");
        tx.rollback().await.unwrap();
    }
    assert!(roles(&mut db, &one).await.is_ok());
}

#[tokio::test]
async fn a_lost_owner_or_disabled_feature_leaves_a_durable_revoke() {
    for site_enabled in [true, false] {
        let mut db = database().await;
        let one = app(1);
        approve(&mut db, &one, 0).await;
        subscribe(
            &mut db,
            &peer(),
            INSTANCE,
            &actor(),
            &one,
            &"c".repeat(64),
            None,
        )
        .await
        .unwrap();
        if site_enabled {
            sqlx::query("UPDATE servers SET creator=NULL")
                .execute(&mut db)
                .await
                .unwrap();
        }
        leases::sweep(&mut db, NOW + 5000, site_enabled)
            .await
            .unwrap();
        assert!(
            leases::reserve(&mut db, "c".repeat(64), NOW + 5000)
                .await
                .unwrap()
                .is_some()
        );
    }
}

#[tokio::test]
async fn owner_routes_reject_managers_and_conflicting_edits_on_one_connection() {
    use crate::api::{
        access::perms::Perm,
        apps::{InstallWorkspace, install_workspace},
        test_util::{add_member, each_db_one_connection},
    };
    for (state, temp) in each_db_one_connection("remote_app_owner").await {
        sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES('study','Study','jan',1)")
            .execute(&state.db).await.unwrap();
        for name in ["jan", "lee"] {
            db::NewUser::plain(name).add(&state.db).await;
            add_member(&state.db, "study", name, 1, Perm::ManageApps as i64, 1).await;
        }
        let jan = db::get_user(&state.db, "jan").await.unwrap().unwrap();
        let lee = db::get_user(&state.db, "lee").await.unwrap().unwrap();
        let definition = json!({
            "format":1,"id":"notes","name":"Notes","version":"1.0.0","author":{"name":"Examples"},
            "collections":[{"name":"items","fields":[{"name":"title","type":"text"}],
                "see":"true","create":"me.member","update":[],"delete":"false"}],
            "pages":[{"route":"/items","title":"Notes","view":{"c":"table","collection":"items"}}]
        });
        let installed = install_workspace(
            State(state.clone()),
            Authed(jan.clone()),
            Path("study".into()),
            Json(InstallWorkspace { definition }),
        )
        .await
        .unwrap();
        let id = installed.id;
        let edit = || {
            Json(AppRemoteManage {
                enabled: false,
                revision: 0,
                app_revision: installed.revision,
                members: vec![],
            })
        };
        assert_eq!(
            app_remote_access(State(state.clone()), Authed(lee.clone()), Path(id))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            app_remote_manage(State(state.clone()), Authed(lee), Path(id), edit())
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let initial = app_remote_access(State(state.clone()), Authed(jan.clone()), Path(id))
            .await
            .unwrap();
        assert!(!initial.enabled && initial.members.is_empty());
        let saved = app_remote_manage(State(state.clone()), Authed(jan.clone()), Path(id), edit())
            .await
            .unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(
            app_remote_manage(State(state.clone()), Authed(jan), Path(id), edit())
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn sweeper_revokes_on_moderation_or_encryption_without_waiting_for_an_app_call() {
    let mut db = database().await;
    let one = app(1);
    approve(&mut db, &one, 0).await;
    let s = "f".repeat(64);
    subscribe(&mut db, &peer(), INSTANCE, &actor(), &one, &s, None)
        .await
        .unwrap();
    for change in [
        "UPDATE servers SET seal_forced=1",
        "INSERT INTO e2ee_spaces VALUES ('club','on')",
        "INSERT INTO server_fed_hosts VALUES ('club','ban','remote.example:8844')",
        "INSERT INTO server_bans VALUES ('club','alice@remote.example:8844',NULL)",
        "UPDATE users SET suspended_at=1",
        "UPDATE members SET gate=2",
    ] {
        let mut tx = db.begin().await.unwrap();
        sqlx::query(change).execute(&mut *tx).await.unwrap();
        leases::sweep(&mut tx, NOW + 5000, true).await.unwrap();
        assert!(
            leases::reserve(&mut tx, s.clone(), NOW + 5000)
                .await
                .unwrap()
                .is_some(),
            "{change}"
        );
        tx.rollback().await.unwrap();
    }
}
