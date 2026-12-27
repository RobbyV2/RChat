use super::*;
use crate::db::NewUser;
use serde_json::json;
use sqlx::Connection;
use std::sync::Arc;

const NOW: i64 = 1_800_000_000_000;

pub(super) fn actor(name: &str) -> Actor {
    Actor {
        name: name.into(),
        now: NOW,
        manager: name == "alice",
        ..Default::default()
    }
}

pub(super) fn app() -> App {
    App {
        id: 1,
        state: "on".into(),
        server: "club".into(),
        definition: json!({
            "format":1, "version":"1.0.0", "name":"Notes", "id":"notes", "author":{"name":"Examples"},
            "privileges":[{"name":"view","label":"View"},{"name":"edit","label":"Edit"}],
            "collections":[{
                "name":"items","fields":[{"name":"title","type":"text"},{"name":"note","type":"text"}],
                "see":"author == me || me.can(\"view\")", "create":"true", "delete":"author == me",
                "update":[{"fields":["title"],"rule":"me.can(\"edit\", id)"}],
                "see_fields":[{"fields":["note","author"],"rule":"author == me"}]
            }], "pages":[]
        }),
        ..Default::default()
    }
}

pub(super) fn grant(who: &str) -> NewAppGrant {
    NewAppGrant {
        scope: "one".into(),
        who: format!("u:{who}"),
        privilege: "view".into(),
        expires: None,
        can_regrant: false,
    }
}

pub(super) async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut db = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys=ON",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY)",
        "CREATE TABLE users(
            uid INTEGER PRIMARY KEY AUTOINCREMENT,username TEXT UNIQUE,suspended_at INTEGER,totp_at INTEGER,
            display_name TEXT,password_hash TEXT,password_kind TEXT,avatar_kind TEXT,avatar_color TEXT,
            is_site_admin INTEGER,created_at INTEGER,username_key TEXT,username_key_alt TEXT,
            site_admin_at INTEGER,site_admin_source TEXT)",
        "CREATE TABLE servers(name TEXT PRIMARY KEY,creator TEXT,mod_totp INTEGER NOT NULL DEFAULT 0)",
        "CREATE TABLE roles(id INTEGER PRIMARY KEY,server TEXT,perms INTEGER,requires_totp INTEGER DEFAULT 0)",
        "CREATE TABLE user_roles(server TEXT,username TEXT,role_id INTEGER REFERENCES roles(id) ON DELETE CASCADE)",
        "CREATE TABLE members(server TEXT,username TEXT,gate INTEGER DEFAULT 0,is_admin INTEGER DEFAULT 0,perms INTEGER DEFAULT 0,PRIMARY KEY(server,username))",
        "INSERT INTO servers(name,creator) VALUES ('club','alice')",
        "CREATE TABLE member_timeouts(server TEXT,username TEXT,until INTEGER)",
        "CREATE TABLE server_bans(server TEXT,username TEXT,expires_at INTEGER)",
        "INSERT INTO installed_apps VALUES (1),(2)",
        "INSERT INTO members(server,username) VALUES ('club','alice'),('club','bob'),('club','tom'),('else','sam'),('club','kim'),('club','lou')",
        "UPDATE members SET is_admin=1 WHERE username='alice'",
    ] {
        sqlx::query(statement).execute(&mut db).await.unwrap();
    }
    for name in ["alice", "bob", "tom", "sam", "kim", "lou"] {
        NewUser::plain(name).hash("ok").add(&mut db).await;
    }
    for ddl in [
        include_str!("../records.sql"),
        include_str!("../grants.sql"),
    ] {
        let ddl = ddl
            .replace("{INT}", "INTEGER")
            .replace("{ID}", "INTEGER PRIMARY KEY AUTOINCREMENT");
        for statement in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
                .execute(&mut db)
                .await
                .unwrap();
        }
    }
    for trigger in triggers::SQLITE {
        sqlx::query(trigger).execute(&mut db).await.unwrap();
    }
    for (app, id, author) in [
        (1_i64, "one", "alice"),
        (1, "other", "alice"),
        (2, "one", "alice"),
        (1, "hidden", "tom"),
    ] {
        sqlx::query(
            "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
            VALUES($1,$2,'items',$3,1,1,1,$4)",
        )
        .bind(app)
        .bind(id)
        .bind(author)
        .bind(r#"{"title":"shared","note":"private"}"#)
        .execute(&mut db)
        .await
        .unwrap();
    }
    db
}

async fn load(db: &mut AnyConnection, app: &App, uid: i64, mut actor: Actor) -> Actor {
    actor.grants = Arc::new(held(db, app, &actor, uid).await.unwrap());
    actor
}

#[tokio::test]
async fn direct_grants_do_not_bypass_visibility_masks_or_scope() {
    let mut db = database().await;
    let mut app = app();
    rules::validate(&app.definition).unwrap();
    let alice = actor("alice");
    let bob = actor("bob");
    assert!(records::read(&mut db, &app, &bob, "one").await.is_err());
    assert!(
        store::issue(&mut db, &app, &bob, 2, grant("tom"))
            .await
            .is_err()
    );
    assert!(
        store::issue(
            &mut db,
            &app,
            &alice,
            1,
            NewAppGrant {
                scope: "hidden".into(),
                ..grant("bob")
            }
        )
        .await
        .is_err()
    );
    let first = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        json!({"id":first.id,"scope":"one","who":"u:bob","priv":"view"})
    );
    let dup = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap_err();
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    let bob = load(&mut db, &app, 2, bob).await;
    let record = records::read(&mut db, &app, &bob, "one").await.unwrap();
    assert_eq!(record.values, json!({"title":"shared"}));
    assert_eq!(record.author, "");
    assert!(records::read(&mut db, &app, &bob, "other").await.is_err());
    assert!(
        records::check_update(&mut db, &app, &bob, "one", &json!({"title":"new"}))
            .await
            .is_err()
    );
    assert!(!bob.grants.allows(None, "view"));
    assert!(!bob.grants.allows(Some("one"), "edit"));
    assert!(!bob.grants.allows(Some("other"), "view"));
    store::issue(
        &mut db,
        &app,
        &alice,
        1,
        NewAppGrant {
            privilege: "edit".into(),
            ..grant("bob")
        },
    )
    .await
    .unwrap();
    let bob = load(&mut db, &app, 2, bob).await;
    records::check_update(&mut db, &app, &bob, "one", &json!({"title":"new"}))
        .await
        .unwrap();
    assert!(
        records::check_update(&mut db, &app, &bob, "one", &json!({"note":"new"}))
            .await
            .is_err()
    );

    app.id = 2;
    let elsewhere = load(&mut db, &app, 2, actor("bob")).await;
    assert!(
        records::read(&mut db, &app, &elsewhere, "one")
            .await
            .is_err()
    );
    assert!(
        revoke::grant(&mut db, &app, &alice, 1, first.id, false)
            .await
            .is_err()
    );
    app.id = 1;
    app.dm = Some(8);
    assert!(
        !held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
    assert!(
        store::list(&mut db, &app, &alice, 1, "one", 0)
            .await
            .is_err()
    );
    assert!(
        store::issue(&mut db, &app, &alice, 1, grant("tom"))
            .await
            .is_err()
    );
    assert!(
        revoke::grant(&mut db, &app, &alice, 1, first.id, false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn recipients_cannot_enumerate_or_revoke_another_holders_grant() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let b = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
    let t = store::issue(&mut db, &app, &alice, 1, grant("tom"))
        .await
        .unwrap();
    let bob = load(&mut db, &app, 2, actor("bob")).await;
    let own = store::list(&mut db, &app, &bob, 2, "one", 0).await.unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(own[0].id, b.id);
    let all = store::list(&mut db, &app, &alice, 1, "one", 0)
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    let after = store::list(&mut db, &app, &alice, 1, "one", b.id)
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, t.id);
    for id in [t.id, t.id + 1] {
        let error = revoke::grant(&mut db, &app, &bob, 2, id, false)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::NOT_FOUND);
    }
    revoke::grant(&mut db, &app, &bob, 2, b.id, false)
        .await
        .unwrap();
    revoke::grant(&mut db, &app, &alice, 1, t.id, false)
        .await
        .unwrap();
    assert!(
        !held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
    assert!(
        store::list(&mut db, &app, &alice, 1, "one", 0)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn membership_timeouts_and_account_numbers_are_rechecked() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    for target in ["sam", "absent"] {
        assert!(
            store::issue(&mut db, &app, &alice, 1, grant(target))
                .await
                .is_err()
        );
    }
    store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
    for (deny, restore) in [
        (
            "UPDATE members SET gate=1 WHERE username='bob'",
            "UPDATE members SET gate=0",
        ),
        (
            "INSERT INTO member_timeouts VALUES('club','bob',1800000001)",
            "DELETE FROM member_timeouts",
        ),
        (
            "INSERT INTO server_bans VALUES('club','bob',NULL)",
            "DELETE FROM server_bans",
        ),
        (
            "UPDATE users SET suspended_at=1 WHERE uid=2",
            "UPDATE users SET suspended_at=NULL",
        ),
        (
            "UPDATE users SET password_hash='!purging' WHERE uid=2",
            "UPDATE users SET password_hash='ok'",
        ),
        (
            "DELETE FROM members WHERE username='bob'",
            "INSERT INTO members(server,username,gate) VALUES('club','bob',0)",
        ),
    ] {
        sqlx::query(deny).execute(&mut db).await.unwrap();
        assert!(
            !held(&mut db, &app, &bob, 2)
                .await
                .unwrap()
                .allows(Some("one"), "view")
        );
        assert!(
            store::list(&mut db, &app, &alice, 1, "one", 0)
                .await
                .unwrap()
                .is_empty()
        );
        let req = NewAppGrant {
            scope: "other".into(),
            ..grant("bob")
        };
        assert!(store::issue(&mut db, &app, &alice, 1, req).await.is_err());
        sqlx::query(restore).execute(&mut db).await.unwrap();
        assert!(
            held(&mut db, &app, &bob, 2)
                .await
                .unwrap()
                .allows(Some("one"), "view")
        );
    }
    sqlx::query("DELETE FROM users WHERE uid=2")
        .execute(&mut db)
        .await
        .unwrap();
    NewUser::plain("bob").add(&mut db).await;
    let replacement: i64 = sqlx::query_scalar("SELECT uid FROM users WHERE username='bob'")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_ne!(replacement, 2);
    for uid in [2, replacement] {
        assert!(
            !held(&mut db, &app, &bob, uid)
                .await
                .unwrap()
                .allows(Some("one"), "view")
        );
    }
}

#[tokio::test]
async fn expiry_releases_the_unique_key_and_record_deletion_revokes_access() {
    let mut db = database().await;
    let app = app();
    let mut alice = actor("alice");
    for expires in [NOW, NOW - 1, NOW + MAX_DURATION + 1, i64::MAX] {
        let req = NewAppGrant {
            expires: Some(expires),
            ..grant("bob")
        };
        assert!(store::issue(&mut db, &app, &alice, 1, req).await.is_err());
    }
    let req = NewAppGrant {
        expires: Some(NOW + 1000),
        ..grant("bob")
    };
    let first = store::issue(&mut db, &app, &alice, 1, req).await.unwrap();
    let mut bob = actor("bob");
    bob.now += 999;
    assert!(
        held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
    bob.now += 1;
    alice.now = bob.now;
    assert!(
        !held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
    let second = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
    assert_ne!(first.id, second.id);
    assert!(
        revoke::grant(&mut db, &app, &alice, 1, first.id, false)
            .await
            .is_err()
    );
    sqlx::query("DELETE FROM app_records WHERE app=1 AND id='one'")
        .execute(&mut db)
        .await
        .unwrap();
    assert!(
        !held(&mut db, &app, &bob, 2)
            .await
            .unwrap()
            .allows(Some("one"), "view")
    );
}

#[test]
fn grant_request_rejects_forged_authority_and_defaults_to_nontransferable() {
    let mut body = json!({"scope":"one","who":"u:bob","priv":"view"});
    assert!(
        !serde_json::from_value::<NewAppGrant>(body.clone())
            .unwrap()
            .can_regrant
    );
    body["can_regrant"] = json!(false);
    assert!(
        !serde_json::from_value::<NewAppGrant>(body.clone())
            .unwrap()
            .can_regrant
    );
    body["can_regrant"] = json!("true");
    assert!(serde_json::from_value::<NewAppGrant>(body).is_err());
    for field in ["parent_id", "granted_by", "depth", "uid", "link", "cascade"] {
        let mut req = json!({"scope":"one","who":"u:bob","priv":"view"});
        req[field] = json!(true);
        assert!(serde_json::from_value::<NewAppGrant>(req).is_err());
    }
}

#[tokio::test]
async fn direct_grants_reject_unknown_recipients_privileges_and_overflow() {
    let mut db = database().await;
    let app = app();
    let alice = actor("alice");
    for who in ["*", "r:Teacher", "bob", "u:", "u:bob@elsewhere"] {
        let req = NewAppGrant {
            who: who.into(),
            ..grant("bob")
        };
        assert!(store::issue(&mut db, &app, &alice, 1, req).await.is_err());
    }
    let req = NewAppGrant {
        privilege: "other".into(),
        ..grant("bob")
    };
    assert!(store::issue(&mut db, &app, &alice, 1, req).await.is_err());

    let mut tx = db.begin().await.unwrap();
    for i in 0..MAX_GRANTS {
        NewUser::plain(&format!("member-{i}")).add(&mut *tx).await;
    }
    tx.commit().await.unwrap();
    sqlx::query(
        "INSERT INTO members(server,username) SELECT 'club',username FROM users WHERE username LIKE 'member-%'",
    )
    .execute(&mut db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO app_grants(app,scope,uid,privilege,granted_by,created_at)
                 SELECT 1,'one',uid,'view',1,1 FROM users WHERE username LIKE 'member-%'",
    )
    .execute(&mut db)
    .await
    .unwrap();
    let err = store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let page = store::list(&mut db, &app, &alice, 1, "one", 0)
        .await
        .unwrap();
    assert_eq!(page.len(), 50);
    sqlx::query("DELETE FROM users WHERE username='member-0'")
        .execute(&mut db)
        .await
        .unwrap();
    store::issue(&mut db, &app, &alice, 1, grant("bob"))
        .await
        .unwrap();
}
