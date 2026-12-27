use super::*;
use crate::api::{
    access::perms::Perm,
    apps::{
        InstallWorkspace, app_write, install_workspace,
        migration::{AppMigrationRequest, app_migration},
        rules, update_workspace,
    },
    test_util::{add_member, each_db_one_connection},
};
use crate::db;
use serde_json::json;

pub(super) fn source() -> Value {
    json!({
        "format":1,"id":"classroom","version":"1.0.0","name":"Classroom","author":{"name":"Examples"},
        "links":[{"name":"registrar","sends":[{"collection":"work","fields":["grade","memo","private","extra"]}],"accepts":[]}],
        "collections":[{
            "name":"work","fields":[
                {"name":"grade","type":"text","required":true},
                {"name":"returned","type":"bool"},
                {"name":"memo","type":"text"},
                {"name":"private","type":"text","default":"invisible to writer"},
                {"name":"extra","type":"text"}
            ],
            "see":"author == me || (me.link(\"registrar\") && returned)",
            "create":"me.member","delete":"author == me","update":[{"fields":"*","rule":"author == me"}],
            "see_fields":[{"fields":["memo"],"rule":"me.member"},{"fields":["private"],"rule":"me.link(\"registrar\")"}],
            "emits":[{"link":"registrar","on":["create","update"]}]
        }],
        "pages":[{"route":"/work","title":"Work","view":{"c":"table","collection":"work"}}]
    })
}

pub(super) fn target() -> Value {
    json!({
        "format":1,"id":"office","version":"1.0.0","name":"Registrar","author":{"name":"Examples"},
        "roles":[{"name":"Reader","bind":"everyone"}],
        "links":[{"name":"registrar","sends":[],"accepts":[{"collection":"work","fields":["grade","memo","private","returned"],"into":"grades"}]}],
        "collections":[{
            "name":"grades","fields":[
                {"name":"grade","type":"text","required":true},
                {"name":"returned","type":"bool"},
                {"name":"memo","type":"text"},
                {"name":"private","type":"text"}
            ],
            "see":"me.owner",
            "create":"me.link(\"registrar\") && !me.member && !me.owner && !me.admin && !me.role(\"Reader\") && grade != \"refuse\"",
            "delete":"false","update":[]
        }],
        "pages":[{"route":"/grades","title":"Grades","view":{"c":"table","collection":"grades"}}]
    })
}

#[test]
fn contract_checks_both_ceilings_and_only_declared_events() {
    let from = App {
        definition: source(),
        ..Default::default()
    };
    let to = App {
        definition: target(),
        ..Default::default()
    };
    rules::validate(&from.definition).unwrap();
    rules::validate(&to.definition).unwrap();
    let routes = contract::routes(&from, &to, "registrar");
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0].fields, ["grade", "memo", "private"]);
    assert!(contract::routes(&to, &from, "registrar").is_empty());
    let mut absent = from;
    absent.definition["collections"][0]["emits"] = json!([]);
    assert!(contract::routes(&absent, &to, "registrar").is_empty());
    for fields in [
        json!([]),
        json!(["grade", "grade"]),
        json!(["author"]),
        json!(["id"]),
        json!(["*"]),
    ] {
        let mut def = source();
        def["links"][0]["sends"][0]["fields"] = fields;
        assert!(validate(&def).is_err());
    }
    for emit in [
        json!({"on":["update"],"link":"absent"}),
        json!({"on":["delete"],"link":"registrar"}),
        json!({"on":["create"],"link":"registrar","action":"other"}),
    ] {
        let mut def = source();
        def["collections"][0]["emits"] = json!([emit]);
        assert!(validate(&def).is_err());
    }
    let mut def = source();
    def["collections"][0]["fields"][0]["type"] = json!("user");
    assert!(validate(&def).is_err());
    assert!(
        serde_json::from_value::<AppLinkOffer>(
            json!({"name":"registrar","peer":9,"host":"elsewhere"})
        )
        .is_err()
    );
}

async fn toggle(state: &AppState, enabled: bool) {
    sqlx::query("INSERT INTO settings(key,value) VALUES('app_links',$1) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(if enabled { "1" } else { "0" }).execute(&state.db).await.unwrap();
    Settings::forget(&state.db);
}

pub(super) async fn member(state: &AppState, server: &str, name: &str) -> User {
    db::NewUser::plain(name).add(&state.db).await;
    add_member(&state.db, server, name, 1, Perm::ManageApps as i64, 1).await;
    db::get_user(&state.db, name).await.unwrap().unwrap()
}

pub(super) async fn install(
    state: &AppState,
    server: &str,
    name: &str,
    definition: Value,
) -> (User, i64) {
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES($1,$1,$2,1)")
        .bind(server)
        .bind(name)
        .execute(&state.db)
        .await
        .unwrap();
    let owner = member(state, server, name).await;
    let app = install_workspace(
        State(state.clone()),
        Authed(owner.clone()),
        Path(server.into()),
        Json(InstallWorkspace { definition }),
    )
    .await
    .unwrap();
    (owner, app.id)
}

async fn offer(state: &AppState, user: &User, id: i64, peer: i64) -> Result<(), ApiError> {
    let _ = app_link_offer(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Json(AppLinkOffer {
            name: "registrar".into(),
            peer,
        }),
    )
    .await?;
    Ok(())
}

pub(super) async fn list(
    state: &AppState,
    user: &User,
    id: i64,
    record: Option<&str>,
) -> Result<AppLinks, ApiError> {
    Ok(app_links(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Query(AppLinksQuery {
            record: record.map(str::to_owned),
        }),
    )
    .await?
    .0)
}

async fn review(state: &AppState, user: &User, id: i64) -> AppLink {
    let mut result = list(state, user, id, None).await.unwrap();
    assert!(result.owner && !result.remote);
    result.links.pop().unwrap()
}

async fn decide(
    state: &AppState,
    user: &User,
    id: i64,
    link: &AppLink,
    decision: &str,
) -> Result<(), ApiError> {
    let _ = app_link_decide(
        State(state.clone()),
        Authed(user.clone()),
        Path((id, link.id)),
        Json(AppLinkDecision {
            decision: decision.into(),
            revision: link.revision,
            peer_revision: link.peer_revision,
            generation: link.generation,
        }),
    )
    .await?;
    Ok(())
}

pub(super) async fn create(
    state: &AppState,
    user: &User,
    id: i64,
    grade: &str,
    returned: bool,
) -> Result<String, ApiError> {
    let writes = json!({"writes":[{"op":"create","collection":"work",
        "values":{"grade":grade,"returned":returned,"memo":"hidden from link","extra":"not accepted"}}]});
    let saved = app_write(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Json(serde_json::from_value(writes).unwrap()),
    )
    .await?;
    Ok(saved.records[0].id.clone())
}

pub(super) async fn count(state: &AppState, id: i64) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM app_records WHERE app=$1")
        .bind(id)
        .fetch_one(&state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn two_owners_must_review_the_current_revisions_and_only_visible_fields_cross() {
    for (state, temp) in each_db_one_connection("apps_link_owners").await {
        toggle(&state, true).await;
        let (alice, a) = install(&state, "courses", "alice", source()).await;
        let (bob, b) = install(&state, "registry", "bob", target()).await;
        let writer = member(&state, "courses", "writer").await;
        assert!(offer(&state, &writer, a, b).await.is_err());
        assert!(list(&state, &bob, a, None).await.is_err());
        offer(&state, &alice, a, b).await.unwrap();
        let pending = review(&state, &alice, a).await;
        assert_eq!(pending.state, "offered");
        assert!(pending.server.is_empty() && pending.sends.is_empty());
        assert!(list(&state, &bob, b, None).await.unwrap().links.is_empty());
        offer(&state, &bob, b, a).await.unwrap();
        create(&state, &writer, a, "first", true).await.unwrap();
        let left = review(&state, &alice, a).await;
        let right = review(&state, &bob, b).await;
        assert_eq!(left.sends[0].records, Some(1));
        assert_eq!(right.receives[0].members, Some(1));
        assert!(decide(&state, &writer, a, &left, "approve").await.is_err());
        decide(&state, &alice, a, &left, "approve").await.unwrap();
        create(&state, &writer, a, "second", true).await.unwrap();
        assert_eq!(count(&state, b).await, 0);
        decide(&state, &bob, b, &right, "approve").await.unwrap();
        assert_eq!(review(&state, &alice, a).await.state, "active");
        create(&state, &writer, a, "draft", false).await.unwrap();
        assert_eq!(count(&state, b).await, 0);
        let sent = create(&state, &writer, a, "sent", true).await.unwrap();
        let row: (String, String) =
            sqlx::query_as("SELECT author,data FROM app_records WHERE app=$1")
                .bind(b)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(row.0, "link:registrar");
        assert_eq!(
            serde_json::from_str::<Value>(&row.1).unwrap(),
            json!({"grade":"sent"})
        );
        assert!(list(&state, &alice, a, Some(&sent)).await.is_err());
        let labels = list(&state, &writer, a, Some(&sent))
            .await
            .unwrap()
            .shared_with;
        assert_eq!(labels, ["Registrar on registry"]);
        let before = count(&state, a).await;
        assert!(create(&state, &writer, a, "refuse", true).await.is_err());
        assert_eq!(count(&state, a).await, before);
        toggle(&state, false).await;
        assert!(list(&state, &alice, a, None).await.is_err());
        assert!(decide(&state, &alice, a, &left, "end").await.is_err());
        create(&state, &writer, a, "off", true).await.unwrap();
        toggle(&state, true).await;
        assert_eq!(count(&state, b).await, 1);

        let mut opened = target();
        opened["version"] = json!("1.1.0");
        opened["collections"][0]["see"] = json!("true");
        let Json(preview) = app_migration(
            State(state.clone()),
            Authed(bob.clone()),
            Path(b),
            Json(AppMigrationRequest {
                revision: 1,
                definition: opened.clone(),
            }),
        )
        .await
        .unwrap();
        let confirmation = preview
            .confirmation
            .expect("widening a linked read rule requires a review");
        let _ = update_workspace(
            State(state.clone()),
            Authed(bob.clone()),
            Path(b),
            Json(
                serde_json::from_value(
                    json!({"revision":1,"definition":opened,"confirmation":confirmation}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert!(decide(&state, &alice, a, &left, "approve").await.is_err());
        let next = review(&state, &alice, a).await;
        assert_eq!(next.state, "paused");
        assert_eq!(next.sends[0].readers, "true");
        assert!(!next.approved && !next.peer_approved);
        create(&state, &writer, a, "held", true).await.unwrap();
        assert_eq!(count(&state, b).await, 1);
        decide(&state, &alice, a, &next, "approve").await.unwrap();
        let consent = review(&state, &bob, b).await;
        decide(&state, &bob, b, &consent, "approve").await.unwrap();
        create(&state, &writer, a, "resumed", true).await.unwrap();
        assert_eq!(count(&state, b).await, 2);
        decide(&state, &bob, b, &consent, "pause").await.unwrap();
        assert!(decide(&state, &alice, a, &next, "approve").await.is_err());
        let paused = review(&state, &alice, a).await;
        assert!(!paused.approved && !paused.peer_approved);
        decide(&state, &alice, a, &paused, "end").await.unwrap();
        create(&state, &writer, a, "ended", true).await.unwrap();
        assert_eq!(count(&state, b).await, 2);
        assert_eq!(
            list(&state, &writer, a, Some(&sent))
                .await
                .unwrap()
                .shared_with,
            labels
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn public_rules_and_inert_mentions_do_not_admit_a_link() {
    for (state, temp) in each_db_one_connection("apps_link_public").await {
        toggle(&state, true).await;
        let mut def = source();
        def["collections"][0]["see"] = json!("true || me.link(\"registrar\")");
        let (alice, a) = install(&state, "courses", "alice", def).await;
        let (bob, b) = install(&state, "registry", "bob", target()).await;
        offer(&state, &alice, a, b).await.unwrap();
        offer(&state, &bob, b, a).await.unwrap();
        let left = review(&state, &alice, a).await;
        let right = review(&state, &bob, b).await;
        decide(&state, &alice, a, &left, "approve").await.unwrap();
        decide(&state, &bob, b, &right, "approve").await.unwrap();
        let id = create(&state, &alice, a, "unshared", true).await.unwrap();
        assert_eq!(review(&state, &alice, a).await.sends[0].records, Some(0));
        assert!(
            list(&state, &alice, a, Some(&id))
                .await
                .unwrap()
                .shared_with
                .is_empty()
        );
        assert_eq!(count(&state, b).await, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn sends_recheck_the_peer_owner_storage_and_placement_under_lock() {
    for (state, temp) in each_db_one_connection("apps_link_place").await {
        toggle(&state, true).await;
        let (alice, a) = install(&state, "courses", "alice", source()).await;
        let (bob, b) = install(&state, "registry", "bob", target()).await;
        offer(&state, &alice, a, b).await.unwrap();
        offer(&state, &bob, b, a).await.unwrap();
        let left = review(&state, &alice, a).await;
        let right = review(&state, &bob, b).await;
        decide(&state, &alice, a, &left, "approve").await.unwrap();
        decide(&state, &bob, b, &right, "approve").await.unwrap();
        sqlx::query("UPDATE servers SET seal_forced=1 WHERE name='registry'")
            .execute(&state.db)
            .await
            .unwrap();
        create(&state, &alice, a, "sealed", true).await.unwrap();
        sqlx::query("UPDATE servers SET seal_forced=0 WHERE name='registry'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE members SET gate=2 WHERE server='registry' AND username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        create(&state, &alice, a, "held", true).await.unwrap();
        sqlx::query("UPDATE members SET gate=0 WHERE server='registry' AND username='bob'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE installed_apps SET store='absent' WHERE id=$1")
            .bind(b)
            .execute(&state.db)
            .await
            .unwrap();
        let before = count(&state, a).await;
        let error = create(&state, &alice, a, "unavailable", true)
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(count(&state, a).await, before);
        assert_eq!(count(&state, b).await, 0);
        // Withdrawal touches only the source. It must work even in an outage.
        decide(&state, &alice, a, &left, "end").await.unwrap();
        assert!(
            list(&state, &alice, a, None)
                .await
                .unwrap()
                .links
                .is_empty()
        );
        temp.done(state).await;
    }
}
