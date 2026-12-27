use super::super::{
    AppState, Authed, Json, Path, State, StatusCode, app_record, app_write, office, open,
};
use super::tests::{account, create, install, refused, template};
use super::{Pools, db, eligible, queue_erasure, sweep};
use crate::api::{
    access::perms::Perm,
    test_util::{add_member, done, pg_temp, temp_state},
};
use crate::{config::Roles, infrastructure::placement};
use serde_json::json;

async fn attach(state: &mut AppState, urls: &str, parts: u32) -> placement::Config {
    let config = placement::Config::parse("", false, None)
        .unwrap()
        .with_engines(Some(urls))
        .unwrap()
        .with_app_partitions(parts);
    state.app_pools = Pools::open(&state.db, &config.engines).await.unwrap();
    placement::prepare(&state.hub, &state.db, &config, Roles::ALL, None)
        .await
        .unwrap();
    config
}

async fn exercise(state: &AppState, key: &str) -> i64 {
    let alice = account(state, "alice").await;
    add_member(&state.db, "rchat", "alice", 1, Perm::ManageApps as i64, 1).await;
    let installed = install(state, &alice, "notes").await;
    let app = installed.id;
    let engine: String = sqlx::query_scalar("SELECT engine FROM installed_apps WHERE id=$1")
        .bind(app)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(engine, key);
    let shard = state.app_pools.get(key).unwrap();
    let mut check = shard.begin(key).await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_sql_roots")
        .fetch_one(&mut *check)
        .await
        .unwrap();
    assert_eq!(count, 0, "install writes only the primary");
    check.rollback().await.unwrap();
    let auth = || Authed(alice.clone());
    let saved = app_write(State(state.clone()), auth(), Path(app), create())
        .await
        .unwrap();
    let rec = saved.records[0].id.clone();
    let _ = office::doc_edit(
        State(state.clone()),
        auth(),
        Path((app, rec.clone(), "body".into())),
        Json(serde_json::from_value(json!({"version":1,"value":"on the shard"})).unwrap()),
    )
    .await
    .unwrap();
    let original = app_record(State(state.clone()), auth(), Path((app, rec.clone())))
        .await
        .unwrap();
    assert_eq!(original.values["body"], "on the shard");
    let (mut tx, _, _) = open(state, &alice, app).await.unwrap();
    assert!(tx.external());
    let rows: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM app_records WHERE app=$1),
         (SELECT COUNT(*) FROM app_docs WHERE app=$1),
         (SELECT records FROM app_record_usage WHERE app=$1 AND collection='notes')",
    )
    .bind(app)
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(rows, (1, 1, 1));
    sqlx::query("DELETE FROM app_records WHERE app=$1")
        .bind(app)
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    let visible = app_record(State(state.clone()), auth(), Path((app, rec)))
        .await
        .unwrap();
    assert_eq!(visible.version, 2);
    let local: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM app_records)+(SELECT COUNT(*) FROM app_docs)
         +(SELECT COUNT(*) FROM app_record_usage)",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    assert_eq!(local, 0);
    let mut def = template("blocked").definition;
    def["privileges"] = json!([{"name":"share"}]);
    assert_eq!(
        eligible(state, key, &def).unwrap_err().status(),
        StatusCode::FORBIDDEN
    );
    app
}

#[tokio::test]
async fn sqlite_shards_keep_content_separate_and_retry_erasure_and_cascade() {
    let (mut state, primary) = temp_state("apps_ext").await;
    let a = db::temp_db_path("apps_ext_a");
    let b = db::temp_db_path("apps_ext_b");
    let config = attach(
        &mut state,
        &format!("east={},west={}", a.display(), b.display()),
        0,
    )
    .await;
    let keys: Vec<_> = config.engines.external().map(|(key, _)| key).collect();
    let app = exercise(&state, keys[0]).await;
    let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    let second = install(&state, &alice, "other").await;
    let route: String = sqlx::query_scalar("SELECT engine FROM installed_apps WHERE id=$1")
        .bind(second.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(route, keys[1]);
    let mut tx = db::begin_write(&state.db).await.unwrap();
    queue_erasure(&mut tx, "alice").await.unwrap();
    tx.commit().await.unwrap();
    refused(open(&state, &alice, app).await);
    state.app_pools.close().await;
    refused(open(&state, &alice, app).await);
    refused(sweep(&state).await);
    state.app_pools = Pools::open(&state.db, &config.engines).await.unwrap();
    sweep(&state).await.unwrap();
    let shard = state.app_pools.get(keys[0]).unwrap();
    let mut tx = shard.begin(keys[0]).await.unwrap();
    let author: String = sqlx::query_scalar("SELECT author FROM app_records WHERE app=$1")
        .bind(app)
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert!(author.is_empty());
    tx.rollback().await.unwrap();
    sqlx::query("DELETE FROM installed_apps WHERE id=$1")
        .bind(app)
        .execute(&state.db)
        .await
        .unwrap();
    sweep(&state).await.unwrap();
    let mut tx = shard.begin(keys[0]).await.unwrap();
    let gone: i64 = sqlx::query_scalar(
        "SELECT (SELECT COUNT(*) FROM app_sql_roots)+(SELECT COUNT(*) FROM app_records)
         +(SELECT COUNT(*) FROM app_docs)+(SELECT COUNT(*) FROM app_record_usage)",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(gone, 0);
    tx.rollback().await.unwrap();
    state.app_pools.close().await;
    done(state, primary).await;
}

#[tokio::test]
async fn a_replaced_database_is_refused_without_leaking_its_address() {
    let (mut state, primary) = temp_state("apps_wrong_database").await;
    let path = db::temp_db_path("sensitive_path");
    let config = attach(&mut state, path.to_str().unwrap(), 0).await;
    let key = config.engines.external().next().unwrap().0;
    let alice = account(&state, "alice").await;
    add_member(&state.db, "rchat", "alice", 1, Perm::ManageApps as i64, 1).await;
    let app = install(&state, &alice, "notes").await;
    let mut tx = state.app_pools.get(key).unwrap().begin(key).await.unwrap();
    sqlx::query("UPDATE rchat_app_database SET database_id='replacement'")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    refused(app_write(State(state.clone()), Authed(alice), Path(app.id), create()).await);
    state.app_pools.close().await;
    let error = Pools::open(&state.db, &config.engines)
        .await
        .err()
        .expect("wrong database");
    assert!(!format!("{error:?}").contains("sensitive_path"));
    done(state, primary).await;
}

#[tokio::test]
async fn fresh_postgres_shard_routes_records_and_reopens_without_repartitioning() {
    let Some(pg) = pg_temp("app_partitions").await else {
        return;
    };
    let (mut state, primary) = temp_state("apps_external_pg").await;
    let config = attach(&mut state, &pg.url, 8).await;
    let key = config.engines.external().next().unwrap().0.to_owned();
    exercise(&state, &key).await;
    state.app_pools.close().await;
    let config = config.with_app_partitions(32);
    state.app_pools = Pools::open(&state.db, &config.engines).await.unwrap();
    let mut tx = state
        .app_pools
        .get(&key)
        .unwrap()
        .begin(&key)
        .await
        .unwrap();
    let partitions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pg_inherits WHERE inhparent='app_records'::regclass",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap();
    assert_eq!(partitions, 8);
    tx.rollback().await.unwrap();
    state.app_pools.close().await;
    done(state, primary).await;
}
