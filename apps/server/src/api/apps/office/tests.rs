use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use rchat_app_docs::Document;
use serde_json::json;
use sqlx::Connection;

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for statement in [
        "PRAGMA foreign_keys = ON",
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY)",
        "INSERT INTO installed_apps VALUES (1)",
    ] {
        sqlx::query(statement).execute(&mut conn).await.unwrap();
    }
    for ddl in [
        include_str!("../records.sql"),
        include_str!("../office.sql"),
    ] {
        let ddl = ddl.replace("{INT}", "INTEGER").replace("{BYTES}", "BLOB");
        for statement in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
                .execute(&mut conn)
                .await
                .unwrap();
        }
    }
    sqlx::query(
        "INSERT INTO app_records(app,id,collection,author,created_at,updated_at,version,data)
        VALUES (1,'one','items','alice',1,1,1,$1)",
    )
    .bind(json!({"body":"first","private":"hidden","title":"ordinary"}).to_string())
    .execute(&mut conn)
    .await
    .unwrap();
    conn
}

fn app() -> App {
    App {
        id: 1,
        rollback: false,
        definition: json!({"collections":[{
            "name":"items","see":"true","create":"true","delete":"author == me",
            "update":[{"fields":["body","private"],"rule":"author == me"}],
            "see_fields":[{"fields":["author","private"],"rule":"author == me"}],
            "fields":[
                {"name":"body","type":"doc","doc":{"kind":"text"}},
                {"name":"private","type":"doc","doc":{"kind":"text"}},
                {"name":"title","type":"text"}
            ]
        }]}),
        ..Default::default()
    }
}

fn actor(name: &str) -> Actor {
    Actor {
        name: name.to_owned(),
        now: 100,
        pepper: b"office-test-only".to_vec(),
        ..Default::default()
    }
}

#[tokio::test]
async fn documents_obey_the_record_projection_and_update_rules() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let bob = actor("bob");
    for (who, key) in [(&bob, "private"), (&alice, "title"), (&alice, "missing")] {
        let row = records::read(&mut conn, &app, who, "one").await.unwrap();
        assert_eq!(
            Field::visible(&app, row, key).err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
    }
    let field = Field::visible(
        &app,
        records::read(&mut conn, &app, &alice, "one").await.unwrap(),
        "body",
    )
    .unwrap();
    assert!(field.expect(1).is_ok());
    assert_eq!(field.expect(2).unwrap_err().status(), StatusCode::CONFLICT);
    field.editable(&mut conn, &app, &alice).await.unwrap();
    let live = field.live(&mut conn).await.unwrap();
    field
        .save(&mut conn, &alice, &live, "First".into())
        .await
        .unwrap();
    let reader = Field::visible(
        &app,
        records::read(&mut conn, &app, &bob, "one").await.unwrap(),
        "body",
    )
    .unwrap();
    assert_eq!(
        reader
            .editable(&mut conn, &app, &bob)
            .await
            .unwrap_err()
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(reader.versions(&mut conn).await.unwrap()[0].author, "");
    assert_eq!(field.versions(&mut conn).await.unwrap()[0].author, "alice");
    assert_eq!(reader.snapshot(&mut conn, 1).await.unwrap(), "first");
    assert_eq!(
        reader.snapshot(&mut conn, 2).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn ordinary_record_changes_are_reconciled_and_deletion_removes_history() {
    let mut conn = database().await;
    let app = app();
    let actor = actor("alice");
    let original = records::read(&mut conn, &app, &actor, "one").await.unwrap();
    let field = Field::visible(&app, original, "body").unwrap();
    let live = field.live(&mut conn).await.unwrap();
    assert!(!live.idle(actor.now));
    assert!(live.idle(actor.now + 30 * 60 * 1000));
    field
        .save(&mut conn, &actor, &live, String::new())
        .await
        .unwrap();
    let write = records::Write::Update {
        id: "one".into(),
        version: 1,
        values: json!({"body":"second"}),
    };
    let request = records::WriteRequest {
        writes: vec![write],
    };
    let mut written = records::write(&mut conn, &app, &actor, request)
        .await
        .unwrap();
    let next = Field::visible(&app, written.records.pop().unwrap(), "body").unwrap();
    let live = next.live(&mut conn).await.unwrap();
    assert!(!live.synchronized);
    next.save(&mut conn, &actor, &live, "New".into())
        .await
        .unwrap();
    assert_eq!(next.snapshot(&mut conn, 1).await.unwrap(), "first");
    assert_eq!(next.snapshot(&mut conn, 2).await.unwrap(), "second");
    assert_eq!(next.versions(&mut conn).await.unwrap()[0].n, 2);
    sqlx::query("DELETE FROM app_records WHERE app=1 AND id='one'")
        .execute(&mut conn)
        .await
        .unwrap();
    assert!(field.versions(&mut conn).await.unwrap().is_empty());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_docs")
        .fetch_one(&mut conn)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn untrusted_text_edits_are_checked_and_the_vector_catches_up() {
    let first = content::replace(&[0, 0], &json!("x")).unwrap();
    let mut reader = Document::load([&first]).unwrap();
    let vector = reader.state_vector().unwrap();
    let update = BASE64.encode([1, 1, 2, 0, 132, 0, 0, 1, b'y', 0]);
    let (value, state) = content::patch(&first, &update).unwrap();
    assert_eq!(value, "xy");
    let after = Document::load([&state]).unwrap();
    let diff = after.state_since(&vector).unwrap();
    reader.apply(&diff).unwrap();
    assert_eq!(reader.plain_text("body").unwrap(), "xy");
    let gap = BASE64.encode([1, 1, 2, 2, 132, 2, 1, 1, b'z', 0]);
    assert_eq!(
        content::patch(&first, &gap).unwrap_err().status(),
        StatusCode::CONFLICT
    );
    assert!(content::patch(&first, "not base64").is_err());
    assert!(content::patch(&first, &BASE64.encode([0, 0, 1])).is_err());
}

#[test]
fn json_backed_fields_round_trip_without_evaluating_formulas() {
    let mut state = vec![0, 0];
    for value in [
        json!({"tabs":[{"name":"Budget","cells":[{"at":"A1","input":"=SUM(1,2)"}]}]}),
        json!({"slides":[{"title":"A","body":"A quoted \"word\""}]}),
    ] {
        state = content::replace(&state, &value).unwrap();
        let doc = Document::load([&state]).unwrap();
        assert_eq!(content::value(&doc, false).unwrap(), value);
    }
}

#[tokio::test]
async fn an_edit_base_is_bound_to_the_viewer_and_exact_visible_document_revision() {
    let mut conn = database().await;
    let app = app();
    let alice = actor("alice");
    let row = records::read(&mut conn, &app, &alice, "one").await.unwrap();
    let mut field = Field::visible(&app, row, "body").unwrap();
    let token = field.edit_base(&alice, 42).unwrap().unwrap();
    let refuses = |field: &Field, actor: &Actor, uid, version, base: &str| {
        let result = field.merge_value(actor, uid, version, base, json!("draft"));
        assert_eq!(result.unwrap_err().status(), StatusCode::CONFLICT);
    };
    for invalid in ["first", "", "%", &"A".repeat(2 << 20)] {
        refuses(&field, &alice, 42, 1, invalid);
    }
    for at in [0, 32] {
        let mut bytes = BASE64.decode(&token).unwrap();
        bytes[at] ^= 1;
        refuses(&field, &alice, 42, 1, &BASE64.encode(bytes));
    }
    refuses(&field, &actor("bob"), 42, 1, &token);
    refuses(&field, &alice, 43, 1, &token);
    field.version = 2;
    refuses(&field, &alice, 42, 2, &token);
    field.app += 1;
    refuses(&field, &alice, 42, 1, &token);
    field.app -= 1;
    field.revision += 1;
    refuses(&field, &alice, 42, 1, &token);
    field.revision -= 1;
    field.created_at += 1;
    refuses(&field, &alice, 42, 1, &token);
    field.created_at -= 1;
    field.key.push('x');
    refuses(&field, &alice, 42, 1, &token);
    field.key.pop();
    field.rec.push('x');
    refuses(&field, &alice, 42, 1, &token);
    field.rec.pop();
    field.value = json!("first!");
    assert_eq!(
        field
            .merge_value(&alice, 42, 1, &token, json!("a first"))
            .unwrap(),
        "a first!"
    );
    field.value = json!({"tabs":[]});
    assert!(field.edit_base(&alice, 42).unwrap().is_none());
    assert!(
        field
            .merge_value(&alice, 42, 1, &token, json!("draft"))
            .is_err()
    );
    // The same bytes as a string must not authenticate a structured base.
    let book = json!({"tabs":[]});
    field.value = Value::String(book.to_string());
    let as_text = field.edit_base(&alice, 42).unwrap().unwrap();
    field.kind = Kind::Sheet;
    field.value = book.clone();
    assert_eq!(
        field
            .merge_value(&alice, 42, field.version, &as_text, book)
            .unwrap_err()
            .status(),
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn concurrent_text_and_rich_edits_recheck_access_and_preserve_both_drafts() {
    use crate::api::access::perms::Perm;
    use crate::api::apps::{InstallWorkspace, app_write, install_workspace};
    use crate::api::test_util::{add_member, each_db_one_connection};
    use crate::db;

    for (state, temp) in each_db_one_connection("app_doc_merge").await {
        for (name, mask) in [("alice", Perm::ManageApps as i64), ("bob", 0)] {
            db::NewUser::plain(name).add(&state.db).await;
            add_member(&state.db, "rchat", name, i64::from(mask != 0), mask, 1).await;
        }
        let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
        let bob = db::get_user(&state.db, "bob").await.unwrap().unwrap();
        let definition = json!({
            "format":1,"id":"notes","name":"Notes","version":"1.0.0","author":{"name":"Examples"},
            "collections":[{"name":"notes","fields":[
                {"name":"body","type":"doc","doc":{"kind":"text"}},
                {"name":"story","type":"doc","doc":{"kind":"rich"}},
                {"name":"locked","type":"doc","doc":{"kind":"text"}},
                {"name":"secret","type":"doc","doc":{"kind":"text"}}
            ],"create":"true","see":"true","delete":"author == me",
            "see_fields":[{"fields":["secret"],"rule":"author == me"}],
            "update":[{"fields":["story","body"],"rule":"true"}]}],
            "pages":[{"route":"/notes","title":"Notes","view":{"c":"table","collection":"notes","label":"Notes"}}]
        });
        let app = install_workspace(
            State(state.clone()),
            Authed(alice.clone()),
            Path("rchat".into()),
            Json(InstallWorkspace { definition }),
        )
        .await
        .unwrap()
        .0;
        let writes = serde_json::from_value(json!({"writes":[{
            "op":"create","collection":"notes",
            "values":{"body":"old","story":"old","locked":"locked","secret":"private"}
        }]}))
        .unwrap();
        let saved = app_write(
            State(state.clone()),
            Authed(alice.clone()),
            Path(app.id),
            Json(writes),
        )
        .await
        .unwrap();
        let id = &saved.records[0].id;
        let path = |key: &str| Path((app.id, id.clone(), key.to_owned()));
        let read = |who: &User, key: &str| {
            doc_state(
                State(state.clone()),
                Authed(who.clone()),
                path(key),
                Query(DocSince { since: None }),
            )
        };
        let save = |who: &User, key: &str, version, base: Option<&str>, draft: &str| {
            doc_edit(
                State(state.clone()),
                Authed(who.clone()),
                path(key),
                Json(AppDocEdit {
                    version,
                    base: base.map(str::to_owned),
                    value: Some(json!(draft)),
                    update: None,
                }),
            )
        };
        for key in ["body", "story"] {
            let a = read(&alice, key).await.unwrap().0;
            let b = read(&bob, key).await.unwrap().0;
            let version = a.version;
            assert_eq!(b.version, version);
            assert!(a.base.is_some() && b.base.is_some());
            let first = save(&alice, key, version, a.base.as_deref(), "first old")
                .await
                .unwrap();
            assert_eq!(first.version, version + 1);
            assert_eq!(
                save(&bob, key, version, None, "old last")
                    .await
                    .err()
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            assert_eq!(
                save(&bob, key, version, a.base.as_deref(), "old last")
                    .await
                    .err()
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            assert_eq!(
                save(&bob, key, version, b.base.as_deref(), "second old")
                    .await
                    .err()
                    .unwrap()
                    .status(),
                StatusCode::CONFLICT
            );
            let merged = save(&bob, key, version, b.base.as_deref(), "old last")
                .await
                .unwrap()
                .0;
            assert_eq!(merged.version, version + 2);
            assert_eq!(merged.value, "first old last");
            assert_ne!(merged.base, b.base);
            let retry = save(
                &bob,
                key,
                merged.version,
                merged.base.as_deref(),
                "first old last",
            )
            .await
            .unwrap()
            .0;
            assert_eq!(retry.version, merged.version);
            assert_eq!(read(&alice, key).await.unwrap().value, merged.value);
        }
        let locked = read(&bob, "locked").await.unwrap().0;
        assert_eq!(
            save(
                &bob,
                "locked",
                locked.version,
                locked.base.as_deref(),
                "new"
            )
            .await
            .err()
            .unwrap()
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            read(&bob, "secret").await.err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let before = read(&bob, "body").await.unwrap().0;
        sqlx::query("DELETE FROM members WHERE username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            save(&bob, "body", before.version, before.base.as_deref(), "new")
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(read(&alice, "body").await.unwrap().value, "first old last");
        temp.done(state).await;
    }
}

#[tokio::test]
async fn structured_edits_reconcile_record_writes_and_never_commit_refused_drafts() {
    use crate::api::access::perms::Perm;
    use crate::api::apps::{InstallWorkspace, app_write, install_workspace};
    use crate::api::test_util::{add_member, each_db_one_connection};
    use crate::db;

    let grid = |a: &str, b: &str| json!({"tabs":[{"name":"Plan","cells":[{"at":"A1","input":a},{"at":"B1","input":b}]}]});
    let deck = |title: &str, body: &str| json!({"slides":[{"title":title,"body":body}]});
    let scene = |x: u64, text: &str| json!({"shapes":[{"kind":"box","x":x,"y":20,"text":text}]});
    for (state, temp) in each_db_one_connection("app_doc_structured").await {
        for (name, mask) in [("alice", Perm::ManageApps as i64), ("bob", 0)] {
            db::NewUser::plain(name).add(&state.db).await;
            add_member(&state.db, "rchat", name, i64::from(mask != 0), mask, 1).await;
        }
        let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
        let bob = db::get_user(&state.db, "bob").await.unwrap().unwrap();
        let definition = json!({
            "format":1,"id":"boards","name":"Boards","version":"1.0.0","author":{"name":"Examples"},
            "collections":[{"name":"items","fields":[
                {"name":"grid","type":"doc","doc":{"kind":"sheet"}},
                {"name":"deck","type":"doc","doc":{"kind":"slides","max_kib":1}},
                {"name":"canvas","type":"doc","doc":{"kind":"scene"}},
                {"name":"hidden","type":"doc","doc":{"kind":"sheet"}}
            ],"create":"true","see":"true","delete":"author == me",
            "see_fields":[{"fields":["hidden"],"rule":"author == me"}],
            "update":[{"fields":"*","rule":"true"}]}],
            "pages":[{"route":"/items","title":"Boards","view":{"c":"table","collection":"items","label":"Boards"}}]
        });
        let app = install_workspace(
            State(state.clone()),
            Authed(alice.clone()),
            Path("rchat".into()),
            Json(InstallWorkspace { definition }),
        )
        .await
        .unwrap()
        .0;
        let write = |op| {
            app_write(
                State(state.clone()),
                Authed(alice.clone()),
                Path(app.id),
                Json(records::WriteRequest { writes: vec![op] }),
            )
        };
        let created = write(records::Write::Create {
            collection: "items".to_owned(), cid: None,
            values: json!({"grid":grid("1","2"),"deck":deck("A","intro"),"canvas":scene(10,"old"),"hidden":grid("3","4")}),
        }).await.unwrap();
        let id = created.records[0].id.clone();
        let path = |key: &str| Path((app.id, id.clone(), key.to_owned()));
        let read = |who: &User, key: &str| {
            doc_state(
                State(state.clone()),
                Authed(who.clone()),
                path(key),
                Query(DocSince { since: None }),
            )
        };
        let save = |key: &str, version: i64, base: &str, value: Value| {
            doc_edit(
                State(state.clone()),
                Authed(bob.clone()),
                path(key),
                Json(AppDocEdit {
                    version,
                    base: Some(base.to_owned()),
                    value: Some(value),
                    update: None,
                }),
            )
        };
        assert_eq!(
            read(&bob, "hidden").await.err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
        let first = read(&bob, "grid").await.unwrap().0;
        let proof = first.base.as_deref().unwrap();
        let raw = AppDocEdit {
            version: first.version,
            base: None,
            value: None,
            update: Some(BASE64.encode([0, 0])),
        };
        assert_eq!(
            doc_edit(
                State(state.clone()),
                Authed(bob.clone()),
                path("grid"),
                Json(raw)
            )
            .await
            .err()
            .unwrap()
            .status(),
            StatusCode::BAD_REQUEST
        );
        let duplicate = json!({"tabs":[{"name":"Plan","cells":[{"at":"A1","input":"1"},{"at":"A1","input":"2"}]}]});
        assert_eq!(
            save("grid", first.version, proof, duplicate)
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            save("deck", first.version, proof, deck("Other", "body"))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        assert_eq!(
            save("hidden", first.version, proof, grid("9", "9"))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(read(&bob, "grid").await.unwrap().version, first.version);

        for (key, remote, local, expected) in [
            ("grid", grid("5", "2"), grid("1", "6"), grid("5", "6")),
            (
                "deck",
                deck("B", "intro"),
                deck("A", "more"),
                deck("B", "more"),
            ),
            (
                "canvas",
                scene(30, "old"),
                scene(10, "new"),
                scene(30, "new"),
            ),
        ] {
            let before = read(&bob, key).await.unwrap().0;
            let foreign = read(&alice, key).await.unwrap().0;
            let version = before.version;
            let token = before.base.as_deref().unwrap();
            let mut bad = BASE64.decode(token).unwrap();
            bad[0] ^= 1;
            let updated = write(records::Write::Update {
                id: id.clone(),
                version,
                values: json!({(key): remote}),
            })
            .await
            .unwrap();
            assert_eq!(updated.records[0].version, version + 1);
            for invalid in [BASE64.encode(bad), foreign.base.unwrap()] {
                assert_eq!(
                    save(key, version, &invalid, local.clone())
                        .await
                        .err()
                        .unwrap()
                        .status(),
                    StatusCode::CONFLICT
                );
            }
            let after = save(key, version, token, local).await.unwrap().0;
            assert_eq!(after.version, version + 2);
            assert_eq!(after.value, expected);
            assert_ne!(after.base, before.base);
            let stored = read(&alice, key).await.unwrap().0;
            assert_eq!(stored.value, expected);
            assert_eq!(stored.state, after.state);
            let doc = Document::load([BASE64.decode(&stored.update).unwrap()]).unwrap();
            assert_eq!(content::value(&doc, false).unwrap(), expected);
        }
        // Both edits fit separately. The combined deck exceeds the declared
        // field size, so the server must retain the first edit only.
        let prior = read(&bob, "deck").await.unwrap().0;
        let large = "z".repeat(700);
        let remote = deck(&large, "more");
        let updated = write(records::Write::Update {
            id: id.clone(),
            version: prior.version,
            values: json!({"deck": remote}),
        })
        .await
        .unwrap();
        assert!(
            save(
                "deck",
                prior.version,
                prior.base.as_deref().unwrap(),
                deck("B", &large)
            )
            .await
            .is_err()
        );
        let kept = read(&alice, "deck").await.unwrap().0;
        assert_eq!(kept.version, updated.records[0].version);
        assert_eq!(kept.value, remote);
        // A previously issued base cannot override either a later edit or
        // a change in the server's storage policy.
        assert_eq!(
            save("grid", first.version, proof, grid("7", "2"))
                .await
                .err()
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        let current = read(&bob, "grid").await.unwrap().0;
        assert_eq!(current.value, grid("5", "6"));
        sqlx::query("UPDATE servers SET seal_forced=1 WHERE name='rchat'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            save(
                "grid",
                current.version,
                current.base.as_deref().unwrap(),
                grid("9", "9")
            )
            .await
            .err()
            .unwrap()
            .status(),
            StatusCode::NOT_FOUND
        );
        temp.done(state).await;
    }
}
