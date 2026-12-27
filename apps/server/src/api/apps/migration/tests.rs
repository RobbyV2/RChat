use super::*;
use serde_json::json;
use sqlx::Connection;

fn app() -> App {
    App {
        id: 1,
        revision: 7,
        state: "on".into(),
        definition: json!({
            "format":1, "id":"notes", "version":"1.0.0", "name":"Notes",
            "author":{"name":"Examples"}, "pages":[],
            "privileges":[{"name":"review"}],
            "collections":[{
                "name":"notes", "see":"author == me", "create":"true", "delete":"author == me",
                "update":[{"fields":"*", "rule":"author == me"}],
                "fields":[
                    {"name":"title","type":"text","max":64,"required":true},
                    {"name":"published","type":"bool","default":false},
                    {"name":"state","type":"choice","choices":["first","second"]},
                    {"name":"meta","type":"object","fields":[{"name":"size","type":"number","max":10}]}
                ],
                "indexes":[{"name":"by_title","keys":["-title"]}]
            }]
        }),
        ..Default::default()
    }
}

fn manager() -> Actor {
    Actor {
        name: "private-manager".into(),
        manager: true,
        now: 1_800_000_000_000,
        pepper: b"migration-tests-only".to_vec(),
        ..Default::default()
    }
}

fn next(app: &App) -> Value {
    let mut definition = app.definition.clone();
    definition["version"] = json!("1.1.0");
    definition
}

async fn db() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for sql in [
        "CREATE TABLE installed_apps(id INTEGER PRIMARY KEY)",
        "INSERT INTO installed_apps VALUES (1),(2)",
    ] {
        sqlx::query(sql).execute(&mut conn).await.unwrap();
    }
    for part in include_str!("../records.sql")
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sqlx::query(sqlx::AssertSqlSafe(part.replace("{INT}", "INTEGER")))
            .execute(&mut conn)
            .await
            .unwrap();
    }
    conn
}

async fn review(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    revision: i64,
    definition: Value,
) -> Result<AppMigrationPreview, ApiError> {
    let settings = Settings {
        profanity_filter: false,
        ..Settings::DENY
    };
    preview(
        conn,
        app,
        actor,
        &settings,
        AppMigrationRequest {
            revision,
            definition,
        },
    )
    .await
}

#[tokio::test]
async fn defaults_are_counted_once_from_manager_totals_without_opening_records() {
    let mut conn = db().await;
    // No record bodies or member rows are available to the preview.
    sqlx::query("INSERT INTO app_record_usage VALUES(1,'notes',340,1000),(2,'notes',50,1000)")
        .execute(&mut conn)
        .await
        .unwrap();
    let app = app();
    let mut new = next(&app);
    let coll = &mut new["collections"][0];
    coll["fields"].as_array_mut().unwrap().extend([
        json!({"name":"tag","type":"text","default":"private-default","required":true}),
        json!({"name":"flag","type":"bool","default":false}),
    ]);
    coll["indexes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"by_state","keys":["state"]}));
    new["collections"].as_array_mut().unwrap().push(json!({
        "name":"inbox","create":"true","see":"true","delete":"false","update":[],
        "fields":[{"name":"flag","type":"bool","default":true}],
        "indexes":[{"name":"by_flag","keys":["flag"]}]
    }));
    let result = review(&mut conn, &app, &manager(), 7, new.clone())
        .await
        .unwrap();
    assert_eq!(result.default_records, 340);
    assert_eq!(result.new_indexes, 2);
    assert!(
        result
            .changes
            .contains(&"collections.notes.fields.flag.default".into())
    );
    assert!(result.changes.windows(2).all(|a| a[0] < a[1]));
    assert!(result.risks.is_empty() && result.confirmation.is_none());
    assert!(!serde_json::to_string(&result).unwrap().contains("private-"));
    check_approval(&app, &manager(), &new, None).unwrap();
}

#[tokio::test]
async fn access_and_revision_are_checked_before_the_definition() {
    let mut conn = db().await;
    let mut app = app();
    let member = Actor {
        manager: false,
        ..manager()
    };
    let err = review(&mut conn, &app, &member, 99, Value::Null)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    assert!(err.reason().is_none());
    let err = review(&mut conn, &app, &manager(), 99, Value::Null)
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::CONFLICT);
    app.state = "removed".into();
    let err = review(&mut conn, &app, &manager(), 7, next(&app))
        .await
        .unwrap_err();
    assert_eq!(err.status(), StatusCode::NOT_FOUND);
    app.state = "paused".into();
    app.dm = Some(3);
    let err = review(&mut conn, &app, &manager(), 7, next(&app))
        .await
        .unwrap_err();
    assert_eq!(
        err.status(),
        StatusCode::BAD_REQUEST,
        "DMs cannot declare privileges"
    );
}

#[tokio::test]
async fn approval_is_bound_to_the_manager_installation_revision_and_exact_definition() {
    let mut conn = db().await;
    let app = app();
    let actor = manager();
    let mut new = next(&app);
    new["collections"][0]["see"] = json!("author == me || title == \"private-literal\"");
    new["collections"][0]["update"]
        .as_array_mut()
        .unwrap()
        .push(json!({"fields":["title"],"rule":"me.admin"}));
    let result = review(&mut conn, &app, &actor, 7, new.clone())
        .await
        .unwrap();
    assert_eq!(
        result.risks,
        ["collections.notes.see", "collections.notes.update.title"]
    );
    assert!(!serde_json::to_string(&result).unwrap().contains("private-"));
    let token = result.confirmation.as_deref();
    check_approval(&app, &actor, &new, token).unwrap();
    assert!(check_approval(&app, &actor, &new, None).is_err());
    let other = Actor {
        name: "different".into(),
        ..manager()
    };
    assert!(check_approval(&app, &other, &new, token).is_err());
    let expired = Actor {
        now: actor.now + VALID_MS,
        ..manager()
    };
    assert!(check_approval(&app, &expired, &new, token).is_err());
    let mut changed = new.clone();
    changed["description"] = json!("A different proposal");
    assert!(check_approval(&app, &actor, &changed, token).is_err());
    let mut other = self::app();
    other.id += 1;
    assert!(check_approval(&other, &actor, &new, token).is_err());
    other.id = app.id;
    other.revision += 1;
    assert!(check_approval(&other, &actor, &new, token).is_err());
}

#[tokio::test]
async fn unique_index_requires_visible_keys_and_an_empty_collection_even_after_preview() {
    let mut conn = db().await;
    let mut app = app();
    let index = json!({"name":"unique_title","keys":["-title"],"unique":true});
    let mut new = next(&app);
    new["collections"][0]["indexes"]
        .as_array_mut()
        .unwrap()
        .push(index);
    assert!(rules::upgrade(&app.definition, &new).is_err());
    for def in [&mut app.definition, &mut new] {
        def["collections"][0]["see"] = json!("true");
        def["collections"][0]["see_fields"] = json!([{"fields":["title"],"rule":"author == me"}]);
    }
    assert!(rules::upgrade(&app.definition, &new).is_err());
    app.definition["collections"][0]["see_fields"] = json!([]);
    new["collections"][0]["see_fields"] = json!([]);
    let result = review(&mut conn, &app, &manager(), 7, new.clone())
        .await
        .unwrap();
    assert_eq!(result.new_indexes, 1);
    sqlx::query("INSERT INTO app_records VALUES(1,'private-id','notes','private-user',1,1,1,'private-data')")
        .execute(&mut conn).await.unwrap();
    let err = check_data(&mut conn, &app, &new).await.unwrap_err();
    assert_eq!(err.status(), StatusCode::BAD_REQUEST);
    assert!(!err.error().contains("private-"));
    assert!(review(&mut conn, &app, &manager(), 7, new).await.is_err());
}

#[test]
fn existing_schema_and_index_meaning_survive_upgrade() {
    let app = app();
    for (pointer, value) in [
        ("/collections", json!([])),
        ("/collections/0/fields", json!([])),
        ("/collections/0/fields/0/type", json!("markdown")),
        ("/collections/0/fields/0/max", json!(50)),
        ("/collections/0/fields/1/default", json!(true)),
        ("/collections/0/fields/2/choices", json!(["first"])),
        ("/collections/0/fields/3/fields/0/max", json!(5)),
        ("/collections/0/indexes", json!([])),
        ("/collections/0/indexes/0/keys", json!(["title"])),
        ("/privileges", json!([])),
    ] {
        let mut def = next(&app);
        *def.pointer_mut(pointer).unwrap() = value;
        assert!(rules::upgrade(&app.definition, &def).is_err(), "{pointer}");
    }
    let mut changed = next(&app);
    changed["collections"][0]["indexes"][0]["unique"] = json!(true);
    assert!(rules::upgrade(&app.definition, &changed).is_err());
}

#[test]
fn review_compares_conjunctions_without_mistaking_literals_or_disjunctions_for_guards() {
    for (old, new, expected) in [
        ("me.admin", " (me.admin) # || true", None),
        ("me.admin", "published && (me.admin)", Some(false)),
        ("me.admin", "me.admin && published || me.owner", Some(true)),
        (
            "me.admin || me.owner",
            "(me.admin || me.owner) && published",
            Some(false),
        ),
        ("me.admin", "title == \"me.admin && ready\"", Some(true)),
        ("title == \"x#y\"", "title == \"x#z\"", Some(true)),
        ("me.admin && published", "me.admin", Some(true)),
        ("author == me", "false", Some(false)),
    ] {
        assert_eq!(policy::compare(old, new), expected, "{old} -> {new}");
    }
}

#[tokio::test]
async fn cosmetic_edits_restrictions_and_explicit_retirement_keep_data_and_need_no_token() {
    let mut conn = db().await;
    let app = app();
    let mut new = next(&app);
    new["description"] = json!("Edited description");
    new["collections"][0]["label"] = json!("Renamed list");
    new["collections"][0]["see"] = json!("published && (author == me)");
    new["collections"][0]["update"][0]["rule"] = json!("author == me && published");
    new["collections"][0]["fields"][2]["retired"] = json!(true);
    new["collections"][0]["indexes"][0]["retired"] = json!(true);
    let result = review(&mut conn, &app, &manager(), 7, new.clone())
        .await
        .unwrap();
    assert!(result.risks.is_empty() && result.confirmation.is_none());
    assert!(
        result
            .changes
            .contains(&"collections.notes.see".to_string())
    );
    check_approval(&app, &manager(), &new, None).unwrap();
    new["collections"][0]["retired"] = json!("yes");
    assert!(review(&mut conn, &app, &manager(), 7, new).await.is_err());
}

#[test]
fn risky_sites_are_listed_without_copying_source_code_or_rule_literals() {
    let mut before = app().definition;
    before["roles"] = json!([{"name":"Reader","bind":"owner"}]);
    before["actions"] = json!([
        {"name":"run","args":[{"name":"x","type":"text","label":"old"}],"rule":"me.admin","code":{"src":"private-old"}},
        {"name":"sync","on":["create"],"rule":"true"}
    ]);
    before["signals"] = json!([{"name":"alert","send":"true","receive":"me.admin"}]);
    before["links"] = json!([{"name":"course","accepts":[{"into":"notes"}]}]);
    let mut after = before.clone();
    after["actions"][0]["args"][0]["label"] = json!("new");
    after["actions"][0]["rule"] = json!("me.admin && me.owner");
    assert!(diff::between(&before, &after).risks.is_empty());

    after["actions"][0]["code"]["src"] = json!("private-code");
    after["actions"][1]["rule"] = json!("me.admin");
    after["collections"][0]["see"] = json!("true");
    after["collections"][0]["thread"] = json!({"reply":"true"});
    after["collections"][0]["emits"] = json!([{"action":"run","on":["update"]}]);
    after["roles"][0]["bind"] = json!("everyone");
    after["signals"][0]["receive"] = json!("true");
    after["requires"] =
        json!({"plugin":{"id":"plugin","version":"1.x","reason":"private-details"}});
    let diff = diff::between(&before, &after);
    for path in [
        "actions.run.code",
        "actions.sync.rule",
        "collections.notes.see",
        "collections.notes.thread.reply",
        "collections.notes.emits",
        "roles.Reader.bind",
        "signals.alert.receive",
        "links.course.accepts.notes.see",
        "requires.plugin",
    ] {
        assert!(diff.risks.contains(path), "{path}");
    }
    assert!(diff.risks.is_subset(&diff.changes));
    assert!(diff.changes.iter().all(|path| !path.contains("private-")));
}

#[test]
fn an_existing_unique_constraint_cannot_be_hidden_in_a_later_step() {
    let mut before = app().definition["collections"][0].clone();
    before["see"] = json!("true");
    before["indexes"][0]["unique"] = json!(true);
    let mut hidden = before.clone();
    hidden["see"] = json!("author == me");
    assert!(check_indexes(&before, &hidden).is_err());
    hidden["see"] = json!("true");
    hidden["see_fields"] = json!([{"fields":["title"],"rule":"me.admin"}]);
    assert!(check_indexes(&before, &hidden).is_err());
}
