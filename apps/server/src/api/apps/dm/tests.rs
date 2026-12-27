use super::*;
use crate::api::{
    apps::{
        Removal, app_record, app_write, check_dm_encryption, installation, open, open_workspace,
        remove_workspace,
    },
    test_util::{each_db, each_db_one_connection},
};
use axum::extract::Query;
use rchat_wire::ReasonKind;
use serde_json::json;

async fn conversation(state: &AppState, a: &str, b: &str) -> i64 {
    sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES($1,$2) RETURNING id")
        .bind(a)
        .bind(b)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

async fn setup(state: &AppState) -> (i64, User, User, User) {
    let account = async |name: &str, admin| {
        db::NewUser::plain(name).admin(admin).add(&state.db).await;
        db::get_user(&state.db, name).await.unwrap().unwrap()
    };
    let alice = account("alice", false).await;
    let bob = account("bob", false).await;
    let other = account("other", true).await;
    (conversation(state, "alice", "bob").await, alice, bob, other)
}

fn definition(key: &str) -> Value {
    json!({
        "format":1, "id":key, "name":"Notes", "author":{"name":"Examples"}, "version":"1.0.0",
        "collections":[{"name":"notes", "fields":[{"name":"title","type":"text"}],
            "see":"author == me", "create":"true", "update":[], "delete":"author == me"}],
        "pages":[{"route":"/notes","title":"Notes","view":{"c":"table","collection":"notes"}}]
    })
}

async fn install(state: &AppState, user: &User, dm: i64, key: &str) -> Result<App, ApiError> {
    let input = serde_json::from_value(json!({"definition":definition(key)})).unwrap();
    install_dm_app(
        State(state.clone()),
        Authed(user.clone()),
        Path(dm),
        Json(input),
    )
    .await
    .map(|Json(app)| app)
}

async fn list(state: &AppState, user: &User, dm: i64) -> Result<WorkspaceList, ApiError> {
    dm_apps(State(state.clone()), Authed(user.clone()), Path(dm))
        .await
        .map(|Json(list)| list)
}

async fn clear(state: &AppState, user: &User, dm: i64, confirm: bool) -> Result<Value, ApiError> {
    let Json(result) = clear_dm_apps(
        State(state.clone()),
        Authed(user.clone()),
        Path(dm),
        Json(ClearDmApps { confirm }),
    )
    .await?;
    Ok(json!(result))
}

async fn can_encrypt(state: &AppState, dm: i64) -> Result<(), ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    seal::dm_place(&mut tx, db::is_sqlite(&state.db), dm).await?;
    check_dm_encryption(&mut tx, dm).await?;
    tx.rollback().await?;
    Ok(())
}

fn hidden<T>(answer: Result<T, ApiError>) {
    let ApiError(status, text, reason) = answer.err().expect("expected a refusal");
    assert_eq!(
        (status, text, reason),
        (StatusCode::NOT_FOUND, not_found().1, None)
    );
}

fn encrypted<T>(answer: Result<T, ApiError>) {
    let ApiError(status, text, reason) = answer.err().expect("encrypted DM");
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(text, "Apps aren't available in encrypted DMs yet.");
    let reason = reason.unwrap();
    assert_eq!(reason.kind, ReasonKind::OffServer);
    assert_eq!(reason.control.as_deref(), Some("apps_encrypted"));
}

#[test]
fn dm_definitions_cannot_bind_roles_or_enable_grants_or_notifications() {
    let mut def = definition("notes");
    for field in [
        "roles",
        "grants",
        "privileges",
        "timers",
        "notifications",
        "actions",
        "webhooks",
    ] {
        def[field] = json!([{"name":"Editor","bind":"everyone"}]);
        assert!(allowed(&def).is_err(), "{field}");
        def[field] = json!([]);
    }
    allowed(&def).unwrap();
    def["roles"] = json!({"bind":"admins"});
    assert!(allowed(&def).is_err());
}

#[tokio::test]
async fn only_the_installer_opens_the_app_and_only_the_pair_can_manage_it() {
    for (state, temp) in each_db_one_connection("apps_dm_access").await {
        let (dm, alice, bob, outsider) = setup(&state).await;
        let second = conversation(&state, "alice", "other").await;
        hidden(list(&state, &outsider, dm).await);
        hidden(install(&state, &outsider, dm, "notes").await);
        hidden(list(&state, &bob, -1).await);
        let app = install(&state, &alice, dm, "notes").await.unwrap();
        assert_eq!(app.dm, Some(dm));
        assert!(app.server.is_empty() && app.can_manage);
        assert!(list(&state, &alice, second).await.unwrap().apps.is_empty());
        let other = install(&state, &outsider, second, "notes").await.unwrap();
        assert_ne!(app.id, other.id);
        hidden(installation(&state, &outsider, app.id).await);
        hidden(installation(&state, &bob, other.id).await);
        let list = list(&state, &bob, dm).await.unwrap();
        assert!(list.can_manage && list.apps.len() == 1);
        assert_eq!(list.apps[0].id, app.id);
        let opened: Vec<i64> = sqlx::query_scalar("SELECT uid FROM app_opened WHERE app=$1")
            .bind(app.id)
            .fetch_all(&state.db)
            .await
            .unwrap();
        assert_eq!(opened, [alice.uid]);
        let messages: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE dm_id=$1")
            .bind(dm)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(messages, 0);
        let unopened = open(&state, &bob, app.id).await.err().unwrap();
        assert_eq!(unopened.0, StatusCode::FORBIDDEN);
        assert_eq!(unopened.2.unwrap().kind, ReasonKind::App);
        hidden(open_workspace(State(state.clone()), Authed(outsider.clone()), Path(app.id)).await);
        let _ = open_workspace(State(state.clone()), Authed(bob.clone()), Path(app.id))
            .await
            .unwrap();
        let (tx, _, actor) = open(&state, &bob, app.id).await.unwrap();
        assert!(actor.manager && !actor.owner && actor.roles.is_empty());
        assert_eq!(actor.name, bob.username);
        tx.commit().await.unwrap();
        let conflict = can_encrypt(&state, dm).await.unwrap_err();
        assert_eq!(conflict.0, StatusCode::CONFLICT);
        assert_eq!(conflict.2.unwrap().kind, ReasonKind::Conflict);
        let _ = remove_workspace(
            State(state.clone()),
            Authed(bob.clone()),
            Path(app.id),
            Query(Removal { revision: 1 }),
        )
        .await
        .unwrap();
        hidden(installation(&state, &alice, app.id).await);
        can_encrypt(&state, dm).await.unwrap();
        let replacement = install(&state, &bob, dm, "notes").await.unwrap();
        assert_ne!(replacement.id, app.id);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn managing_a_dm_app_does_not_override_a_records_read_rule() {
    for (state, temp) in each_db_one_connection("apps_dm_rows").await {
        let (dm, alice, bob, other) = setup(&state).await;
        let app = install(&state, &alice, dm, "notes").await.unwrap();
        let request = serde_json::from_value(json!({
            "writes":[{"op":"create","collection":"notes","values":{"title":"Mine"}}]
        }))
        .unwrap();
        let saved = app_write(
            State(state.clone()),
            Authed(alice.clone()),
            Path(app.id),
            Json(request),
        )
        .await
        .unwrap();
        let id = saved.records[0].id.clone();
        let _ = open_workspace(State(state.clone()), Authed(bob.clone()), Path(app.id))
            .await
            .unwrap();
        for viewer in [bob, other] {
            hidden(
                app_record(
                    State(state.clone()),
                    Authed(viewer),
                    Path((app.id, id.clone())),
                )
                .await,
            );
        }
        let row = app_record(State(state.clone()), Authed(alice), Path((app.id, id)))
            .await
            .unwrap();
        assert_eq!(row.values["title"], "Mine");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn revoked_participation_blocks_and_privacy_close_existing_app_paths() {
    for (state, temp) in each_db_one_connection("apps_dm_revocation").await {
        let (dm, alice, bob, other) = setup(&state).await;
        let app = install(&state, &alice, dm, "notes").await.unwrap();
        let mut stale = alice.clone();
        stale.uid = other.uid;
        hidden(list(&state, &stale, dm).await);
        hidden(open(&state, &stale, app.id).await);
        for (a, b) in [(&alice, &bob), (&bob, &alice)] {
            sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES($1,$2,1)")
                .bind(&a.username)
                .bind(&b.username)
                .execute(&state.db)
                .await
                .unwrap();
            hidden(list(&state, a, dm).await);
            hidden(install(&state, b, dm, "other").await);
            hidden(open(&state, &alice, app.id).await);
            // Exercise the recheck itself as if the block committed while
            // the operation was waiting for the participant locks.
            let mut tx = db::begin_write(&state.db).await.unwrap();
            hidden(still_writable(&mut tx, a, &b.username).await);
            tx.rollback().await.unwrap();
            sqlx::query("DELETE FROM blocks")
                .execute(&state.db)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO user_policy(uid,key,value,set_at) VALUES($1,'dm_writes','false',1)",
            )
            .bind(a.uid)
            .execute(&state.db)
            .await
            .unwrap();
            hidden(list(&state, a, dm).await);
            hidden(list(&state, b, dm).await);
            sqlx::query("DELETE FROM user_policy WHERE uid=$1")
                .bind(a.uid)
                .execute(&state.db)
                .await
                .unwrap();
        }
        sqlx::query("INSERT INTO privacy(username,dms) VALUES('bob','friends')")
            .execute(&state.db)
            .await
            .unwrap();
        hidden(open(&state, &alice, app.id).await);
        sqlx::query("INSERT INTO friends(username,friend,created_at) VALUES('bob','alice',1),('alice','bob',1)")
            .execute(&state.db).await.unwrap();
        assert_eq!(list(&state, &alice, dm).await.unwrap().apps.len(), 1);
        sqlx::query("UPDATE users SET suspended_at=1 WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        hidden(list(&state, &alice, dm).await);
        sqlx::query(
            "UPDATE users SET suspended_at=NULL,password_hash='!purging' WHERE username='bob'",
        )
        .execute(&state.db)
        .await
        .unwrap();
        hidden(list(&state, &alice, dm).await);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_existing_app_obeys_changes_to_site_and_conversation_encryption() {
    for (state, temp) in each_db_one_connection("apps_dm_encryption").await {
        let (dm, alice, bob, other) = setup(&state).await;
        let app = install(&state, &alice, dm, "notes").await.unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('workspace_apps','0') ON CONFLICT(key) DO UPDATE SET value='0'")
            .execute(&state.db).await.unwrap();
        Settings::forget(&state.db);
        let disabled = list(&state, &alice, dm).await.err().unwrap();
        assert_eq!(disabled.2.unwrap().kind, ReasonKind::OffSite);
        sqlx::query("UPDATE settings SET value='1' WHERE key='workspace_apps'")
            .execute(&state.db)
            .await
            .unwrap();
        Settings::forget(&state.db);
        assert!(list(&state, &alice, dm).await.is_ok());
        sqlx::query("INSERT INTO settings(key,value) VALUES('seal_site_from','1')")
            .execute(&state.db)
            .await
            .unwrap();
        encrypted(open(&state, &alice, app.id).await);
        encrypted(install(&state, &bob, dm, "second").await);
        sqlx::query("DELETE FROM settings WHERE key='seal_site_from'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE dms SET seal=1 WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        encrypted(list(&state, &bob, dm).await);
        sqlx::query("UPDATE dms SET seal=0 WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(list(&state, &bob, dm).await.is_ok());
        sqlx::query(
            "INSERT INTO e2ee_spaces(id,dm_id,generation,state,created_by,created_at,updated_at)
                     VALUES('00000000000000000000000000000001',$1,1,'on','bob',1,1)",
        )
        .bind(dm)
        .execute(&state.db)
        .await
        .unwrap();
        encrypted(list(&state, &alice, dm).await);
        encrypted(install(&state, &bob, dm, "second").await);
        hidden(list(&state, &other, dm).await);
        hidden(installation(&state, &other, app.id).await);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn simultaneous_installs_share_the_dm_limit() {
    for (state, temp) in each_db("apps_dm_limit").await {
        let (dm, alice, bob, _) = setup(&state).await;
        for name in ["first", "second", "third", "fourth"] {
            install(&state, &alice, dm, name).await.unwrap();
        }
        let duplicate = install(&state, &bob, dm, "first").await.err().unwrap();
        assert_eq!(duplicate.2.unwrap().kind, ReasonKind::Conflict);
        let (one, two) = tokio::join!(
            install(&state, &alice, dm, "fifth"),
            install(&state, &bob, dm, "sixth")
        );
        assert_ne!(one.is_ok(), two.is_ok());
        let err = one.err().or_else(|| two.err()).unwrap();
        assert_eq!(err.0, StatusCode::CONFLICT);
        let reason = err.2.unwrap();
        assert_eq!(reason.kind, ReasonKind::Limit);
        assert_eq!(reason.control.as_deref(), Some("apps_per_dm"));
        assert_eq!(reason.value, Some(5));
        assert_eq!(list(&state, &bob, dm).await.unwrap().apps.len(), 5);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn confirmed_clear_works_when_apps_are_inaccessible_without_revealing_or_crossing_dms() {
    for (state, temp) in each_db_one_connection("apps_dm_clear").await {
        let (dm, alice, bob, other) = setup(&state).await;
        let separate = conversation(&state, "bob", "other").await;
        install(&state, &other, separate, "notes").await.unwrap();
        let app = install(&state, &alice, dm, "notes").await.unwrap();
        install(&state, &alice, dm, "board").await.unwrap();
        sqlx::query("UPDATE installed_apps SET state='paused' WHERE id=$1")
            .bind(app.id)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
                     VALUES($1,'row','notes','alice',1,1,1,'{}')",
        )
        .bind(app.id)
        .execute(&state.db)
        .await
        .unwrap();

        let original = participant(&state, &alice, dm).await.unwrap();
        sqlx::query("UPDATE dms SET user_b='other' WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        hidden(lock_participant(&state, &alice, &original).await);
        sqlx::query("UPDATE dms SET user_b='bob' WHERE id=$1")
            .bind(dm)
            .execute(&state.db)
            .await
            .unwrap();
        let mut stale = bob.clone();
        stale.uid = other.uid;
        hidden(clear(&state, &stale, dm, true).await);
        hidden(clear(&state, &other, dm, true).await);
        sqlx::query("UPDATE users SET suspended_at=1 WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        hidden(clear(&state, &bob, dm, true).await);
        sqlx::query("UPDATE users SET suspended_at=NULL WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(list(&state, &alice, dm).await.unwrap().apps.len(), 2);

        sqlx::query(
            "INSERT INTO settings(key,value) VALUES('workspace_apps','0'),('seal_site_from','1')
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )
        .execute(&state.db)
        .await
        .unwrap();
        Settings::forget(&state.db);
        sqlx::query("INSERT INTO blocks(blocker,blocked,created_at) VALUES('alice','bob',1)")
            .execute(&state.db)
            .await
            .unwrap();
        hidden(list(&state, &bob, dm).await);
        for body in [
            json!({}),
            json!({"confirm":"true"}),
            json!({"confirm":true,"dm":separate}),
        ] {
            assert!(serde_json::from_value::<ClearDmApps>(body).is_err());
        }
        let refused = clear(&state, &bob, dm, false).await.unwrap_err();
        assert_eq!(refused.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            can_encrypt(&state, dm).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        for user in [&bob, &alice] {
            assert_eq!(
                clear(&state, user, dm, true).await.unwrap(),
                json!({"ok":true})
            );
        }
        can_encrypt(&state, dm).await.unwrap();
        assert_eq!(
            can_encrypt(&state, separate).await.unwrap_err().0,
            StatusCode::CONFLICT
        );
        let remaining: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT COUNT(*) FROM app_opened WHERE app=$1),
                    (SELECT COUNT(*) FROM app_records WHERE app=$1)",
        )
        .bind(app.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(remaining, (0, 0));
        temp.done(state).await;
    }
}
