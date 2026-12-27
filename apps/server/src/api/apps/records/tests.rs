use super::*;
use axum::http::StatusCode;
use serde_json::json;
use sqlx::Connection;

// Route handlers already own a transaction. Give each direct test call the
// same rollback boundary, using a savepoint if the test has an outer one.
async fn write(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: WriteRequest,
) -> Result<Written, ApiError> {
    fn require_send<T: Send>(future: T) -> T {
        future
    }
    let mut tx = conn.begin().await?;
    let result = require_send(super::write(&mut tx, app, actor, req)).await?;
    tx.commit().await?;
    Ok(result)
}

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys = ON",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY)",
        "INSERT INTO installed_apps VALUES (1),(2)",
    ] {
        sqlx::query(statement).execute(&mut conn).await.unwrap();
    }
    let ddl = include_str!("../records.sql").replace("{INT}", "INTEGER");
    for statement in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn
}

fn actor(name: &str) -> Actor {
    Actor {
        name: name.into(),
        owner: false,
        manager: false,
        roles: vec![],
        now: 1_800_000_000_000,
        pepper: b"records-test-only".to_vec(),
        ..Default::default()
    }
}

fn app() -> App {
    App {
        id: 1,
        server: "club".into(),
        dm: None,
        revision: 1,
        state: "on".into(),
        can_manage: false,
        rollback: false,
        definition: json!({
            "format":1, "id":"cards", "version":"1.0.0", "name":"Cards",
            "author":{"name":"Examples"}, "pages":[],
            "collections":[{
                "name":"items", "see":"author == me || published", "create":"true",
                "update":[{"fields":"*", "rule":"author == me"}], "delete":"author == me",
                "see_fields":[{"fields":["author","note"],"rule":"author == me"}],
                "fields":[
                    {"name":"title", "type":"text", "required":true},
                    {"name":"published", "type":"bool", "default":false},
                    {"name":"note", "type":"markdown"},
                    {"name":"links", "type":"list", "of":{"type":"object","fields":[
                        {"name":"who","type":"user"}, {"name":"item","type":"ref","ref":"items"}
                    ]}}
                ]
            }]
        }),
    }
}

fn request(writes: Value) -> WriteRequest {
    serde_json::from_value(json!({"writes":writes})).unwrap()
}

fn list() -> Query {
    serde_json::from_value(json!({"collection":"items"})).unwrap()
}

#[test]
fn only_the_operation_fields_are_accepted_and_versions_are_required() {
    for op in [
        json!({"op":"create","collection":"items","author":"bob","values":{}}),
        json!({"op":"update","id":"x","values":{}}),
        json!({"op":"delete","id":"x"}),
        json!({"op":"delete","id":"x","version":1,"values":{}}),
        json!({"op":"restore","id":"x"}),
    ] {
        assert!(serde_json::from_value::<WriteRequest>(json!({"writes":[op]})).is_err());
    }
}

#[test]
fn client_ids_are_scoped_even_when_collections_share_a_prefix() {
    let mut app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    let id = ids::make(&app, &alice, "items", Some("offline")).unwrap();
    assert_eq!(ids::resolve(&app, &alice, "cid:items:offline").unwrap(), id);
    assert_ne!(ids::make(&app, &bob, "items", Some("offline")).unwrap(), id);
    assert_ne!(
        ids::make(&app, &alice, "itemized", Some("offline")).unwrap(),
        id
    );
    app.id += 1;
    assert_ne!(
        ids::make(&app, &alice, "items", Some("offline")).unwrap(),
        id
    );
    assert!(ids::make(&app, &alice, "items", Some("")).is_err());
    assert!(ids::make(&app, &alice, "items", Some(&"x".repeat(65))).is_err());
}

#[tokio::test]
async fn write_echo_is_final_and_a_stale_change_rolls_back_the_entire_batch() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let mut outer = conn.begin().await.unwrap();
    let created = write(
        &mut outer,
        &app,
        &alice,
        request(json!([
            {"op":"create","collection":"items","cid":"offline","values":{"title":"draft"}},
            {"op":"update","id":"cid:items:offline","version":1,"values":{"title":"final"}}
        ])),
    )
    .await
    .unwrap();
    let id = &created.ids["offline"];
    assert!(id.starts_with("it_") && id.len() == 29);
    assert_eq!(created.records.len(), 1);
    assert_eq!(created.records[0].id, *id);
    assert_eq!(created.records[0].version, 2);
    assert_eq!(
        created.records[0].values,
        json!({"title":"final","published":false})
    );
    for stale in [
        json!({"op":"delete","id":id,"version":2}),
        json!({"op":"update","id":id,"version":2,"values":{"title":"retry"}}),
    ] {
        let denied = write(
            &mut outer,
            &app,
            &alice,
            request(json!([
                {"op":"create","collection":"items","cid":"new","values":{"title":"new"}},
                {"op":"update","id":id,"version":2,"values":{"title":"transient"}}, stale
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!(denied.status(), StatusCode::CONFLICT);
        assert_eq!(read(&mut outer, &app, &alice, id).await.unwrap().version, 2);
        assert!(
            read(&mut outer, &app, &alice, "cid:items:new")
                .await
                .is_err()
        );
    }
    let deleted = write(
        &mut outer,
        &app,
        &alice,
        request(json!([
            {"op":"update","id":id,"version":2,"values":{"title":"temporary"}},
            {"op":"delete","id":id,"version":3}
        ])),
    )
    .await
    .unwrap();
    assert!(deleted.records.is_empty());
    assert_eq!(
        read(&mut outer, &app, &alice, id)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
    outer.commit().await.unwrap();
}

#[tokio::test]
async fn reads_search_preflight_and_versions_share_visibility_and_masks() {
    let mut conn = database().await;
    let mut app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    let created = write(&mut conn, &app, &alice, request(json!([
        {"op":"create","collection":"items","cid":"public","values":{"title":"100% Ready","published":true,"note":"secret"}},
        {"op":"create","collection":"items","cid":"private","values":{"title":"secret"}}
    ]))).await.unwrap();
    let public = &created.ids["public"];
    let private = &created.ids["private"];
    let row = read(&mut conn, &app, &bob, public).await.unwrap();
    assert!(row.author.is_empty());
    assert!(row.values.get("note").is_none());
    assert!(
        check_update(
            &mut conn,
            &app,
            &bob,
            public,
            &json!({"title":"100% Ready"})
        )
        .await
        .is_err()
    );
    assert!(
        check_update(
            &mut conn,
            &app,
            &alice,
            public,
            &json!({"title":"100% Ready"})
        )
        .await
        .is_ok()
    );
    assert_eq!(
        read(&mut conn, &app, &alice, public).await.unwrap().version,
        1
    );
    for id in [private.as_str(), "absent", "cid:items:public"] {
        let err = read(&mut conn, &app, &bob, id).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
        assert!(err.reason().is_none());
        let err = write(
            &mut conn,
            &app,
            &bob,
            request(json!([
                {"op":"delete","id":id,"version":12}
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
    }
    for (q, count) in [("secret", 0), ("ALICE", 0), ("_ready", 0), ("% ready", 1)] {
        let page = query(
            &mut conn,
            &app,
            &bob,
            Query {
                q: Some(q.into()),
                ..list()
            },
        )
        .await
        .unwrap();
        assert_eq!(page.records.len(), count);
        assert!(!page.more);
        assert!(
            page.records
                .iter()
                .all(|r| r.author.is_empty() && r.values.get("note").is_none())
        );
    }
    app.id = 2;
    assert!(read(&mut conn, &app, &alice, public).await.is_err());
    assert!(
        query(&mut conn, &app, &alice, list())
            .await
            .unwrap()
            .records
            .is_empty()
    );
}

#[tokio::test]
async fn nested_references_use_staged_rows_and_never_probe_other_members() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let created = write(&mut conn, &app, &alice, request(json!([
        {"op":"create","collection":"items","cid":"root","values":{"title":"root"}},
        {"op":"create","collection":"items","values":{"title":"child","links":[{"item":{"cid":"root"},"who":"alice"}]}}
    ]))).await.unwrap();
    let id = &created.ids["root"];
    assert_eq!(created.records[1].values["links"][0]["item"], *id);
    let mut errors = Vec::new();
    for target in [id.as_str(), "absent"] {
        let err = write(&mut conn, &app, &actor("bob"), request(json!([
            {"op":"create","collection":"items","values":{"title":"bad","links":[{"item":target}]}}
        ]))).await.unwrap_err();
        errors.push((err.status(), err.error().to_owned()));
    }
    assert_eq!(errors[0], errors[1]);
    assert_eq!(errors[0].0, StatusCode::BAD_REQUEST);
    // There is deliberately no members table. A hidden member and an unknown
    // account both fail before any lookup, even for an app manager.
    for who in ["bob", "unknown"] {
        let err = write(
            &mut conn,
            &app,
            &Actor {
                manager: true,
                ..actor("alice")
            },
            request(json!([
                {"op":"update","id":id,"version":1,"values":{"links":[{"who":who}]}}
            ])),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(err.error(), "Choose your own account.");
    }
}

#[test]
fn client_references_require_a_collection_only_when_ambiguous() {
    let app = app();
    let alice = actor("alice");
    let expected = ids::make(&app, &alice, "items", Some("root")).unwrap();
    let mut schema = json!({"fields":[{"name":"parent","type":"ref","ref":["items"]}]});
    let mut value = json!({"parent":{"cid":"root"}});
    references::resolve(&app, &alice, &schema, &mut value).unwrap();
    assert_eq!(value["parent"], expected);
    schema["fields"][0]["ref"] = json!(["items", "folders"]);
    for invalid in [json!({"cid":"root"}), json!({"cid":"root","coll":"other"})] {
        let mut value = json!({"parent":invalid});
        assert!(references::resolve(&app, &alice, &schema, &mut value).is_err());
    }
    let mut value = json!({"parent":{"cid":"root","coll":"items"}});
    references::resolve(&app, &alice, &schema, &mut value).unwrap();
    assert_eq!(value["parent"], expected);
}

#[tokio::test]
async fn a_sparse_scan_resumes_past_hidden_rows_only_for_its_viewer_and_query() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    write(
        &mut conn,
        &app,
        &alice,
        request(json!([
            {"op":"create","collection":"items","values":{"title":"match","published":true}},
            {"op":"create","collection":"items","values":{"title":"match too","published":true}}
        ])),
    )
    .await
    .unwrap();
    sqlx::query(
        r#"WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2000)
           INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
           SELECT 1,'hidden'||i,'items','alice',$1,$2,1,'{"title":"match"}' FROM n"#,
    )
    .bind(alice.now + 1)
    .bind(alice.now + 1)
    .execute(&mut conn)
    .await
    .unwrap();
    let page = |cursor| Query {
        q: Some("MATCH".into()),
        limit: Some(1),
        cursor,
        ..list()
    };
    let hidden = query(&mut conn, &app, &bob, page(None)).await.unwrap();
    assert!(hidden.records.is_empty() && hidden.more);
    let cursor = hidden.cursor.unwrap();
    for (who, req) in [
        (actor("alice"), page(Some(cursor.clone()))),
        (
            actor("bob"),
            Query {
                q: Some("other".into()),
                ..page(Some(cursor.clone()))
            },
        ),
        (actor("bob"), page(Some(format!("{cursor}X")))),
        (
            Actor {
                now: bob.now + 3_600_000,
                ..actor("bob")
            },
            page(Some(cursor.clone())),
        ),
    ] {
        let err = query(&mut conn, &app, &who, req).await.unwrap_err();
        assert_eq!(err.reason().unwrap().field.as_deref(), Some("cursor"));
    }
    let first = query(&mut conn, &app, &bob, page(Some(cursor)))
        .await
        .unwrap();
    assert!(first.more);
    let last = query(&mut conn, &app, &bob, page(first.cursor))
        .await
        .unwrap();
    assert_eq!(first.records.len(), 1);
    assert_eq!(last.records.len(), 1);
    assert!(first.records[0].id > last.records[0].id);
    assert!(!last.more && last.cursor.is_none());
}

#[tokio::test]
async fn malformed_data_cids_and_excess_operations_or_records_leave_no_writes() {
    let mut conn = database().await;
    let mut app = app();
    let alice = actor("alice");
    app.definition["collections"][0]["limits"] = json!({"records":1});
    let op = json!({"op":"create","collection":"items","values":{"title":"ok"}});
    for invalid in [
        json!([]),
        json!([op, op]),
        json!([op, {"op":"create","collection":"items","values":{"title":123}}]),
        json!([{"op":"create","collection":"items","cid":"invalid!","values":{"title":"bad"}}]),
        Value::Array(vec![op.clone(); 501]),
    ] {
        assert!(
            write(&mut conn, &app, &alice, request(invalid))
                .await
                .is_err()
        );
        assert!(
            query(&mut conn, &app, &alice, list())
                .await
                .unwrap()
                .records
                .is_empty()
        );
    }
    for bad in [
        Query {
            limit: Some(0),
            ..list()
        },
        Query {
            limit: Some(201),
            ..list()
        },
        Query {
            q: Some("a".repeat(257)),
            ..list()
        },
    ] {
        assert!(query(&mut conn, &app, &alice, bad).await.is_err());
    }
}

#[tokio::test]
async fn unique_keys_apply_to_the_final_batch_and_can_be_swapped_or_released() {
    let mut conn = database().await;
    let mut app = app();
    let alice = actor("alice");
    let coll = &mut app.definition["collections"][0];
    coll["fields"][0]["max"] = json!(64);
    coll["indexes"] = json!([{"name":"own_title","keys":["author","-title"],"unique":true}]);
    let changes = request(json!([
        {"op":"create","collection":"items","cid":"a","values":{"title":"A"}},
        {"op":"create","collection":"items","cid":"b","values":{"title":"B"}}
    ]));
    write(&mut conn, &app, &alice, changes).await.unwrap();
    let a = "cid:items:a";
    let b = "cid:items:b";
    let swap = request(json!([
        {"op":"update","id":a,"version":1,"values":{"title":"B"}},
        {"op":"update","id":b,"version":1,"values":{"title":"A"}}
    ]));
    write(&mut conn, &app, &alice, swap).await.unwrap();
    let collision = request(json!([
        {"op":"update","id":b,"version":2,"values":{"title":"B"}}
    ]));
    let err = write(&mut conn, &app, &alice, collision).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);
    assert_eq!(
        read(&mut conn, &app, &alice, b).await.unwrap().values["title"],
        "A"
    );
    let release = request(json!([
        {"op":"update","id":b,"version":2,"values":{"title":"B"}},
        {"op":"delete","id":a,"version":2}
    ]));
    let result = write(&mut conn, &app, &alice, release).await.unwrap();
    assert_eq!(result.records.len(), 1);
    assert_eq!(result.records[0].version, 3);
}

#[tokio::test]
async fn explicit_search_fields_and_the_final_read_rule_control_every_echo() {
    let mut conn = database().await;
    let mut app = app();
    let alice = actor("alice");
    let coll = &mut app.definition["collections"][0];
    coll["see"] = json!("published");
    coll["search"] = json!(["body"]);
    coll["fields"].as_array_mut().unwrap().push(json!({
        "name":"body", "type":"doc", "doc":{"kind":"text"}
    }));
    let changes = request(json!([
        {"op":"create","collection":"items","cid":"one","values":{
            "title":"Title", "published":true, "body":"Chapter", "note":"hidden"
        }},
        {"op":"create","collection":"items","values":{"title":"private"}}
    ]));
    let result = write(&mut conn, &app, &alice, changes).await.unwrap();
    assert_eq!(result.records.len(), 1);
    for (q, count) in [("Title", 0), ("chapter", 1), ("hidden", 0)] {
        let req = Query {
            q: Some(q.into()),
            ..list()
        };
        assert_eq!(
            query(&mut conn, &app, &alice, req)
                .await
                .unwrap()
                .records
                .len(),
            count
        );
    }
    let hide = request(json!([
        {"op":"update","id":"cid:items:one","version":1,"values":{"published":false}}
    ]));
    assert!(
        write(&mut conn, &app, &alice, hide)
            .await
            .unwrap()
            .records
            .is_empty()
    );
    assert!(
        read(&mut conn, &app, &alice, &result.ids["one"])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn deleting_a_row_cannot_reuse_its_grant_snapshot_in_the_same_batch() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let create =
        json!({"op":"create","cid":"draft","collection":"items","values":{"title":"Before"}});
    let first = write(&mut conn, &app, &alice, request(json!([create])))
        .await
        .unwrap();
    let id = first.ids["draft"].as_str();
    let reply = write(
        &mut conn,
        &app,
        &alice,
        request(json!([
            {"op":"delete","id":id,"version":1},
            {"op":"create","cid":"draft","collection":"items","values":{"title":"After"}}
        ])),
    )
    .await;
    assert!(reply.is_err());
    let original = read(&mut conn, &app, &alice, id).await.unwrap();
    assert_eq!(original.values["title"], "Before");
}
