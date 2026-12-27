use super::super::{Config, admin, initialize};
use super::*;
use crate::api::{
    admin::SiteAdmin,
    reauth::Session,
    test_util::{add_member, each_db},
};
use crate::config::Roles;
use crate::db::{self, NewUser};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde_json::json;

const TWO: &str = r#"
[groups.east]
name = "East"
realtime = "own"
require = { region = "eu" }
prefer = { "node.zone" = "north" }
servers = ["one"]
note = "Use \"blue\"\n[settings]"
[groups.west]
name = "West"
servers = ["two"]
"#;

fn parse(input: &str) -> anyhow::Result<File> {
    let file: File = toml::from_str(input)?;
    file.validate()?;
    Ok(file)
}

#[test]
fn file_uses_the_same_validation_as_the_admin_api() {
    for input in [
        "[groups.default]\nname='Shared'",
        "[groups.bad]\nname='Bad'\nunknown=true",
        "[groups.bad]\nname='Bad'\nrealtime='private'",
        "[groups.bad]\nname='Bad'\nrequire={Zone='eu'}",
        "[groups.bad]\nname='Bad'\nprefer={zone='not valid'}",
        "[groups.bad]\nname='Bad'\nstore='missing'",
        "[groups.bad]\nname='Bad'\napps_db='unknown'",
        "[groups.bad]\nname='Bad'\nservers='one'",
        "groupz={}",
    ] {
        assert!(parse(input).is_err(), "{input}")
    }
    let many = (0..=OWN_STREAMS_MAX)
        .map(|n| format!("[groups.g{n}]\nname='G'\nrealtime='own'\n"))
        .collect::<String>();
    assert!(parse(&many).is_err());
    let mut file = parse(TWO).unwrap();
    assert_eq!(file.server_keys().collect::<Vec<_>>(), ["one", "two"]);
    let mut skipped = Vec::new();
    file.check_servers(&mut |section, field, names| {
        assert_eq!(field, "servers");
        names.retain(|s| {
            if s == "one" {
                skipped.push(section.to_owned());
                false
            } else {
                true
            }
        });
    });
    assert_eq!(skipped, ["placement.groups.east"]);
    assert!(
        file.groups["east"]
            .servers
            .as_ref()
            .is_some_and(Vec::is_empty)
    );
    assert_eq!(file.groups["west"].servers.as_ref().unwrap(), &["two"]);
}

async fn apply(state: &AppState, file: &File, commit: bool) -> anyhow::Result<()> {
    let mut tx = db::begin_write(&state.db).await?;
    crate::api::two_factor::requirements::hold_site_admins(&mut tx)
        .await
        .unwrap();
    apply_file(&mut tx, file, state.clock.unix()).await?;
    if commit {
        tx.commit().await?;
        refresh(state).await?;
    } else {
        tx.rollback().await?;
    }
    Ok(())
}

async fn counts(state: &AppState) -> (i64, i64) {
    sqlx::query_as(
        "SELECT COALESCE((SELECT revision FROM placement_revision WHERE singleton=1),0),
                  (SELECT COUNT(*) FROM instance_audit WHERE action LIKE 'placement.%')",
    )
    .fetch_one(&state.db)
    .await
    .unwrap()
}

async fn setup(state: &AppState) {
    sqlx::query(
        "INSERT INTO servers(name,display_name,created_at) VALUES('one','One',1),('two','Two',1)",
    )
    .execute(&state.db)
    .await
    .unwrap();
    let config = Config::parse("region=us", false, Some("only".into())).unwrap();
    initialize(state, &config, Roles::ALL).await.unwrap();
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Export {
    placement: File,
}

async fn export(state: &AppState) -> (File, BTreeSet<String>, String) {
    let mut text = String::new();
    let mut keys = BTreeSet::new();
    export_file(&mut state.db.acquire().await.unwrap(), &mut text, &mut keys)
        .await
        .unwrap();
    let file: Export = toml::from_str(&text).unwrap();
    file.placement.validate().unwrap();
    (file.placement, keys, text)
}

#[tokio::test]
async fn check_rolls_back_apply_and_export_are_idempotent_and_moves_refresh_without_redis() {
    for (state, temp) in each_db("placement_file").await {
        setup(&state).await;
        let file = parse(TWO).unwrap();
        let runtime = state.hub.placement();
        let before = counts(&state).await;
        apply(&state, &file, false).await.unwrap();
        assert_eq!(counts(&state).await, before);
        assert_eq!(runtime.embeds(Some("one")).0, "embeds");
        apply(&state, &file, true).await.unwrap();
        let after = counts(&state).await;
        assert_eq!(after, (before.0 + 1, before.1 + 4));
        assert_eq!(runtime.embeds(Some("one")), ("embeds:east".into(), true));
        assert_eq!(runtime.embeds(Some("two")), ("embeds:west".into(), true));
        assert!(runtime.job(Some("one"), "job"));
        let (restored, keys, text) = export(&state).await;
        assert_eq!(keys, BTreeSet::from(["one".to_owned(), "two".to_owned()]));
        assert_eq!(restored.groups["east"].note, file.groups["east"].note);
        assert_eq!(restored.groups["east"].prefer["node.zone"], "north");
        apply(&state, &restored, true).await.unwrap();
        assert_eq!(counts(&state).await, after);
        assert_eq!(export(&state).await.2, text);

        let duplicate = parse(&TWO.replace("[\"two\"]", "[\"one\"]")).unwrap();
        assert!(apply(&state, &duplicate, true).await.is_err());
        assert_eq!(counts(&state).await, after);
        let swapped = TWO
            .replace("[\"one\"]", "[\"tmp\"]")
            .replace("[\"two\"]", "[\"one\"]")
            .replace("[\"tmp\"]", "[\"two\"]");
        apply(&state, &parse(&swapped).unwrap(), true)
            .await
            .unwrap();
        assert_eq!(counts(&state).await, (after.0 + 1, after.1 + 2));
        assert_eq!(runtime.embeds(Some("one")).0, "embeds:west");
        assert_eq!(runtime.embeds(Some("two")).0, "embeds:east");
        temp.done(state).await;
    }
}

fn locked<T>(result: Result<T, ApiError>) {
    let Err(error) = result else {
        panic!("expected a file lock")
    };
    assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    assert_eq!(error.error(), "Set in the config file");
}

#[tokio::test]
async fn pinned_rules_and_exact_lists_block_admin_mutations_until_released() {
    for (state, temp) in each_db("placement_file_locks").await {
        setup(&state).await;
        NewUser::plain("root").admin(true).add(&state.db).await;
        let created_at = state.clock.unix();
        let token = "placement-user".to_owned();
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'root',$2)")
            .bind(db::secret_key(&token))
            .bind(created_at)
            .execute(&state.db)
            .await
            .unwrap();
        for key in ["one", "two"] {
            add_member(&state.db, key, "root", 1, 0, created_at).await;
        }
        let session = Session {
            user: db::get_user(&state.db, "root").await.unwrap().unwrap(),
            token,
            created_at,
        };
        let op = || admin::Operator {
            admin: SiteAdmin::of(session.user.clone()).unwrap(),
            session: session.clone(),
        };
        let req = || State(state.clone());
        let edit = || Json(serde_json::from_value(json!({"name":"Edited"})).unwrap());
        let target = |key: Option<&str>| {
            Json(admin::PlacementMove {
                group: key.map(str::to_owned),
            })
        };
        let east = || Path("east".to_owned());
        apply(&state, &parse(TWO).unwrap(), true).await.unwrap();
        let Json(entry) = admin::placement_group(req(), op(), east()).await.unwrap();
        assert!(entry.locked && entry.servers_locked);
        assert_eq!(entry.effective_realtime, PlacementRealtime::Shared);
        let before = counts(&state).await;
        locked(admin::patch_placement_group(req(), op(), east(), edit()).await);
        locked(admin::delete_placement_group(req(), op(), east()).await);
        locked(admin::place_server(req(), op(), Path("one".into()), target(None)).await);
        assert_eq!(counts(&state).await, before);

        // Empty list means no members. Omitting the list unpins membership
        // without forgetting the operator's routing policy or existing members.
        let mixed =
            parse("[groups.east]\nname='East'\nservers=[]\n[groups.west]\nname='West'").unwrap();
        apply(&state, &mixed, true).await.unwrap();
        assert_eq!(state.hub.placement().embeds(Some("one")).0, "embeds");
        assert_eq!(state.hub.placement().embeds(Some("two")).0, "embeds:west");
        locked(admin::place_server(req(), op(), Path("two".into()), target(Some("east"))).await);
        let (restored, _, _) = export(&state).await;
        assert!(
            restored.groups["east"]
                .servers
                .as_ref()
                .is_some_and(Vec::is_empty)
        );
        assert!(restored.groups["west"].servers.is_none());
        let _ = admin::place_server(req(), op(), Path("one".into()), target(Some("west")))
            .await
            .unwrap();

        apply(&state, &File::default(), true).await.unwrap();
        let Json(entry) = admin::placement_group(req(), op(), east()).await.unwrap();
        assert!(!entry.locked && !entry.servers_locked);
        assert_eq!(state.hub.placement().embeds(Some("one")).0, "embeds:west");
        let before = counts(&state).await;
        let (released, _, _) = export(&state).await;
        apply(&state, &released, true).await.unwrap();
        assert_eq!(counts(&state).await, before);
        let _ = admin::patch_placement_group(req(), op(), east(), edit())
            .await
            .unwrap();
        let _ = admin::delete_placement_group(req(), op(), east())
            .await
            .unwrap();
        temp.done(state).await;
    }
}

#[tokio::test]
async fn configured_key_is_warned_about_then_resolved_on_a_real_reload() {
    use crate::api::{
        Authed, config_file,
        test_util::{done, temp_state_config},
    };
    let source =
        "version=1\n[placement.groups.big]\nname='Big'\nrequire={pool='big'}\nservers=['future']";
    let (state, path) =
        temp_state_config("placement_reload", &[("RCHAT_CONFIG_TOML", source)]).await;
    initialize(&state, &Config::parse("", false, None).unwrap(), Roles::ALL)
        .await
        .unwrap();
    let status = serde_json::to_value(config_file::view(&state).await.unwrap()).unwrap();
    let warnings = status["warnings"].as_array().unwrap();
    assert!(warnings.iter().filter_map(|w| w.as_str()).any(
        |w| w.contains("[placement.groups.big]") && w.contains("no server with the key future")
    ));

    NewUser::plain("owner")
        .hash("hash")
        .admin(true)
        .add(&state.db)
        .await;
    let user = db::get_user(&state.db, "owner").await.unwrap().unwrap();
    let reload = |check: bool| {
        config_file::admin_config_reload(
            State(state.clone()),
            Authed(user.clone()),
            Json(serde_json::from_value(json!({"check":check})).unwrap()),
        )
    };
    sqlx::query("INSERT INTO servers(name,display_name,created_at) VALUES('future','Server',1),('other','future',1)")
        .execute(&state.db).await.unwrap();
    let before = counts(&state).await;
    let _ = reload(true).await.unwrap();
    assert_eq!(counts(&state).await, before);
    assert_eq!(state.hub.placement().embeds(Some("future")).0, "embeds");
    let _ = reload(false).await.unwrap();
    assert_eq!(state.hub.placement().embeds(Some("future")).0, "embeds:big");
    assert_eq!(state.hub.placement().embeds(Some("other")).0, "embeds");
    let after = counts(&state).await;
    assert_eq!(after, (before.0 + 1, before.1 + 1));
    let _ = reload(false).await.unwrap();
    assert_eq!(counts(&state).await, after);
    done(state, path).await;
}
