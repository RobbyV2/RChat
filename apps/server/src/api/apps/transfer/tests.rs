use super::*;
use axum::http::StatusCode;
use serde_json::json;
use sqlx::Connection;

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys=ON",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY,previous TEXT,previous_until INTEGER)",
        "INSERT INTO installed_apps VALUES (1,'old',100),(2,'old',100)",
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

fn app() -> App {
    App {
        id: 1,
        revision: 7,
        definition: json!({
            "format":1, "id":"notes", "version":"1.0.0", "name":"Notes",
            "author":{"name":"Examples"}, "pages":[],
            "collections":[
                {
                    "name":"notes", "see":"author == me || published", "create":"true",
                    "delete":"false", "update":[{"fields":"*","rule":"author == me"}],
                    "fields":[
                        {"name":"title","type":"text","max":64,"required":true},
                        {"name":"published","type":"bool","default":false},
                        {"name":"memo","type":"text"},
                        {"name":"links","type":"list","of":{"type":"object","fields":[
                            {"name":"label","type":"text"},
                            {"name":"destination","type":"ref","ref":["notes","folders"]}
                        ]}}
                    ],
                    "see_fields":[{"fields":["memo","author"],"rule":"author == me"}],
                    "indexes":[{"name":"own_title","keys":["author","title"],"unique":true}]
                },
                {
                    "name":"folders", "see":"author == me", "create":"true",
                    "update":[], "delete":"false", "fields":[{"name":"title","type":"text"}]
                }
            ]
        }),
        ..Default::default()
    }
}

fn actor(name: &str) -> Actor {
    Actor {
        name: name.into(),
        now: 1_800_000_000_000,
        pepper: b"transfer-test".to_vec(),
        ..Default::default()
    }
}

fn request(rows: Value) -> AppImport {
    serde_json::from_value(json!({"revision":7,"rows":rows})).unwrap()
}

fn query(cursor: Option<String>) -> AppExportQuery {
    AppExportQuery {
        collection: "notes".into(),
        cursor,
        limit: Some(1),
    }
}

async fn run(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: AppImport,
) -> Result<AppImportResult, ApiError> {
    let settings = Settings {
        profanity_filter: false,
        ..Settings::DENY
    };
    import_rows(conn.begin().await?.into(), app, actor, &settings, req).await
}

async fn empty(conn: &mut AnyConnection) {
    let counts: (i64, i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM app_records),
                (SELECT COUNT(*) FROM app_record_unique),
                (SELECT COUNT(*) FROM app_record_usage),
                (SELECT COUNT(*) FROM installed_apps WHERE previous IS NOT NULL)",
    )
    .fetch_one(conn)
    .await
    .unwrap();
    assert_eq!(counts, (0, 0, 0, 2));
}

#[tokio::test]
async fn export_uses_the_readers_masks_and_redacts_activity_even_for_managers() {
    let mut db = database().await;
    let alice = actor("alice");
    let manager = Actor {
        manager: true,
        ..actor("bob")
    };
    let batch = request(json!([
        {"collection":"notes","values":{"title":"hidden"}},
        {"collection":"notes","values":{"title":"one","memo":"private","published":true}},
        {"collection":"notes","values":{"title":"two","memo":"private","published":true}}
    ]));
    run(&mut db, &app(), &alice, batch).await.unwrap();
    let first = export_page(&mut db, app(), &manager, query(None))
        .await
        .unwrap();
    assert_eq!(first.revision, 7);
    assert_eq!(first.definition["format"], 1);
    assert!(first.more);
    let last = export_page(&mut db, app(), &manager, query(first.cursor.clone()))
        .await
        .unwrap();
    assert!(!last.more && last.cursor.is_none());
    assert_eq!((first.records.len(), last.records.len()), (1, 1));
    assert!(first.records[0].id > last.records[0].id);
    for record in first.records.iter().chain(&last.records) {
        assert_eq!(record.values["published"], true);
        assert!(record.values.get("memo").is_none());
        assert!(record.author.is_empty());
        assert_eq!(
            (record.created_at, record.updated_at, record.version),
            (0, 0, 1)
        );
    }
    let own = export_page(
        &mut db,
        app(),
        &alice,
        AppExportQuery {
            limit: None,
            ..query(None)
        },
    )
    .await
    .unwrap();
    assert_eq!(own.records.len(), 3);
    assert!(
        own.records
            .iter()
            .all(|r| r.author.is_empty() && r.created_at == 0)
    );
    assert!(own.records.iter().any(|r| r.values["memo"] == "private"));
}

#[tokio::test]
async fn a_cursor_cannot_cross_readers_revisions_collections_or_installations() {
    let mut db = database().await;
    let alice = actor("alice");
    let batch = request(json!([
        {"collection":"notes","values":{"title":"one"}},
        {"collection":"notes","values":{"title":"two"}}
    ]));
    run(&mut db, &app(), &alice, batch).await.unwrap();
    let first = export_page(&mut db, app(), &alice, query(None))
        .await
        .unwrap();
    let cursor = first.cursor.unwrap();
    let next = || query(Some(cursor.clone()));
    for (app, reader, req) in [
        (app(), actor("bob"), next()),
        (
            App {
                revision: 8,
                ..app()
            },
            actor("alice"),
            next(),
        ),
        (App { id: 2, ..app() }, actor("alice"), next()),
        (
            app(),
            actor("alice"),
            AppExportQuery {
                collection: "folders".into(),
                ..next()
            },
        ),
        (app(), actor("alice"), query(Some(format!("{cursor}X")))),
        (
            app(),
            Actor {
                now: alice.now + 3_600_000,
                ..actor("alice")
            },
            next(),
        ),
    ] {
        let err = export_page(&mut db, app, &reader, req).await.unwrap_err();
        assert_eq!(err.reason().unwrap().field.as_deref(), Some("cursor"));
    }
    let mut unsupported = app();
    unsupported.definition["format"] = json!(2);
    let err = export_page(&mut db, unsupported, &alice, query(None))
        .await
        .unwrap_err();
    assert_eq!(err.reason().unwrap().field.as_deref(), Some("format"));
}

#[tokio::test]
async fn preview_rolls_back_and_import_remaps_only_typed_references_in_dependency_order() {
    let mut db = database().await;
    let alice = actor("alice");
    let rows = json!([
        {"collection":"notes","cid":"child","values":{"title":"parent","links":[
            {"label":"parent","destination":"parent"},
            {"destination":{"cid":"parent","coll":"folders"}},
            {"destination":"cid:folders:parent"}
        ]}},
        {"collection":"folders","cid":"parent","values":{"title":"root"}}
    ]);
    let preview = AppImport {
        dry_run: true,
        ..request(rows.clone())
    };
    let result = run(&mut db, &app(), &alice, preview).await.unwrap();
    assert!(result.dry_run && result.ids.is_empty());
    assert_eq!(result.imported, 2);
    empty(&mut db).await;
    let result = run(&mut db, &app(), &alice, request(rows)).await.unwrap();
    assert!(!result.dry_run);
    assert_eq!(result.imported, 2);
    let row = records::read(&mut db, &app(), &alice, &result.ids["child"])
        .await
        .unwrap();
    assert_eq!(row.author, "alice");
    assert_eq!(row.values["title"], "parent");
    assert_eq!(row.values["links"][0]["label"], "parent");
    for link in row.values["links"].as_array().unwrap() {
        assert_eq!(link["destination"], result.ids["parent"]);
    }
    let cleared: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM installed_apps WHERE id=1 AND previous IS NULL AND previous_until IS NULL",
    ).fetch_one(&mut db).await.unwrap();
    assert_eq!(cleared, 1);
}

#[tokio::test]
async fn portable_ids_map_to_the_new_installation_and_external_refs_require_access() {
    let mut db = database().await;
    let alice = actor("alice");
    let bob = actor("bob");
    let batch = request(json!([
        {"collection":"notes","cid":"root","values":{"title":"folder"}},
        {"collection":"notes","cid":"child","values":{"title":"entry","links":[{"destination":"root"}]}}
    ]));
    let original = run(&mut db, &app(), &alice, batch).await.unwrap().ids;
    let mut denials = Vec::new();
    for target in [original["root"].as_str(), "absent"] {
        let batch = request(json!([
            {"collection":"notes","values":{"title":"link","links":[{"destination":target}]}}
        ]));
        let err = run(&mut db, &app(), &bob, batch).await.unwrap_err();
        denials.push((err.status(), err.error().to_owned()));
    }
    assert_eq!(denials[0], denials[1]);

    let page = export_page(
        &mut db,
        app(),
        &alice,
        AppExportQuery {
            limit: None,
            ..query(None)
        },
    )
    .await
    .unwrap();
    let target = App {
        id: 2,
        dm: Some(5),
        ..app()
    };
    let req = AppImport {
        revision: target.revision,
        rows: page
            .records
            .into_iter()
            .map(|record| AppImportRow {
                cid: Some(record.id),
                collection: record.collection,
                values: record.values,
            })
            .collect(),
        dry_run: false,
    };
    let copied = run(&mut db, &target, &bob, req).await.unwrap().ids;
    let row = records::read(&mut db, &target, &bob, &copied[&original["child"]])
        .await
        .unwrap();
    assert_eq!(row.author, "bob");
    assert_ne!(copied[&original["root"]], original["root"]);
    assert_eq!(
        row.values["links"][0]["destination"],
        copied[&original["root"]]
    );
}

#[tokio::test]
async fn stale_invalid_forbidden_or_conflicting_rows_never_leave_a_partial_import() {
    let mut db = database().await;
    let alice = actor("alice");
    let good = json!({"collection":"notes","values":{"title":"first"}});
    let stale = AppImport {
        revision: 6,
        ..request(json!([good]))
    };
    assert_eq!(
        run(&mut db, &app(), &alice, stale)
            .await
            .unwrap_err()
            .status(),
        StatusCode::CONFLICT
    );
    for dry_run in [false, true] {
        let duplicate = AppImport {
            dry_run,
            ..request(json!([good, good]))
        };
        let err = run(&mut db, &app(), &alice, duplicate).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::CONFLICT);
        empty(&mut db).await;
    }
    let invalid = request(json!([good,{"collection":"notes","values":{"title":123}}]));
    assert_eq!(
        run(&mut db, &app(), &alice, invalid)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_REQUEST
    );
    let mut denied = app();
    denied.definition["collections"][1]["create"] = json!("false");
    let batch = request(json!([good,{"collection":"folders","values":{"title":"second"}}]));
    let manager = Actor {
        manager: true,
        ..actor("alice")
    };
    assert_eq!(
        run(&mut db, &denied, &manager, batch)
            .await
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );
    empty(&mut db).await;
}

#[tokio::test]
async fn nested_content_is_screened_and_oversized_batches_and_cycles_are_rejected() {
    let mut db = database().await;
    let alice = actor("alice");
    let blocked = request(json!([
        {"collection":"notes","values":{"title":"first","links":[{"label":"fuck"}]}}
    ]));
    let err = import_rows(
        db.begin().await.unwrap().into(),
        &app(),
        &alice,
        &Settings::DENY,
        blocked,
    )
    .await
    .unwrap_err();
    assert_eq!(err.error(), "Content blocked by profanity filter");
    let row = json!({"collection":"notes","cid":"x","values":{"title":"one"}});
    for rows in [
        json!([]),
        Value::Array(vec![row.clone(); 501]),
        json!([row, row]),
        json!([
            {"collection":"notes","cid":"x","values":{"title":"one","links":[{"destination":"y"}]}},
            {"collection":"notes","cid":"y","values":{"title":"two","links":[{"destination":"x"}]}}
        ]),
    ] {
        let err = run(&mut db, &app(), &alice, request(rows))
            .await
            .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    }
    empty(&mut db).await;
}

#[test]
fn imports_never_accept_source_author_times_versions_or_grants() {
    for key in [
        "id",
        "author",
        "created_at",
        "updated_at",
        "version",
        "grants",
        "op",
    ] {
        let req = json!({"revision":7,"rows":[{"collection":"notes","values":{},(key):"ignored"}]});
        assert!(serde_json::from_value::<AppImport>(req).is_err());
    }
}

#[test]
fn remapping_does_not_discard_bad_metadata_or_expand_unknown_collection_names() {
    for reference in [
        json!({"cid":"folder","coll":"notes"}),
        json!({"cid":"folder","extra":"bad"}),
        json!("cid:notes:folder"),
    ] {
        let rows = request(json!([
            {"collection":"notes","values":{"title":"entry","links":[{"destination":reference}]}},
            {"collection":"folders","cid":"folder","values":{"title":"root"}}
        ]))
        .rows;
        assert!(remap::writes(&app().definition, rows).is_err());
    }
    let rows = request(json!([
        {"collection":"notes","values":{"links":[{"destination":"target"}]}},
        {"collection":"unknown","cid":"target","values":{}}
    ]))
    .rows;
    assert_eq!(
        remap::writes(&app().definition, rows).unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
}
