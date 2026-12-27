use super::super::{
    ApiError, App, AppState, Authed, InstallWorkspace, Json, Path, Query, State, StatusCode, User,
    app_record, app_write, db, discussion, dm, grants, install_workspace, office, open, records,
    update_workspace, workspace_apps,
};
use super::sweep;
use crate::api::{
    access::perms::Perm,
    test_util::{add_member, each_db_one_connection},
};
use crate::{config::Roles, hub::Hub, infrastructure::placement};
use serde_json::json;

pub(super) async fn account(state: &AppState, name: &str) -> User {
    db::NewUser::plain(name).add(&state.db).await;
    db::get_user(&state.db, name).await.unwrap().unwrap()
}

pub(super) fn template(key: &str) -> InstallWorkspace {
    InstallWorkspace {
        definition: json!({
            "format":1, "id":key, "name":"Notes", "version":"1.0.0", "author":{"name":"Examples"},
            "collections":[{"name":"notes","fields":[{"name":"title","type":"text"},
                {"name":"body","type":"doc","doc":{"kind":"text"}}],
                "see":"author == me","create":"true","delete":"author == me",
                "update":[{"fields":"*","rule":"author == me"}]}],
            "pages":[{"route":"/notes","title":"Notes","view":{"c":"table","collection":"notes"}}]
        }),
    }
}

pub(super) async fn install(state: &AppState, user: &User, key: &str) -> App {
    install_workspace(
        State(state.clone()),
        Authed(user.clone()),
        Path("rchat".into()),
        Json(template(key)),
    )
    .await
    .unwrap()
    .0
}

async fn configure(state: &AppState, raw: &str) {
    let config = placement::Config::parse("", false, None)
        .unwrap()
        .with_engines(Some(raw))
        .unwrap();
    placement::prepare(&state.hub, &state.db, &config, Roles::ALL, None)
        .await
        .unwrap();
}

pub(super) fn create() -> Json<records::WriteRequest> {
    Json(
        serde_json::from_value(json!({"writes":[
            {"op":"create","collection":"notes","values":{"title":"original","body":"first draft"}}
        ]}))
        .unwrap(),
    )
}

pub(super) fn refused<T>(result: Result<T, ApiError>) {
    let error = result
        .err()
        .expect("unconfigured engine must be unavailable");
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn fresh_install_uses_the_group_once_and_a_missing_node_never_falls_back() {
    for (state, temp) in each_db_one_connection("apps_placed").await {
        let alice = account(&state, "alice").await;
        add_member(&state.db, "rchat", "alice", 1, Perm::ManageApps as i64, 1).await;
        let legacy = install(&state, &alice, "legacy").await;
        configure(&state, "east=primary:e1,west=primary:w1").await;
        sqlx::query(
            "INSERT INTO placement_groups(key,name,realtime,required_tags,preferred_tags,apps_db,note,stream_start)
             VALUES('somewhere','Somewhere','shared','','','east','','0-0')",
        ).execute(&state.db).await.unwrap();
        sqlx::query("INSERT INTO placement_servers(server,group_key) VALUES('rchat','somewhere')")
            .execute(&state.db)
            .await
            .unwrap();
        let app = install(&state, &alice, "notes").await;
        let saved = app_write(
            State(state.clone()),
            Authed(alice.clone()),
            Path(app.id),
            create(),
        )
        .await
        .unwrap();
        let id = saved.records[0].id.clone();
        sqlx::query("UPDATE placement_groups SET apps_db='west' WHERE key='somewhere'")
            .execute(&state.db)
            .await
            .unwrap();
        let other = install(&state, &alice, "after").await;
        let routes: Vec<(i64, String)> =
            sqlx::query_as("SELECT id,engine FROM installed_apps WHERE server='rchat' ORDER BY id")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(
            routes,
            [
                (legacy.id, "sql".to_owned()),
                (app.id, "sql:e1".to_owned()),
                (other.id, "sql:w1".to_owned())
            ]
        );

        // Another copy of the same primary has only the default engine.
        let mut missing = state.clone();
        missing.hub = Hub::new();
        let outsider = account(&state, "outsider").await;
        assert!(matches!(
            open(&missing, &outsider, app.id).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        let view = || State(missing.clone());
        let auth = || Authed(alice.clone());
        let (tx, _, _) = open(&state, &alice, legacy.id).await.unwrap();
        tx.commit().await.unwrap();
        refused(
            install_workspace(
                view(),
                auth(),
                Path("rchat".into()),
                Json(template("missing")),
            )
            .await,
        );
        // This copy knows both labels, but east maps to a different node.
        // The other installation is still usable on its exact node.
        configure(&missing, "east=primary:e2,west=primary:w1").await;
        let (tx, _, _) = open(&missing, &alice, other.id).await.unwrap();
        tx.commit().await.unwrap();
        refused(workspace_apps(view(), auth(), Path("rchat".into())).await);
        refused(app_record(view(), auth(), Path((app.id, id.clone()))).await);
        refused(app_write(view(), auth(), Path(app.id), create()).await);
        refused(
            discussion::app_mark(view(), auth(), Path((app.id, id.clone(), "star".into()))).await,
        );
        let document = |state| {
            office::doc_state(
                state,
                auth(),
                Path((app.id, id.clone(), "body".into())),
                Query(serde_json::from_value(json!({})).unwrap()),
            )
        };
        refused(document(view()).await);
        let doc = document(State(state.clone())).await.unwrap();
        assert_eq!(json!(doc.0)["value"], "first draft");
        refused(
            grants::app_grants(
                view(),
                auth(),
                Path(app.id),
                Query(serde_json::from_value(json!({"scope":id})).unwrap()),
            )
            .await,
        );
        refused(
            update_workspace(
                view(),
                auth(),
                Path(app.id),
                Json(serde_json::from_value(json!({"revision":1,"state":"paused"})).unwrap()),
            )
            .await,
        );

        let original = app_record(State(state.clone()), auth(), Path((app.id, id)))
            .await
            .unwrap();
        assert_eq!(original.values["title"], "original");
        let row: (String, i64, i64) = sqlx::query_as(
            "SELECT engine,revision,(SELECT COUNT(*) FROM app_records WHERE app=$1)
             FROM installed_apps WHERE id=$1",
        )
        .bind(app.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(row, ("sql:e1".to_owned(), 1, 1));
        drop(missing);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn dm_clear_checks_every_engine_before_cascading() {
    for (state, temp) in each_db_one_connection("apps_placed_dm").await {
        let alice = account(&state, "alice").await;
        account(&state, "bob").await;
        let dm: i64 =
            sqlx::query_scalar("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let auth = || Authed(alice.clone());
        for key in ["local", "placed"] {
            if key == "placed" {
                configure(&state, "east=primary:e1").await;
            }
            let app =
                dm::install_dm_app(State(state.clone()), auth(), Path(dm), Json(template(key)))
                    .await
                    .unwrap();
            let _ = app_write(State(state.clone()), auth(), Path(app.id), create())
                .await
                .unwrap();
        }
        let confirm = || Json(serde_json::from_value(json!({"confirm":true})).unwrap());
        let mut missing = state.clone();
        missing.hub = Hub::new();
        refused(dm::dm_apps(State(missing.clone()), auth(), Path(dm)).await);
        refused(dm::clear_dm_apps(State(missing), auth(), Path(dm), confirm()).await);
        let intact: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM app_records r JOIN installed_apps a ON r.app=a.id WHERE a.dm=$1",
        )
        .bind(dm)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(intact, 2);
        let _ = dm::clear_dm_apps(State(state.clone()), auth(), Path(dm), confirm())
            .await
            .unwrap();
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_records")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn named_retention_skips_an_unavailable_engine_and_resumes_on_return() {
    for (state, temp) in each_db_one_connection("apps_placed_sweep").await {
        configure(&state, "east=primary:e1").await;
        sqlx::query(
            "INSERT INTO installed_apps(server,app_key,definition,engine,created_at,state,removed_until,previous,previous_until) VALUES
             ('rchat','due','{}','sql:e1',0,'removed',1,NULL,NULL),
             ('rchat','keep','{}','sql:e1',0,'on',NULL,'{}',1),
             ('rchat','missing','{}','sql:w1',0,'removed',1,'{}',1),
             ('rchat','later','{}','sql:e1',0,'removed',9007199254740991,NULL,NULL)",
        ).execute(&state.db).await.unwrap();
        refused(sweep(&state).await);
        let rows: Vec<(String, Option<i64>)> =
            sqlx::query_as("SELECT app_key,previous_until FROM installed_apps ORDER BY app_key")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(
            rows,
            [
                ("keep".to_owned(), None),
                ("later".to_owned(), None),
                ("missing".to_owned(), Some(1))
            ]
        );
        configure(&state, "east=primary:e1,west=primary:w1").await;
        sweep(&state).await.unwrap();
        let remaining: Vec<String> =
            sqlx::query_scalar("SELECT app_key FROM installed_apps ORDER BY app_key")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(remaining, ["keep", "later"]);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_unconfigured_file_store_cannot_fall_back_to_the_default() {
    for (state, temp) in each_db_one_connection("apps_placed_store").await {
        let alice = account(&state, "alice").await;
        add_member(&state.db, "rchat", "alice", 1, Perm::ManageApps as i64, 1).await;
        let app = install(&state, &alice, "notes").await;
        sqlx::query(
            "UPDATE installed_apps SET store='archive', previous=definition, previous_until=1 WHERE id=$1",
        )
        .bind(app.id)
        .execute(&state.db)
        .await
        .unwrap();
        refused(open(&state, &alice, app.id).await);
        refused(sweep(&state).await);
        let kept: (String, String, i64) =
            sqlx::query_as("SELECT engine,store,previous_until FROM installed_apps WHERE id=$1")
                .bind(app.id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(kept, ("sql".to_owned(), "archive".to_owned(), 1));
        temp.done(state).await;
    }
}
