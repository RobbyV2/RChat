use super::*;
use crate::api::access::perms::Perm;
use crate::api::test_util::{add_member, each_db_one_connection};
use serde_json::json;

async fn member_of(state: &AppState, name: &str, mask: Option<i64>) -> User {
    db::NewUser::plain(name).add(&state.db).await;
    if let Some(mask) = mask {
        add_member(&state.db, "rchat", name, i64::from(mask != 0), mask, 1).await;
    }
    db::get_user(&state.db, name).await.unwrap().unwrap()
}

fn definition() -> Value {
    json!({
        "format":1,"id":"notes","name":"Notes","version":"1.0.0","author":{"name":"Examples"},
        "roles":[{"name":"Editor","label":"Editor","bind":"admins"}],
        "collections":[{"name":"notes","fields":[{"name":"title","type":"text","required":true}],
            "see":"author == me","create":"true","update":[{"fields":"*","rule":"author == me"}],"delete":"author == me"}],
        "signals":[{"name":"refresh","send":"me.role(\"Editor\")","receive":"true","fields":[{"name":"topic","type":"text"}]}],
        "pages":[{"route":"/notes","title":"Notes","view":{"c":"table","collection":"notes","label":"Notes"}}]
    })
}

fn denied<T>(result: Result<T, ApiError>) {
    assert!(matches!(result, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
}

async fn install(state: &AppState, user: &User) -> Result<App, ApiError> {
    Ok(install_workspace(
        State(state.clone()),
        Authed(user.clone()),
        Path("rchat".into()),
        Json(InstallWorkspace {
            definition: definition(),
        }),
    )
    .await?
    .0)
}

async fn change(state: &AppState, user: &User, id: i64, json: Value) -> Result<App, ApiError> {
    Ok(update_workspace(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Json(serde_json::from_value(json).unwrap()),
    )
    .await?
    .0)
}

#[tokio::test]
async fn installed_app_rechecks_membership_masks_and_versions_without_reentering_pool() {
    for (state, temp) in each_db_one_connection("apps_access").await {
        let manager = member_of(&state, "alice", Some(Perm::ManageApps as i64)).await;
        let bob = member_of(&state, "bob", Some(0)).await;
        let outsider = member_of(&state, "other", None).await;
        denied(install(&state, &bob).await);
        denied(install(&state, &outsider).await);
        let app = install(&state, &manager).await.unwrap();
        assert!(app.can_manage);
        let id = app.id;
        sqlx::query("UPDATE servers SET seal_forced=1 WHERE name='rchat'")
            .execute(&state.db)
            .await
            .unwrap();
        denied(open(&state, &manager, id).await);
        denied(open(&state, &bob, id).await);
        sqlx::query("UPDATE servers SET seal_forced=0 WHERE name='rchat'")
            .execute(&state.db)
            .await
            .unwrap();
        denied(open(&state, &outsider, id).await);
        denied(open(&state, &manager, id + 999).await);
        let write = serde_json::from_value(
            json!({"writes":[{"op":"create","collection":"notes","values":{"title":"Private"}}]}),
        )
        .unwrap();
        let saved = app_write(
            State(state.clone()),
            Authed(bob.clone()),
            Path(id),
            Json(write),
        )
        .await
        .unwrap();
        let record = saved.records[0].id.clone();
        let bad_batch = serde_json::from_value(json!({"writes":[
           {"op":"update","id":record,"version":1,"values":{"title":"Must roll back"}},
           {"op":"update","id":record,"version":1,"values":{"title":"Conflict"}}
        ]}))
        .unwrap();
        assert!(matches!(
            app_write(
                State(state.clone()),
                Authed(bob.clone()),
                Path(id),
                Json(bad_batch)
            )
            .await,
            Err(ApiError(StatusCode::CONFLICT, _, _))
        ));
        denied(
            app_record(
                State(state.clone()),
                Authed(manager.clone()),
                Path((id, record.clone())),
            )
            .await,
        );
        assert_eq!(
            app_record(
                State(state.clone()),
                Authed(bob.clone()),
                Path((id, record))
            )
            .await
            .unwrap()
            .values["title"],
            "Private"
        );
        for gate in [2, 3] {
            sqlx::query("UPDATE members SET gate=$1 WHERE username='bob'")
                .bind(gate as i64)
                .execute(&state.db)
                .await
                .unwrap();
            denied(open(&state, &bob, id).await);
        }
        sqlx::query("UPDATE members SET gate=0 WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        let paused = change(&state, &manager, id, json!({"revision":1,"state":"paused"}))
            .await
            .unwrap();
        assert_eq!(paused.revision, 2);
        denied(open(&state, &manager, id).await);
        denied(open(&state, &bob, id).await);
        assert!(matches!(
            change(&state, &manager, id, json!({"revision":1,"state":"on"})).await,
            Err(ApiError(StatusCode::CONFLICT, _, _))
        ));
        change(&state, &manager, id, json!({"revision":2,"state":"on"}))
            .await
            .unwrap();
        let _ = remove_workspace(
            State(state.clone()),
            Authed(manager.clone()),
            Path(id),
            Query(Removal { revision: 3 }),
        )
        .await
        .unwrap();
        denied(open(&state, &bob, id).await);
        change(&state, &manager, id, json!({"revision":4,"state":"on"}))
            .await
            .unwrap();
        let mut next = definition();
        next["version"] = json!("1.1.0");
        assert!(
            change(
                &state,
                &manager,
                id,
                json!({"revision":5,"definition":next})
            )
            .await
            .unwrap()
            .rollback
        );
        let restored = change(&state, &manager, id, json!({"revision":6,"rollback":true}))
            .await
            .unwrap();
        assert_eq!(restored.definition["version"], "1.0.0");
        assert!(!restored.rollback);
        sqlx::query("DELETE FROM members WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        denied(open(&state, &bob, id).await);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn signal_receivers_use_their_own_roles_and_the_current_revision() {
    let mut app = App {
        id: 1,
        revision: 1,
        definition: definition(),
        ..Default::default()
    };
    let mut editor = Actor {
        manager: true,
        name: "alice".into(),
        ..Default::default()
    };
    editor.bind(&app.definition);
    let bob = Actor {
        name: "bob".into(),
        ..Default::default()
    };
    let args = json!({"topic":"page"});
    assert!(rules::signal(&app.definition, "refresh", &bob, &args).is_err());
    let values = rules::signal(&app.definition, "refresh", &editor, &args).unwrap();
    let queue = Signals::default();
    queue
        .send(
            &app,
            AppSignal {
                id: "x".into(),
                name: "refresh".into(),
                from: editor.name,
                values,
            },
            &crate::clock::Clock::fixed(2_000),
            None,
        )
        .await;
    assert_eq!(queue.visible(&app, &bob, None).len(), 1);
    assert!(queue.visible(&app, &bob, Some("x")).is_empty());
    app.revision += 1;
    assert!(queue.visible(&app, &bob, None).is_empty());
}
