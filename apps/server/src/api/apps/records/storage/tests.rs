use super::*;
use serde_json::json;
use sqlx::Connection;

fn shape() -> Value {
    json!({"name":"tasks","see":"true","fields":[{"name":"done","type":"bool"}]})
}

#[test]
fn policies_check_field_visibility_units_and_overlap() {
    let mut coll = shape();
    for invalid in [
        json!({"keep":"newest","n":0}),
        json!({"keep":"for","hours":0}),
        json!({"keep":"for","days":-1}),
        json!({"keep":"until_done","field":"secret"}),
        json!({"keep":"all","days":1}),
    ] {
        coll["prune"] = invalid;
        assert!(keep(&coll).is_err());
    }
    coll["prune"] = json!({"keep":"until_done","field":"done"});
    assert!(keep(&coll).is_ok());
    coll["see_fields"] = json!([{"fields":["done"],"rule":"author == me"}]);
    assert!(keep(&coll).is_err());
}

#[tokio::test]
async fn selection_respects_creation_order_and_completion_time_and_quota_is_transactional() {
    sqlx::any::install_default_drivers();
    let mut db = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for q in [
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY, previous TEXT, previous_until INTEGER)",
        "INSERT INTO installed_apps(id) VALUES(1)",
    ] {
        sqlx::query(q).execute(&mut db).await.unwrap();
    }
    for q in include_str!("../../records.sql")
        .replace("{INT}", "INTEGER")
        .split(';')
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        sqlx::query(sqlx::AssertSqlSafe(q.to_owned()))
            .execute(&mut db)
            .await
            .unwrap();
    }
    let mut coll = shape();
    for (id, done, created, updated) in [
        ("a", true, 1, 1),
        ("b", false, 1, 1),
        ("c", true, 2, DAY + 1),
    ] {
        sqlx::query("INSERT INTO app_records VALUES(1,$1,'tasks','alice',$2,$3,1,$4)")
            .bind(id)
            .bind(created)
            .bind(updated)
            .bind(json!({"done":done}).to_string())
            .execute(&mut db)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO app_record_usage VALUES(1,'tasks',3,0)")
        .execute(&mut db)
        .await
        .unwrap();
    coll["prune"] = json!({"keep":"newest","n":2});
    let mask = candidates(&mut db, true, 1, "tasks", &keep(&coll).unwrap(), DAY + 2)
        .await
        .unwrap();
    assert_eq!(mask.len(), 1);
    assert_eq!(mask[0].id, "a");
    coll["prune"] = json!({"keep":"until_done","field":"done","after_days":1});
    let mask = candidates(&mut db, true, 1, "tasks", &keep(&coll).unwrap(), DAY + 2)
        .await
        .unwrap();
    assert_eq!(mask.len(), 1);
    assert_eq!(mask[0].id, "a");
    let app = App {
        id: 1,
        definition: json!({"collections":[coll]}),
        ..Default::default()
    };
    let mut tx = db.begin().await.unwrap();
    assert_eq!(prune(&mut tx, &app, &mask).await.unwrap(), 1);
    let count: i64 = sqlx::query_scalar("SELECT records FROM app_record_usage")
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    assert_eq!(count, 2);
    tx.rollback().await.unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_records")
        .fetch_one(&mut db)
        .await
        .unwrap();
    assert_eq!(count, 3);
}
