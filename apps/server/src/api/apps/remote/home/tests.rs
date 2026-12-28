use super::*;
use axum::http::StatusCode;

#[test]
fn an_open_reply_contains_only_the_remote_members_app_identity_and_roles() {
    let app = App {
        id: 37,
        revision: 4,
        server: "private-place".into(),
        can_manage: true,
        definition: json!({"name":"Projects","collections":[{"name":"hidden"}]}),
        ..Default::default()
    };
    let actor = Actor {
        name: "alice@remote.example".into(),
        remote: true,
        roles: vec!["Reader".into()],
        ..Default::default()
    };
    assert_eq!(
        description(&app, &actor),
        json!({
            "id":37,"revision":4,"name":"Projects","roles":["Reader"]
        })
    );
}

use crate::api::test_util::{add_member, each_db_one_connection};
use crate::instance::Instance;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_fed::call::Ports;

const MEMBER: &str = "alice@remote.example";
const INSTANCE: &str = "remote-installation";
const APP: i64 = 37;

fn peer() -> Origin {
    Origin::accept("https://remote.example", &Ports::Any).unwrap()
}

fn request(session: &str, lease: Option<&str>, input: Value) -> Value {
    let mut value = json!({"member":MEMBER,"app":APP,"session":session,"input":input});
    if let Some(lease) = lease {
        value["lease"] = json!(lease);
    }
    value
}

#[test]
fn envelope_requires_the_exact_peer_and_an_active_lease_outside_bootstrap() {
    let session = "a".repeat(64);
    let lease = "b".repeat(64);
    let raw = request(&session, None, json!({}));
    for method in [Method::Open, Method::Subscribe] {
        assert!(Request::parse(&peer(), method, raw.clone()).is_ok());
    }
    for method in [
        Method::Page,
        Method::Write,
        Method::Run,
        Method::Signal,
        Method::DocState,
        Method::DocEdit,
    ] {
        assert!(Request::parse(&peer(), method, raw.clone()).is_err());
        assert!(
            Request::parse(&peer(), method, request(&session, Some(&lease), json!({}))).is_ok()
        );
    }
    for method in [Method::Open, Method::Push, Method::Revoked] {
        assert!(
            Request::parse(&peer(), method, request(&session, Some(&lease), json!({}))).is_err()
        );
    }
    for (key, value) in [
        ("member", json!("alice")),
        ("member", json!("alice@another.example")),
        ("member", json!("alice@remote.example:443")),
        ("app", json!(0)),
        ("session", json!("A".repeat(64))),
        ("lease", Value::Null),
        ("roles", json!(["admin"])),
        ("manager", json!(true)),
        ("uid", json!(1)),
    ] {
        let mut forged = raw.clone();
        forged[key] = value;
        assert!(
            Request::parse(&peer(), Method::Open, forged).is_err(),
            "{key}"
        );
    }
}

#[test]
fn operations_cannot_override_roles_execute_inline_code_or_ask_for_a_place() {
    for (method, input) in [
        (Method::Open, json!({"server":"private"})),
        (Method::Page, json!({"collection":"items","as":"owner"})),
        (
            Method::Run,
            json!({"name":"test","args":{},"code":{"src":"untrusted"}}),
        ),
        (
            Method::Write,
            json!({"writes":[{"op":"create","collection":"items","values":{},"author":"owner"}]}),
        ),
        (
            Method::Signal,
            json!({"name":"refresh","values":{},"from":"owner"}),
        ),
        (Method::DocState, json!({"rec":"a","field":"body","uid":1})),
        (
            Method::DocEdit,
            json!({"rec":"a","field":"body","value":"b","version":1,"force":true}),
        ),
        (Method::Subscribe, json!({"as":"owner"})),
        (Method::Subscribe, json!({"after":"invalid"})),
    ] {
        assert!(Operation::parse(method, input).is_err(), "{method:?}");
    }
    assert_eq!(
        reply(&json!({"value":"z".repeat(2 << 20)}), None)
            .unwrap_err()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
}

// The installed test action returns a constant proposal for one create.
// No module or execution options are supplied by the remote request.
fn preview() -> Value {
    let output = br#"{"result":1,"writes":[{"op":"create","collection":"notes","values":{"title":"preview"}}]}"#;
    let n = u8::try_from(output.len()).unwrap();
    assert!(n < 120);
    let mut module = b"\0asm\x01\0\0\0\x01\x07\x01\x60\x02\x7f\x7f\x01\x7e\x03\x02\x01\x00\x05\x03\x01\x00\x01\x07\x10\x02\x06memory\x02\x00\x03run\x00\x00".to_vec();
    // i64.const (32768 << 32) | n, and an active data segment at 32768.
    module.extend([
        10,
        12,
        1,
        10,
        0,
        0x42,
        n | 128,
        128,
        128,
        128,
        128,
        128,
        32,
        11,
    ]);
    module.extend([11, n + 8, 1, 0, 0x41, 128, 128, 2, 11, n]);
    module.extend(output);
    json!({"name":"propose","label":"Preview","scope":"app","authority":"invoker",
        "rule":"!me.member && me.role(\"Reader\")","args":[],"creates":["notes"],"confirm":true,
        "code":{"lang":"wasm","src":URL_SAFE_NO_PAD.encode(module)}})
}

async fn fixture(state: &AppState) {
    db::NewUser::plain("owner").add(&state.db).await;
    for key in ["workspace_apps", "fed", "apps_remote"] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,'1') ON CONFLICT(key) DO UPDATE SET value='1'")
            .bind(key).execute(&state.db).await.unwrap();
    }
    Settings::forget(&state.db);
    let mut health = rchat_fed::health::fresh(peer().authority(), None);
    health.id = Some(INSTANCE.into());
    let record = json!({"health":health,"allowed":true,"negotiated":true,"public":{},"calls":[]});
    sqlx::query("INSERT INTO fed_hosts(host,record,updated_at) VALUES($1,$2,1)")
        .bind(peer().authority())
        .bind(record.to_string())
        .execute(&state.db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES('club','Private club','owner',1)")
        .execute(&state.db).await.unwrap();
    add_member(&state.db, "club", "owner", 1, 0, 1).await;
    let rule =
        "!me.member && !me.admin && !me.owner && me.role(\"Reader\") && !me.role(\"Everyone\")";
    let def = json!({
        "name":"Notes","roles":[{"name":"Reader","bind":"none"},{"name":"Everyone","bind":"everyone"}],
        "collections":[{"name":"notes","create":rule,"see":format!("({rule}) && !hidden"),
            "update":[{"fields":["title","body"],"rule":rule}],"delete":"false",
            "fields":[{"name":"title","type":"text"},{"name":"hidden","type":"bool","default":false},
                {"name":"body","type":"doc","doc":{"kind":"text"}},
                {"name":"secret","type":"doc","doc":{"kind":"text"}}],
            "see_fields":[{"fields":["author","secret"],"rule":"me.member"}]}],
        "signals":[{"name":"refresh","fields":[],"send":rule,"receive":rule},
            {"name":"private","fields":[],"send":rule,"receive":"me.member"}],
        "actions":[preview()]
    });
    sqlx::query(if db::is_sqlite(&state.db) {
        "INSERT INTO installed_apps(id,server,app_key,definition,created_at)
        VALUES($1,'club','notes',$2,1)"
    } else {
        "INSERT INTO installed_apps(id,server,app_key,definition,created_at)
        OVERRIDING SYSTEM VALUE VALUES($1,'club','notes',$2,1)"
    })
    .bind(APP)
    .bind(def.to_string())
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO app_remote_policy(server,owner_uid,enabled,revision)
        SELECT 'club',uid,1,1 FROM users WHERE username='owner'",
    )
    .execute(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO app_remote_members(app,member,origin,instance,roles)
        VALUES($1,$2,$3,$4,$5)",
    )
    .bind(APP)
    .bind(MEMBER)
    .bind(peer().as_str())
    .bind(INSTANCE)
    .bind("[\"Reader\"]")
    .execute(&state.db)
    .await
    .unwrap();
    for (id, hidden) in [("public", false), ("hidden", true)] {
        let values = json!({"title":"Original","body":"old","secret":"sensitive","hidden":hidden});
        sqlx::query(
            "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
            VALUES($1,$2,'notes','owner',1,1,1,$3)",
        )
        .bind(APP)
        .bind(id)
        .bind(values.to_string())
        .execute(&state.db)
        .await
        .unwrap();
    }
}

async fn send(
    state: &AppState,
    method: Method,
    session: &str,
    lease: Option<&str>,
    input: Value,
) -> Result<Value, ApiError> {
    call(
        state,
        &peer(),
        INSTANCE,
        method,
        request(session, lease, input),
    )
    .await
}

async fn count(state: &AppState) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM app_records WHERE app=$1")
        .bind(APP)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn open_is_read_only_and_current_authority_is_required_on_every_operation() {
    for (state, temp) in each_db_one_connection("remote_app_home").await {
        let state = state.with_instance(Instance::ephemeral_at("https://home.example"));
        let session = "a".repeat(64);
        assert!(!Settings::cached(&state.db).await.apps_remote);
        assert!(
            send(&state, Method::Open, &session, None, json!({}))
                .await
                .is_err()
        );
        fixture(&state).await;
        assert!(
            call(
                &state,
                &peer(),
                "replacement",
                Method::Open,
                request(&session, None, json!({}))
            )
            .await
            .is_err()
        );
        let opened = send(&state, Method::Open, &session, None, json!({}))
            .await
            .unwrap();
        assert_eq!(
            opened,
            json!({"data":{"id":APP,"name":"Notes","revision":1,"roles":["Reader"]}})
        );
        let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM app_remote_sessions")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(sessions, 0);
        let subscribed = send(&state, Method::Subscribe, &session, None, json!({}))
            .await
            .unwrap();
        assert_eq!(subscribed["data"], json!({"signals":[]}));
        let lease = subscribed["lease"].as_str().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        push::CAPTURE
            .scope(tx, exercise(&state, &session, lease, rx))
            .await;
        temp.done(state).await;
    }
}

async fn exercise(
    state: &AppState,
    session: &str,
    lease: &str,
    notices: std::sync::mpsc::Receiver<push::Notice>,
) {
    let request = |method, input| send(state, method, session, Some(lease), input);
    let page = json!({"collection":"notes"});
    let rows = request(Method::Page, page.clone()).await.unwrap();
    let rows = rows["data"]["records"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["author"], "");
    assert!(rows[0]["values"].get("secret").is_none());
    let doc = json!({"rec":"public","field":"body"});
    for input in [
        json!({"rec":"hidden","field":"body"}),
        json!({"rec":"public","field":"secret"}),
    ] {
        assert!(request(Method::DocState, input).await.is_err());
    }
    let before = request(Method::DocState, doc.clone()).await.unwrap();
    assert_eq!(before["data"]["value"], "old");
    let other = "b".repeat(64);
    let second = send(state, Method::Subscribe, &other, None, json!({}))
        .await
        .unwrap();
    let edit = json!({"rec":"public","field":"body","version":1,"value":"new","base":before["data"]["base"]});
    assert!(
        send(state, Method::DocEdit, &other, Some(lease), edit.clone())
            .await
            .is_err()
    );
    assert!(
        send(
            state,
            Method::DocEdit,
            &other,
            second["lease"].as_str(),
            edit.clone()
        )
        .await
        .is_err()
    );
    let edited = request(Method::DocEdit, edit).await.unwrap();
    assert_eq!(edited["data"]["value"], "new");
    assert_eq!(edited["data"]["version"], 2);
    let hint = notices.try_recv().unwrap();

    // The home may never commit an edit whose response cannot be returned.
    let oversized =
        json!({"rec":"public","field":"body","version":2,"value":"a".repeat(640 * 1024)});
    assert_eq!(
        request(Method::DocEdit, oversized)
            .await
            .unwrap_err()
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let unchanged = request(Method::DocState, doc).await.unwrap();
    assert_eq!(unchanged["data"]["version"], 2);
    assert_eq!(unchanged["data"]["value"], "new");
    assert!(notices.try_recv().is_err());

    let pepper = db::pepper(&state.db).await.unwrap();
    let target = {
        let mut conn = state.db.acquire().await.unwrap();
        super::super::push_targets(&mut conn, APP, 1, state.clock.unix_ms(), &pepper)
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.session == session)
            .unwrap()
    };
    for invisible in [
        push::Notice::Records(vec!["hidden".into()]),
        push::Notice::Document {
            record: "public".into(),
            field: "secret".into(),
        },
    ] {
        assert!(
            push::prepare(state, 1, &invisible, &target)
                .await
                .unwrap()
                .is_none()
        );
    }
    let push = push::prepare(state, 1, &hint, &target)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        push,
        json!({"member":MEMBER,"app":APP,"session":session,"lease":lease,"seq":1,"data":{"reload":true}})
    );

    let action = json!({"name":"propose","args":{},"revision":1});
    let preview = request(Method::Run, action.clone()).await.unwrap();
    assert_eq!(
        preview["data"],
        json!({"result":1,"writes":1,"revision":1,"confirmed":false})
    );
    assert_eq!(count(state).await, 2);
    assert!(notices.try_recv().is_err());
    let mut confirmed = action;
    confirmed["confirmed"] = json!(true);
    assert_eq!(
        request(Method::Run, confirmed).await.unwrap(),
        json!({"data":{"result":1,"writes":1,"revision":1,"confirmed":true}})
    );
    assert_eq!(count(state).await, 3);
    let action_hint = notices.try_recv().unwrap();
    assert!(matches!(&action_hint, push::Notice::Records(ids) if ids.len() == 1));
    assert_eq!(
        push::prepare(state, 1, &action_hint, &target)
            .await
            .unwrap()
            .unwrap(),
        json!({"member":MEMBER,"app":APP,"session":session,"lease":lease,"seq":2,"data":{"reload":true}})
    );

    let create = json!({"op":"create","collection":"notes","values":{"title":"mine"}});
    let denied = json!({"op":"update","id":"public","version":2,"values":{"secret":"no"}});
    assert!(
        request(Method::Write, json!({"writes":[create,denied]}))
            .await
            .is_err()
    );
    assert_eq!(count(state).await, 3);
    let written = request(Method::Write, json!({"writes":[create]}))
        .await
        .unwrap();
    let new = &written["data"]["records"][0];
    assert_eq!(new["author"], "");
    let author: String =
        sqlx::query_scalar("SELECT author FROM app_records WHERE app=$1 AND id=$2")
            .bind(APP)
            .bind(new["id"].as_str().unwrap())
            .fetch_one(&state.db)
            .await
            .unwrap();
    assert_eq!(author, MEMBER);
    let record_hint = notices.try_recv().unwrap();
    assert_eq!(
        push::prepare(state, 1, &record_hint, &target)
            .await
            .unwrap()
            .unwrap()["seq"],
        3
    );

    let first = request(Method::Page, json!({"collection":"notes","limit":1}))
        .await
        .unwrap();
    assert_eq!(first["data"]["more"], true);
    let next_page = json!({"collection":"notes","limit":1,"cursor":first["data"]["cursor"]});
    assert!(request(Method::Page, next_page.clone()).await.is_ok());
    assert!(
        send(
            state,
            Method::Page,
            &other,
            second["lease"].as_str(),
            next_page
        )
        .await
        .is_err()
    );

    for name in ["private", "refresh"] {
        let sent = request(Method::Signal, json!({"name":name,"values":{}}))
            .await
            .unwrap();
        assert_eq!(sent, json!({"data":{"ok":true}}));
    }
    let private = notices.try_recv().unwrap();
    assert!(
        push::prepare(state, 1, &private, &target)
            .await
            .unwrap()
            .is_none()
    );
    let renewal = request(Method::Subscribe, json!({})).await.unwrap();
    let signals = renewal["data"]["signals"].as_array().unwrap();
    assert_eq!(signals.len(), 1);
    assert_eq!(signals[0]["from"], MEMBER);
    assert_eq!(signals[0]["name"], "refresh");
    assert!(request(Method::Page, page.clone()).await.is_err());
    assert!(push::prepare(state, 1, &hint, &target).await.is_err());
    let next = renewal["lease"].as_str();
    assert!(
        send(state, Method::Page, session, next, page.clone())
            .await
            .is_ok()
    );
    sqlx::query("UPDATE servers SET seal_forced=1 WHERE name='club'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(
        send(state, Method::Page, session, next, page.clone())
            .await
            .is_err()
    );
    sqlx::query("UPDATE servers SET seal_forced=0 WHERE name='club'")
        .execute(&state.db)
        .await
        .unwrap();
    // A pending revocation of another session for the same principal
    // must bar further reads even with a still-unexpired rotated lease.
    sqlx::query("UPDATE app_remote_sessions SET status='pending',lease_key=NULL,sealed_lease=NULL WHERE session=$1")
        .bind(&other).execute(&state.db).await.unwrap();
    assert!(
        send(state, Method::Page, session, next, page)
            .await
            .is_err()
    );
}
