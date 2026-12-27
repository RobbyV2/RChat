use super::*;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::json;
use sqlx::Connection;

// A complete import-free module with one (i32, i32) -> i64 function, one
// page of memory and an active data segment halfway through that page.
const PREFIX: &[u8] = b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7e";
const FUNCTION: &[u8] = b"\x03\x02\x01\x00\x05\x03\x01\x00\x01";
const EXPORTS: &[u8] = b"\x07\x10\x02\x06memory\x02\x00\x03run\x00\x00";

fn leb(mut n: u64, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push((n as u8 & 127) | 128);
        n >>= 7;
    }
    out.push(n as u8);
}

fn section(module: &mut Vec<u8>, id: u8, data: &[u8]) {
    module.push(id);
    leb(data.len() as u64, module);
    module.extend(data);
}

fn module(instructions: &[u8], data: &[u8]) -> Vec<u8> {
    let mut wasm = [PREFIX, FUNCTION, EXPORTS].concat();
    let mut code = vec![1];
    leb(instructions.len() as u64 + 2, &mut code);
    code.push(0); // no locals
    code.extend(instructions);
    code.push(0x0b);
    section(&mut wasm, 10, &code);
    let mut segment = vec![1, 0, 0x41, 0x80, 0x80, 2, 0x0b];
    leb(data.len() as u64, &mut segment);
    segment.extend(data);
    section(&mut wasm, 11, &segment);
    wasm
}

fn packed(length: usize) -> Vec<u8> {
    let mut result = vec![0x42]; // i64.const (32768 << 32) | length
    leb((32768_u64 << 32) | length as u64, &mut result);
    result
}

fn constant(value: Value) -> Vec<u8> {
    let data = serde_json::to_vec(&value).unwrap();
    module(&packed(data.len()), &data)
}

// Wrap the actual input in {"result":...}. This exercises the ABI and lets
// tests inspect exactly what a guest can read, without a host-side mock.
fn echo() -> Vec<u8> {
    let mut ops = vec![
        0x41, 0x8a, 0x80, 2, 0x20, 0, 0x20, 1, 0xfc, 10, 0, 0, // memory.copy(32778,ptr,len)
        0x41, 0x8a, 0x80, 2, 0x20, 1, 0x6a, 0x41, 0xfd, 0, 0x3a, 0, 0, // closing brace
    ];
    ops.extend(packed(11));
    ops.extend([0x20, 1, 0xad, 0x7c]); // add input length
    module(&ops, br#"{"result":"#)
}

fn app(wasm: &[u8]) -> App {
    App {
        id: 1,
        revision: 7,
        definition: json!({
            "format":1, "name":"Notes", "id":"notes", "version":"1.0.0", "author":{"name":"Examples"},
            "collections":[{
                "name":"notes", "see":"author == me || published", "create":"true",
                "update":[{"fields":"*","rule":"author == me"}], "delete":"author == me",
                "see_fields":[{"fields":["author","memo"],"rule":"author == me"}],
                "fields":[
                    {"name":"title","type":"text","required":true},
                    {"name":"memo","type":"text"},
                    {"name":"published","type":"bool","default":false}
                ]
            }],
            "actions":[{
                "name":"run", "label":"Run", "scope":"record","collection":"notes",
                "authority":"invoker", "args":[], "rule":"true",
                "code":{"lang":"wasm","src":URL_SAFE_NO_PAD.encode(wasm)}
            }]
        }),
        ..Default::default()
    }
}

fn actor(name: &str) -> Actor {
    Actor {
        name: name.into(),
        now: 1_800_000_000_000,
        pepper: b"action-test-only".to_vec(),
        ..Default::default()
    }
}

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys=ON",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY,previous TEXT,previous_until INTEGER)",
        "INSERT INTO installed_apps VALUES(1,'old',100)",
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
    sqlx::query(
        r#"INSERT INTO app_records VALUES
           (1,'visible','notes','alice',1,2,4,'{"title":"hello","memo":"restricted","published":true}'),
           (1,'hidden','notes','alice',1,2,4,'{"title":"private","published":false}')"#,
    ).execute(&mut conn).await.unwrap();
    sqlx::query("INSERT INTO app_record_usage VALUES(1,'notes',2,22)")
        .execute(&mut conn)
        .await
        .unwrap();
    conn
}

fn request() -> AppActionRequest {
    serde_json::from_value(json!({"args":{},"record":"visible","version":4,"revision":7})).unwrap()
}

async fn call(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    req: AppActionRequest,
) -> Result<AppActionResult, ApiError> {
    let settings = Settings {
        profanity_filter: false,
        ..Settings::DENY
    };
    run(
        conn.begin().await?.into(),
        app,
        actor,
        &settings,
        "run",
        req,
    )
    .await
}

#[test]
fn rejects_foreign_authority_undeclared_bindings_and_unsafe_modules() {
    let base = app(&echo()).definition;
    validate(&base).unwrap();
    for (field, value) in [
        ("authority", json!("app")),
        ("reads", json!("all")),
        ("collection", json!("missing")),
        ("creates", json!(["missing"])),
        ("mutate", json!(["add"])),
        ("calls", json!(["notify"])),
        ("args", json!([{"name":"who","type":"user"}])),
        ("rule", json!("unknown()")),
        ("fuel", json!(0)),
        ("fuel", json!(runtime::FUEL + 1)),
        ("code", json!({"lang":"js","src":"42"})),
        ("code", json!({"lang":"wasm","src":"AAAA"})),
    ] {
        let mut def = base.clone();
        def["actions"][0][field] = value;
        assert!(validate(&def).is_err(), "{field}");
    }
    let mut wasi = echo();
    let import = b"\x02\x23\x01\x16wasi_snapshot_preview1\x08fd_write\x00\x00";
    wasi.splice(PREFIX.len()..PREFIX.len(), import.iter().copied());
    assert!(validate(&app(&wasi).definition).is_err());
    let mut huge = echo();
    huge[PREFIX.len() + FUNCTION.len() - 1] = 17;
    assert!(validate(&app(&huge).definition).is_err());
    let mut bad_entry = base;
    bad_entry["actions"][0]["code"]["export"] = json!("not_present");
    assert!(validate(&bad_entry).is_err());
}

#[tokio::test]
async fn only_the_projected_context_and_typed_arguments_reach_the_guest() {
    let mut conn = database().await;
    let mut app = app(&echo());
    let action = &mut app.definition["actions"][0];
    action["args"] = json!([{"name":"count","type":"number","min":0,"required":true}]);
    action["rule"] = json!("args.count > 0");
    validate(&app.definition).unwrap();
    let bob = Actor {
        manager: true,
        ..actor("bob")
    };
    let req = || AppActionRequest {
        args: json!({"count":2}),
        ..request()
    };
    let answer = call(&mut conn, &app, &bob, req()).await.unwrap();
    assert_eq!(answer.result["me"], json!({"id":"bob","roles":[]}));
    assert_eq!(answer.result["args"], json!({"count":2}));
    let record = &answer.result["record"];
    assert_eq!(record["id"], "visible");
    assert_eq!(record["author"], "");
    assert_eq!(record["values"], json!({"title":"hello","published":true}));
    assert_eq!(answer.writes, 0);
    for id in ["hidden", "absent"] {
        let input = AppActionRequest {
            record: Some(id.into()),
            version: Some(99),
            ..req()
        };
        let err = call(&mut conn, &app, &bob, input).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);
        assert!(err.reason().is_none());
    }
    for (args, status) in [
        (json!({}), StatusCode::BAD_REQUEST),
        (json!({"count":"2"}), StatusCode::BAD_REQUEST),
        (json!({"count":0}), StatusCode::FORBIDDEN),
    ] {
        let input = AppActionRequest { args, ..req() };
        assert_eq!(
            call(&mut conn, &app, &bob, input)
                .await
                .unwrap_err()
                .status(),
            status
        );
    }
    let stale = AppActionRequest {
        version: Some(3),
        ..req()
    };
    assert_eq!(
        call(&mut conn, &app, &bob, stale)
            .await
            .unwrap_err()
            .status(),
        StatusCode::CONFLICT
    );
    let action = &mut app.definition["actions"][0];
    action["scope"] = json!("app");
    action.as_object_mut().unwrap().remove("collection");
    assert!(call(&mut conn, &app, &bob, req()).await.is_err());
    let scoped = AppActionRequest {
        record: None,
        version: None,
        ..req()
    };
    let answer = call(&mut conn, &app, &bob, scoped).await.unwrap();
    assert!(answer.result["record"].is_null());
}

async fn counts(conn: &mut AnyConnection) -> (i64, i64, i64) {
    sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM app_records),
                (SELECT version FROM app_records WHERE id='visible'),
                (SELECT COUNT(*) FROM installed_apps WHERE previous IS NOT NULL)",
    )
    .fetch_one(conn)
    .await
    .unwrap()
}

#[tokio::test]
async fn confirmation_previews_and_a_denied_second_write_leave_nothing_behind() {
    let mut conn = database().await;
    let mut app = app(&constant(json!({"result":"saved","writes":[
        {"op":"create","collection":"notes","values":{"title":"child"}},
        {"op":"update","id":"visible","version":4,"values":{"title":"changed"}}
    ]})));
    let action = &mut app.definition["actions"][0];
    action["creates"] = json!(["notes"]);
    action["mutate"] = json!(["update"]);
    action["confirm"] = json!(true);
    validate(&app.definition).unwrap();
    let alice = actor("alice");
    let approved = || AppActionRequest {
        confirmed: true,
        ..request()
    };
    for (revision, status) in [
        (None, StatusCode::BAD_REQUEST),
        (Some(6), StatusCode::CONFLICT),
    ] {
        let req = AppActionRequest {
            revision,
            ..approved()
        };
        let err = call(&mut conn, &app, &alice, req).await.unwrap_err();
        assert_eq!(err.status(), status);
        assert_eq!(counts(&mut conn).await, (2, 4, 1));
    }
    for req in [
        request(),
        AppActionRequest {
            dry_run: true,
            ..approved()
        },
    ] {
        let preview = call(&mut conn, &app, &alice, req).await.unwrap();
        assert!(!preview.confirmed);
        assert_eq!(preview.writes, 2);
        assert!(
            serde_json::to_value(&preview)
                .unwrap()
                .get("changed")
                .is_none()
        );
        assert_eq!(counts(&mut conn).await, (2, 4, 1));
    }
    let bob = Actor {
        manager: true,
        ..actor("bob")
    };
    let err = call(&mut conn, &app, &bob, approved()).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::FORBIDDEN);
    assert_eq!(counts(&mut conn).await, (2, 4, 1));
    let answer = call(&mut conn, &app, &alice, approved()).await.unwrap();
    assert!(answer.confirmed);
    assert!(answer.changed.iter().any(|id| id == "visible"));
    assert!(
        serde_json::to_value(&answer)
            .unwrap()
            .get("changed")
            .is_none()
    );
    assert_eq!(answer.revision, 7);
    assert_eq!(counts(&mut conn).await, (3, 5, 0));
    assert_eq!(
        records::read(&mut conn, &app, &alice, "visible")
            .await
            .unwrap()
            .values["title"],
        "changed"
    );
}

#[tokio::test]
async fn runtime_bounds_fuel_memory_output_and_guest_authority() {
    let mut db = database().await;
    let alice = actor("alice");
    let mut looping = app(&module(&[3, 0x40, 12, 0, 11, 0], &[]));
    looping.definition["actions"][0]["fuel"] = json!(10_000);
    // A stale revision must stop even a dry run before the guest can trap.
    let stale = AppActionRequest {
        dry_run: true,
        revision: Some(6),
        ..request()
    };
    let err = call(&mut db, &looping, &alice, stale).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);
    let err = call(&mut db, &looping, &alice, request())
        .await
        .unwrap_err();
    assert_eq!(
        err.reason().unwrap().control.as_deref(),
        Some("app_action_fuel")
    );
    let mut growth = vec![0x41, 16, 0x40, 0, 0x1a]; // memory.grow(16) exceeds one MiB
    growth.extend(packed(15));
    for module in [
        module(&growth, br#"{"result":true}"#),
        module(&packed(runtime::MESSAGE + 1), &[]),
        module(&[0x42, 0x81, 0x80, 0x80, 0x80, 0x80, 0x80, 0xc0, 0], &[]), // ptr 65536, len 1
        module(&packed(1), &[0xff]),
        constant(json!({"result":true,"calls":["notify"]})),
        constant(
            json!({"result":true,"writes":[{"op":"create","collection":"notes","values":{}}]}),
        ),
    ] {
        assert!(
            call(&mut db, &app(&module), &alice, request())
                .await
                .is_err()
        );
    }
    for (id, version) in [("hidden", 4), ("absent", 4), ("visible", 5)] {
        let mut other = app(&constant(json!({"result":null,"writes":[
            {"op":"delete","id":id,"version":version}
        ]})));
        other.definition["actions"][0]["mutate"] = json!(["delete"]);
        let err = call(&mut db, &other, &alice, request()).await.unwrap_err();
        assert_eq!(err.status(), StatusCode::FORBIDDEN);
    }
    assert_eq!(counts(&mut db).await, (2, 4, 1));
}

#[tokio::test]
async fn action_writes_still_require_visible_fields_and_room_under_the_quota() {
    let mut db = database().await;
    let mut hidden = app(&constant(json!({"result":null, "writes":[
        {"op":"update","id":"visible","version":4,"values":{"memo":"guessed"}}
    ]})));
    hidden.definition["actions"][0]["mutate"] = json!(["update"]);
    hidden.definition["collections"][0]["update"][0]["rule"] = json!("true");
    let err = call(&mut db, &hidden, &actor("bob"), request())
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::FORBIDDEN);
    let mut full = app(&constant(json!({"result":true, "writes":[
        {"op":"create","collection":"notes","values":{"title":"extra"}}
    ]})));
    full.definition["actions"][0]["creates"] = json!(["notes"]);
    full.definition["collections"][0]["limits"] = json!({"records":2});
    let err = call(&mut db, &full, &actor("alice"), request())
        .await
        .unwrap_err();
    assert_eq!(
        err.reason().unwrap().control.as_deref(),
        Some("app_records_max")
    );
    let mut blocked = app(&constant(json!({"result":true, "writes":[
        {"op":"create","collection":"notes","values":{"title":"fuck"}}
    ]})));
    blocked.definition["actions"][0]["creates"] = json!(["notes"]);
    let err = run(
        db.begin().await.unwrap().into(),
        &blocked,
        &actor("alice"),
        &Settings::DENY,
        "run",
        request(),
    )
    .await
    .unwrap_err();
    assert_eq!(err.error(), "Content blocked by profanity filter");
    assert_eq!(counts(&mut db).await, (2, 4, 1));
}

#[tokio::test]
async fn run_requires_a_manual_invoker_and_obeys_input_and_change_limits() {
    let mut db = database().await;
    let alice = actor("alice");
    let mut action = app(&echo());
    action.dm = Some(2);
    let err = call(&mut db, &action, &alice, request()).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    action.dm = None;
    let linked = Actor {
        link: Some("copy".into()),
        ..actor("alice")
    };
    let err = call(&mut db, &action, &linked, request())
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    action.definition["actions"][0]["on"] = json!(["create"]);
    let err = call(&mut db, &action, &alice, request()).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);

    let change = json!({"op":"create","collection":"notes","values":{"title":"copy"}});
    let mut excessive = app(&constant(
        json!({"result":true,"writes":vec![change; MAX_WRITES + 1]}),
    ));
    excessive.definition["actions"][0]["creates"] = json!(["notes"]);
    let err = call(&mut db, &excessive, &alice, request())
        .await
        .unwrap_err();
    assert_eq!(
        err.reason().unwrap().control.as_deref(),
        Some("app_action_writes")
    );
    sqlx::query("UPDATE app_records SET data=$1 WHERE id='visible'")
        .bind(json!({"title":"x".repeat(runtime::MESSAGE)}).to_string())
        .execute(&mut db)
        .await
        .unwrap();
    let err = call(&mut db, &app(&echo()), &alice, request())
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(counts(&mut db).await, (2, 4, 1));
}

#[test]
fn triggers_reject_unbound_ambiguous_and_privileged_definitions() {
    let mut app = app(&echo());
    let def = &mut app.definition;
    def["collections"][0]["emits"] = json!([
        {"on":["update"],"signal":"elsewhere"},
        {"on":["create"],"link":"elsewhere"},
        {"on":["create"],"action":"run"}
    ]);
    validate(def).unwrap();
    for (field, value) in [
        ("on", json!(["create"])),
        ("confirm", json!(true)),
        ("args", json!([{"name":"input","type":"text"}])),
        ("mutate", json!(["update"])),
    ] {
        let mut bad = def.clone();
        bad["actions"][0][field] = value;
        assert!(validate(&bad).is_err(), "{field}");
    }
    for emit in [
        json!({"on":["delete"],"action":"run"}),
        json!({"on":["create"],"action":"missing"}),
        json!({"on":["create"],"action":"run","when":"false"}),
    ] {
        def["collections"][0]["emits"] = json!([emit]);
        assert!(validate(def).is_err());
    }
    def["collections"][0]["emits"] = json!([]);
    def["actions"][0]["scope"] = json!("app");
    def["actions"][0]["on"] = json!(["create", "update"]);
    validate(def).unwrap();
}

#[tokio::test]
async fn a_visible_trigger_creates_one_row_without_reentering_itself() {
    let mut db = database().await;
    let alice = actor("alice");
    let mut app = app(&constant(json!({"result":true,"writes":[
        {"op":"create","collection":"notes","values":{"title":"trigger output"}}
    ]})));
    app.definition["actions"][0]["creates"] = json!(["notes"]);
    app.definition["collections"][0]["emits"] = json!([{"on":["create"],"action":"run"}]);
    validate(&app.definition).unwrap();
    let mut tx = db.begin().await.unwrap();
    let written = records::write(
        &mut tx,
        &app,
        &alice,
        records::WriteRequest {
            writes: vec![Write::Create {
                collection: "notes".into(),
                values: json!({"title":"original"}),
                cid: None,
            }],
        },
    )
    .await
    .unwrap();
    let settings = Settings {
        profanity_filter: false,
        ..Settings::DENY
    };
    after_write(&mut tx, &app, &alice, &settings, &written)
        .await
        .unwrap();
    assert_eq!(counts(&mut tx).await.0, 4);
    let denied = after_write(&mut tx, &app, &actor("bob"), &settings, &written)
        .await
        .unwrap_err();
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert_eq!(counts(&mut tx).await.0, 4);
    tx.rollback().await.unwrap();
    assert_eq!(counts(&mut db).await.0, 2);
}
