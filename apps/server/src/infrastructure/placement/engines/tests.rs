use super::*;
use axum::http::StatusCode;
use sqlx::{AnyConnection, Connection};

const ENGINES: &str = "region=primary:south,other=primary:central,region=primary:north";

#[test]
fn labels_select_pools_but_access_requires_an_exact_persisted_key() {
    let runtime = Runtime::default();
    let initial = runtime.app_engines();
    assert_eq!(initial.labels(), ["primary"]);
    initial.validate(None).unwrap();
    initial.validate(Some("primary")).unwrap();
    initial.require("sql").unwrap();
    assert!(initial.require("sql:north").is_err());

    let config = Config::parse("", false, None)
        .unwrap()
        .with_engines(Some(ENGINES))
        .unwrap();
    runtime.view.write().unwrap().config = Some(config);
    let engines = runtime.app_engines();
    assert_eq!(engines.labels(), ["other", "region"]);
    engines.validate(Some("region")).unwrap();
    for label in ["north", "unknown", "sql:north", "", "a/b", "UPPER"] {
        let error = engines.validate(Some(label)).unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_REQUEST);
    }
    for key in ["sql", "sql:north", "sql:south", "sql:central"] {
        engines.require(key).unwrap();
    }
    for key in ["sql:region", "sql:retired", "remote", "region", ""] {
        let error = engines.require(key).unwrap_err();
        assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    }
    let shorthand = Engines::parse(Some("east=primary, primary:west")).unwrap();
    shorthand.require("sql:east").unwrap();
    shorthand.require("sql:west").unwrap();
    assert_eq!(shorthand.labels(), ["east", "primary"]);
}

#[test]
fn a_file_can_select_a_configured_label_but_cannot_supply_an_engine() {
    use super::super::live::File;

    let input = "[groups.club]\nname='Club'\napps_db='region'";
    let mut file = toml::from_str::<File>(input).unwrap();
    assert!(file.validate().is_err());
    file.engines = Engines::parse(Some(ENGINES)).unwrap();
    file.validate().unwrap();
    assert!(toml::from_str::<File>(&format!("engines='region=primary'\n{input}")).is_err());
    let mut file = toml::from_str::<File>(&input.replace("region", "region=primary")).unwrap();
    file.engines = Engines::parse(Some(ENGINES)).unwrap();
    assert!(file.validate().is_err());
}

#[test]
fn physical_destinations_are_available_only_to_the_pool_opener() {
    for input in [
        "postgres://alice:private@host/db?sslmode=require",
        "local=primary,other=postgresql://alice:private@host/db",
        "sqlite:/private/data.db",
        "/private/data.db",
    ] {
        let engines = Engines::parse(Some(input)).unwrap();
        let mut external = engines.external();
        let (key, url) = external.next().unwrap();
        assert!(external.next().is_none());
        engines.require(key).unwrap();
        assert!(url.contains("private"));
        assert!(!key.contains("private"));
        assert!(!format!("{engines:?}").contains("private"));
    }
}

#[test]
fn unsupported_or_ambiguous_destinations_are_rejected_without_echoing_secrets() {
    for input in [
        "postgres://alice:private@host/db?sslmode=require&sslmode=disable",
        "local=primary,other=postgresql://alice:private@host/db#fragment",
        "sqlite:/private/data.db?mode=invalid",
        "INVALID=/private/data.db",
        "region=primary:../private",
        "=primary",
        "region=primary:",
        "region=primary:same,other=primary:same",
        "region=primary,primary:region",
        "primary,",
        "",
    ] {
        let message = Engines::parse(Some(input)).unwrap_err().to_string();
        assert!(message.contains("APPS_DATABASE_URL"));
        assert!(!message.contains("private"));
    }
    let list = (0..=MAX_ENGINES)
        .map(|n| format!("primary:e{n}"))
        .collect::<Vec<_>>();
    Engines::parse(Some(&list[..MAX_ENGINES].join(","))).unwrap();
    assert!(Engines::parse(Some(&list.join(","))).is_err());
}

async fn database() -> AnyConnection {
    sqlx::any::install_default_drivers();
    let mut conn = AnyConnection::connect("sqlite::memory:").await.unwrap();
    for ddl in [
        "PRAGMA foreign_keys=ON;
         CREATE TABLE servers(name TEXT PRIMARY KEY);
         CREATE TABLE dms(id INTEGER PRIMARY KEY);
         INSERT INTO servers VALUES ('club'),('loose');
         INSERT INTO dms VALUES (1);",
        include_str!("../schema.sql"),
        include_str!("../../../api/apps/schema.sql"),
        "INSERT INTO placement_groups(key,name,realtime,required_tags,preferred_tags,store,apps_db,note,stream_start)
         VALUES ('one','One','shared','','','archive','region','','0-0'),
                ('two','Two','shared','','',NULL,'other','','0-0');
         INSERT INTO placement_servers(server,group_key) VALUES ('club','one');",
    ] {
        let ddl = ddl
            .replace("{ID}", "INTEGER PRIMARY KEY AUTOINCREMENT")
            .replace("{INT}", "INTEGER");
        for statement in ddl.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            sqlx::query(sqlx::AssertSqlSafe(statement.to_owned()))
                .execute(&mut conn)
                .await
                .unwrap();
        }
    }
    conn
}

async fn install(
    tx: &mut Transaction<'_, Any>,
    engines: &Engines,
    server: Option<&str>,
    key: &str,
) -> Allocation {
    let route = engines.allocate(tx, server).await.unwrap();
    sqlx::query(
        "INSERT INTO installed_apps(server,dm,app_key,engine,store,definition,created_at)
         VALUES ($1,$2,$3,$4,$5,'{}',1)",
    )
    .bind(server)
    .bind(server.is_none().then_some(1_i64))
    .bind(key)
    .bind(&route.engine)
    .bind(route.store.as_deref())
    .execute(&mut **tx)
    .await
    .unwrap();
    route
}

#[tokio::test]
async fn balance_under_the_install_lock_and_keep_both_destinations_across_moves() {
    let engines = Engines::parse(Some(ENGINES)).unwrap();
    let mut conn = database().await;
    let mut tx = conn.begin().await.unwrap();
    let club = Some("club");
    let first = install(&mut tx, &engines, club, "first").await;
    assert_eq!(first.engine, "sql:north");
    assert_eq!(first.store.as_deref(), Some("archive"));
    sqlx::query("UPDATE installed_apps SET state='removed',removed_until=99")
        .execute(&mut *tx)
        .await
        .unwrap();
    let second = install(&mut tx, &engines, club, "second").await;
    assert_eq!(second.engine, "sql:south");
    let dm = install(&mut tx, &engines, None, "dm").await;
    assert_eq!(dm.engine, "sql:central");
    assert_eq!(dm.store, None);
    tx.commit().await.unwrap();

    let mut tx = conn.begin().await.unwrap();
    sqlx::query("UPDATE placement_servers SET group_key='two' WHERE server='club'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(install(&mut tx, &engines, club, "third").await, dm);
    let loose = install(&mut tx, &engines, Some("loose"), "loose").await;
    assert_eq!(loose.engine, "sql:north");
    assert_eq!(loose.store, None);
    let saved: (String, Option<String>) =
        sqlx::query_as("SELECT engine,store FROM installed_apps WHERE app_key='first'")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(saved.0, first.engine);
    assert_eq!(saved.1, first.store);
    tx.rollback().await.unwrap();

    let mut tx = conn.begin().await.unwrap();
    assert_eq!(engines.allocate(&mut tx, None).await.unwrap(), dm);
    assert_eq!(engines.allocate(&mut tx, club).await.unwrap(), first);
}

#[tokio::test]
async fn an_unknown_group_label_never_falls_back_to_the_default() {
    let mut conn = database().await;
    let mut tx = conn.begin().await.unwrap();
    let engines = Engines::default();
    let error = engines.allocate(&mut tx, Some("club")).await.unwrap_err();
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert!(!error.error().contains("region"));
    let default = Allocation {
        engine: "sql".into(),
        store: None,
    };
    assert_eq!(engines.allocate(&mut tx, None).await.unwrap(), default);
    sqlx::query("DELETE FROM placement_groups WHERE key='one'")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(
        engines.allocate(&mut tx, Some("club")).await.unwrap(),
        default
    );
}
