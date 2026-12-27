mod opened;

use std::sync::Arc;

use opened::Opened;
pub(crate) use opened::count_session_lookup;
pub(crate) use opened::pool_key;
#[cfg(test)]
pub(crate) use opened::session_lookups;
#[cfg(test)]
pub(crate) use opened::set_fts;
pub(super) use opened::{ReplicaBinding, cache_pepper, cached_pepper};
pub use opened::{close, has_fts};
use std::time::Duration;

use sqlx::any::{AnyPoolOptions, install_default_drivers};
use sqlx::{AnyConnection, AnyPool, Row};

use super::migrate::{ConfigChange, ConfigStart, init_schema};
use super::schema::{probe_fts, sqlite_search_index};
use super::secrets::pepper_with;
use crate::api::controls::{Control, ControlSeeds};
use crate::crypt::ring::Ring;
use crate::crypt::secrets::Supplied;
use crate::limits::Limits;

pub type Db = AnyPool;

const SCHEMA_LOCK: i64 = 0x7263_6861_7400;

/// How bookkeeping writes commit on Postgres (`DATABASE_LIGHT_COMMITS`): `Async` returns
/// before the commit reaches the disk, so a crash can lose the last fraction of a second of
/// them; `Sync` waits like every other write. SQLite ignores it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LightCommits {
    #[default]
    Async,
    Sync,
}

impl LightCommits {
    /// The value of `DATABASE_LIGHT_COMMITS`: `async` when unset or blank.
    pub fn parse(raw: Option<&str>) -> anyhow::Result<LightCommits> {
        let raw = raw.map(str::trim).filter(|v| !v.is_empty());
        match raw.map(str::to_ascii_lowercase).as_deref() {
            None | Some("async") => Ok(LightCommits::Async),
            Some("sync") => Ok(LightCommits::Sync),
            Some(_) => anyhow::bail!(
                "DATABASE_LIGHT_COMMITS: expected async or sync, got {}",
                raw.unwrap_or_default()
            ),
        }
    }
}

/// Marks the transaction `tx` of `db` as bookkeeping that is worth nothing after a crash (a
/// read mark, a last-used time, a login attempt count): on Postgres its commit does not wait
/// for the disk, unless `DATABASE_LIGHT_COMMITS=sync`. Never for messages, moderation,
/// accounts, settings or anything audited.
pub(in crate::db) async fn light(db: &Db, tx: &mut AnyConnection) -> sqlx::Result<()> {
    let sync = Opened::get(db).is_some_and(|s| s.light == LightCommits::Sync);
    if is_sqlite(db) || sync {
        return Ok(());
    }
    sqlx::query("SET LOCAL synchronous_commit = off")
        .execute(&mut *tx)
        .await
        .map(|_| ())
}

pub(super) fn light_mode(db: &Db) -> &'static str {
    if Opened::get(db).is_some_and(|s| s.light == LightCommits::Sync) {
        "sync"
    } else {
        "async"
    }
}

/// What `open_with` reads from the configuration: the limits, `PASSWORD_PEPPER` and the
/// controls the env sets and pins. `controls` is `Some` only for a server start, which brings
/// the stored controls in line with its env. `None` (the default, for tools that open the
/// database without the server's env) leaves the controls and their records as they are.
#[derive(Clone, Default)]
pub struct DbOptions {
    pub limits: Limits,
    pub pepper: Option<crate::secret::Secret>,
    /// The key ring of a server start, which seals the stored secrets. `None` for a tool that
    /// opens the database without keys: it leaves them as they are.
    pub ring: Option<Arc<Ring>>,
    /// `INSTANCE_SIGNING_KEY` is set, so the start does not need the stored one.
    pub signing_key_set: bool,
    pub controls: Option<ControlSeeds>,
    pub(crate) config_file: crate::api::config_file::Source,
    pub(crate) sso: crate::sso::config::SsoConfig,
    pub light_commits: LightCommits,
    /// This process only serves the web app (`RCHAT_ROLES=web`), so one connection is enough.
    pub web_only: bool,
}

impl std::fmt::Debug for DbOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DbOptions")
            .field("limits", &self.limits)
            .field("controls", &self.controls)
            .field("light_commits", &self.light_commits)
            .field("web_only", &self.web_only)
            .finish_non_exhaustive()
    }
}

/// What the `open_with` of `db` did to the stored controls. Answers it once.
pub fn take_config_start(db: &Db) -> ConfigStart {
    Opened::get(db).map(|s| s.take_start()).unwrap_or_default()
}

pub(crate) fn config_file(db: &Db) -> Arc<crate::api::config_file::Runtime> {
    Opened::get(db)
        .map(|s| s.config_file.clone())
        .unwrap_or_default()
}

pub fn opened_limits(db: &Db) -> Limits {
    Opened::get(db)
        .map(|s| s.limits.clone())
        .unwrap_or_default()
}

pub fn ring(db: &Db) -> Arc<Ring> {
    Opened::get(db).map(|s| s.ring.clone()).unwrap_or_default()
}

pub fn reader(db: &Db) -> Db {
    separate_reader(db).unwrap_or_else(|| db.clone())
}

pub(super) fn separate_reader(db: &Db) -> Option<Db> {
    Opened::get(db).and_then(|s| s.read())
}

pub(crate) fn writer(db: &Db) -> Db {
    Opened::get(db)
        .and_then(|s| s.write())
        .unwrap_or_else(|| db.clone())
}

pub fn is_sqlite(db: &Db) -> bool {
    db.connect_options()
        .database_url
        .scheme()
        .starts_with("sqlite")
}

/// Reserve SQLite's writer before reading the values that decide a change.
/// A handle to the read pool uses the writer of that same database opening.
pub(crate) async fn begin_write(db: &Db) -> sqlx::Result<sqlx::Transaction<'static, sqlx::Any>> {
    match is_sqlite(db) {
        true => writer(db).begin_with("BEGIN IMMEDIATE").await,
        false => db.begin().await,
    }
}

/// A temp database path no other test in any process uses at the same time: the process id,
/// the test's name and a counter. It starts empty, and the calling thread (the test's own) owns
/// it: when the thread ends, passed or panicked, the file and every file named after it (`-wal`,
/// `-shm`, files kept beside it) are removed.
#[cfg(test)]
pub(crate) fn temp_db_path(tag: &str) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let test: String = std::thread::current()
        .name()
        .unwrap_or("test")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let path =
        std::env::temp_dir().join(format!("rchat_{tag}_{}_{test}_{n}.db", std::process::id()));
    remove_named_after(&path);
    OWNED_DBS.with(|owned| owned.borrow_mut().0.push(path.clone()));
    path
}

#[cfg(test)]
thread_local! {
    static OWNED_DBS: std::cell::RefCell<OwnedDbs> = const { std::cell::RefCell::new(OwnedDbs(Vec::new())) };
}

/// The temp databases a thread made, removed when the thread ends.
#[cfg(test)]
struct OwnedDbs(Vec<std::path::PathBuf>);

#[cfg(test)]
impl Drop for OwnedDbs {
    fn drop(&mut self) {
        let OwnedDbs(paths) = self;
        for path in paths.drain(..) {
            remove_named_after(&path);
        }
    }
}

/// Removes `path` and every file and folder beside it whose name starts with its name.
#[cfg(test)]
fn remove_named_after(path: &std::path::Path) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let name = name.as_encoded_bytes();
    for entry in entries.flatten() {
        if !entry.file_name().as_encoded_bytes().starts_with(name) {
            continue;
        }
        let _ = match entry.file_type().is_ok_and(|t| t.is_dir()) {
            true => std::fs::remove_dir_all(entry.path()),
            false => std::fs::remove_file(entry.path()),
        };
    }
}

/// The URL `DATABASE_URL` stands for: itself when it is a URL, else a SQLite file at that path.
pub(super) fn connect_url(database_url: Option<&str>) -> String {
    match database_url {
        Some(u)
            if u.starts_with("postgres://")
                || u.starts_with("postgresql://")
                || u.starts_with("sqlite:") =>
        {
            u.to_string()
        }
        Some(path) => format!("sqlite://{path}?mode=rwc"),
        None => "sqlite://rchat.db?mode=rwc".to_string(),
    }
}

/// The file of the SQLite database `DATABASE_URL` names, as sqlx opens it: `None` for Postgres
/// and for a database in memory.
pub fn sqlite_file(database_url: Option<&str>) -> Option<std::path::PathBuf> {
    let url = connect_url(database_url);
    if !url.starts_with("sqlite:") || url.contains(":memory:") || url.contains("mode=memory") {
        return None;
    }
    let options = url.parse::<sqlx::sqlite::SqliteConnectOptions>().ok()?;
    let file = options.get_filename();
    (!file.as_os_str().is_empty()).then(|| file.to_owned())
}

pub(super) async fn read_only(
    database_url: Option<&str>,
) -> anyhow::Result<Option<(AnyConnection, bool)>> {
    use sqlx::Connection;
    install_default_drivers();
    let url = connect_url(database_url);
    let url = match url.starts_with("sqlite:") {
        true => {
            let file = url.parse::<sqlx::sqlite::SqliteConnectOptions>()?;
            if !file.get_filename().is_file() {
                return Ok(None);
            }
            let (base, query) = url.split_once('?').unwrap_or((&url, ""));
            let query: Vec<&str> = query
                .split('&')
                .filter(|pair| !pair.is_empty() && !pair.starts_with("mode="))
                .chain(["mode=ro"])
                .collect();
            format!("{base}?{}", query.join("&"))
        }
        false => url,
    };
    let sqlite = url.starts_with("sqlite:");
    let mut conn = AnyConnection::connect(&url).await?;
    if !sqlite {
        sqlx::query("SET default_transaction_read_only = on")
            .execute(&mut conn)
            .await?;
    }
    Ok(Some((conn, sqlite)))
}

/// The schema version stored in the database `DATABASE_URL` names, without changing it: `None`
/// when there is no database yet (no SQLite file, or no tables), 0 for one from before versions
/// were stored. A missing SQLite file is not created.
pub async fn stored_schema_version(database_url: Option<&str>) -> anyhow::Result<Option<i64>> {
    use sqlx::Connection;
    let Some((mut conn, sqlite)) = read_only(database_url).await? else {
        return Ok(None);
    };
    let tables = match sqlite {
        true => "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings'",
        false => {
            "SELECT 1 FROM information_schema.tables WHERE table_schema = current_schema() AND table_name = 'settings'"
        }
    };
    let version = match sqlx::query(tables).fetch_optional(&mut conn).await? {
        Some(_) => Some(super::migrate::schema_version(&mut conn).await?),
        None => None,
    };
    conn.close().await?;
    Ok(version)
}

/// Whether any account exists. The first one registered manages the instance.
pub async fn has_accounts(db: &Db) -> sqlx::Result<bool> {
    Ok(sqlx::query("SELECT 1 FROM users LIMIT 1")
        .fetch_optional(db)
        .await?
        .is_some())
}

/// Opens the database for a tool: the schema is brought up to date, and the controls and what
/// the server config recorded about them stay untouched.
pub async fn open(database_url: Option<&str>) -> anyhow::Result<Db> {
    open_with(database_url, &DbOptions::default()).await
}

/// Opens a test database with request puzzles off. With
/// `TEST_SEALED` set in the environment of the test run, every such database holds a root key
/// and requires encrypted storage, so a whole suite runs on sealed messages.
#[cfg(test)]
pub(crate) async fn open_started(database_url: Option<&str>) -> anyhow::Result<Db> {
    match tests::sealed_suite() {
        true => {
            let db = open_keyed(database_url).await?;
            ring(&db)
                .data_key(&db, crate::crypt::Purpose::Content)
                .await?;
            sqlx::query("INSERT INTO settings(key, value) VALUES('seal_site_from', '1') ON CONFLICT(key) DO NOTHING")
                .execute(&db)
                .await?;
            Ok(db)
        }
        false => open_ringed(database_url, Arc::default()).await,
    }
}

/// The ring of a test database: without root keys, or with one while `TEST_SEALED` is set.
#[cfg(test)]
pub(crate) fn test_ring() -> Arc<Ring> {
    match tests::sealed_suite() {
        true => keyed_ring(),
        false => Arc::default(),
    }
}

#[cfg(test)]
pub(crate) fn keyed_ring() -> Arc<Ring> {
    keyed_ring_with(false)
}

#[cfg(test)]
pub(crate) fn keyed_ring_with(search_scan: bool) -> Arc<Ring> {
    let config = crate::crypt::ring::KeyConfig {
        keys: Some(zeroize::Zeroizing::new(
            "k1:QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVowMTIzNDU".to_owned(),
        )),
        search_scan,
        ..Default::default()
    };
    Arc::new(Ring::load(&config, None).expect("ring"))
}

/// `open_started` with a ring that holds one root key, so switches can turn on.
#[cfg(test)]
pub(crate) async fn open_keyed(database_url: Option<&str>) -> anyhow::Result<Db> {
    open_ringed(database_url, keyed_ring()).await
}

#[cfg(test)]
async fn open_ringed(database_url: Option<&str>, ring: Arc<Ring>) -> anyhow::Result<Db> {
    // A test waits for a connection however long a loaded machine takes to give one.
    let limits = Limits {
        database_acquire_timeout_secs: Some(3600),
        ..Limits::default()
    };
    let opts = DbOptions {
        limits,
        controls: Some(ControlSeeds::of(&[("FEATURE_POW", "off")])?),
        ring: Some(ring),
        ..DbOptions::default()
    };
    open_with(database_url, &opts).await
}

pub async fn open_with(database_url: Option<&str>, opts: &DbOptions) -> anyhow::Result<Db> {
    let DbOptions {
        limits,
        pepper,
        ring,
        signing_key_set,
        controls,
        config_file: _,
        sso: _,
        light_commits,
        web_only,
    } = opts;
    install_default_drivers();
    let url = connect_url(database_url);
    let is_sqlite = url.starts_with("sqlite:");
    let max = limits.database_max_connections;
    if is_sqlite && max.is_some_and(|n| n != 1) {
        tracing::warn!(
            "DATABASE_MAX_CONNECTIONS is ignored for sqlite: it has a single writer; use DATABASE_READ_CONNECTIONS for reads"
        );
    }
    let postgres_only: Vec<&str> = [
        (
            "DATABASE_INDEX_BUILD_MIB",
            limits.database_index_build_mib != Limits::default().database_index_build_mib,
        ),
        (
            "DATABASE_LIGHT_COMMITS",
            *light_commits != LightCommits::default(),
        ),
        (
            "DATABASE_STATEMENT_TIMEOUT_SECS",
            limits.database_statement_timeout_secs
                != Limits::default().database_statement_timeout_secs,
        ),
    ]
    .into_iter()
    .filter(|(_, set)| *set)
    .map(|(name, _)| name)
    .collect();
    if is_sqlite && !postgres_only.is_empty() {
        tracing::warn!("{} ignored for sqlite", postgres_only.join(", "));
    }
    let writers = match web_only {
        true => 1,
        false => writer_connections(is_sqlite, max),
    };
    let mut options = pool_options(writers, limits.acquire_timeout_secs());
    if let Some(min) = limits.database_min_connections {
        options = options.min_connections(min.min(writers));
    }
    let session: Vec<String> = match is_sqlite {
        true => [
            "PRAGMA journal_mode=WAL",
            "PRAGMA foreign_keys=ON",
            "PRAGMA busy_timeout=5000",
            "PRAGMA synchronous=NORMAL",
            "PRAGMA mmap_size=268435456",
            // The pages a delete or an update frees are wiped, so text turned into records
            // leaves no plain copy in the file, whenever the first key is made.
            "PRAGMA secure_delete=ON",
        ]
        .map(str::to_string)
        .to_vec(),
        false => match limits.database_statement_timeout_secs {
            0 => Vec::new(),
            secs => vec![format!("SET statement_timeout = '{secs}s'")],
        },
    };
    let pool = on_connect(options, session).connect(&url).await?;
    let mut tx = pool.begin().await?;
    no_statement_limit(&mut tx).await?;
    if !is_sqlite {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock($1)")
            .bind(SCHEMA_LOCK)
            .execute(&mut *tx)
            .await?;
    }
    let supplied = Supplied {
        pepper: pepper.is_some(),
        signing_key: *signing_key_set,
    };
    let started = match init_schema(
        &mut tx,
        is_sqlite,
        controls.as_ref().map(|seeds| (seeds, opts)),
        ring.as_deref(),
        supplied,
    )
    .await
    {
        Ok(started) => started,
        Err(e) => {
            if let Some(ring) = ring {
                ring.forget_data_keys();
            }
            return Err(e);
        }
    };
    tx.commit().await?;
    started.access.log();
    for ConfigChange {
        key,
        from,
        to,
        flips,
    } in &started.changes
    {
        let Some(control) = Control::find(key) else {
            continue;
        };
        let env = control.env;
        tracing::info!(
            "server config: {env} changed {key} from {} to {}",
            control.shown(from),
            control.shown(to)
        );
        if *flips {
            tracing::warn!(
                "{env} had another value at a start in the last 10 minutes. Copies started with different values change {key} at each start"
            );
        }
    }
    for key in &started.forgotten {
        let env = Control::find(key).map_or(*key, |c| c.env);
        tracing::warn!(
            "{env} is not set at this start, and a start in the last 10 minutes set it. Start every copy with the same settings"
        );
    }
    let (fts, reader) = match is_sqlite {
        true => {
            if let Err(e) = sqlite_search_index(&pool).await {
                tracing::warn!("FTS5 trigram unavailable, search falls back to LIKE: {e}");
            }
            let fts = probe_fts(&pool).await;
            if fts && let Err(e) = super::channel_index::create(&pool).await {
                tracing::warn!(
                    "channel search index unavailable, search reads the message index: {e}"
                );
            }
            let in_memory = url.contains(":memory:") || url.contains("mode=memory");
            let readers = match in_memory {
                true => 0,
                false => limits.database_read_connections.unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|n| n.get() as u32)
                        .unwrap_or(4)
                        .clamp(2, 8)
                }),
            };
            let reader = match readers {
                0 => None,
                n => Some(open_reader(&url, n, limits.acquire_timeout_secs()).await?),
            };
            (fts, reader)
        }
        false => (false, None),
    };
    let pending = Opened::register(&pool, reader, opts, started, fts);
    let pepper = pepper_with(&pool, pepper.as_ref().map(|s| s.expose().as_str())).await;
    if ring.is_some() {
        pepper?;
    }
    pending.finish();
    Ok(pool)
}

pub fn writer_connections(is_sqlite: bool, configured: Option<u32>) -> u32 {
    match (is_sqlite, configured) {
        (true, _) => 1,
        (false, Some(n)) => n,
        (false, None) => default_pool(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4),
        ),
    }
}

/// The Postgres pool of a copy that sets no `DATABASE_MAX_CONNECTIONS`: two connections per
/// core, from 8 to 32.
pub fn default_pool(cores: usize) -> u32 {
    (2 * cores).clamp(8, 32) as u32
}

fn pool_options(max: u32, acquire_timeout_secs: u64) -> AnyPoolOptions {
    AnyPoolOptions::new()
        .max_connections(max)
        .acquire_timeout(Duration::from_secs(acquire_timeout_secs))
}

/// `options` with `session` run on every new connection.
fn on_connect(options: AnyPoolOptions, session: Vec<String>) -> AnyPoolOptions {
    let session = std::sync::Arc::new(session);
    options.after_connect(move |conn, _| {
        let session = std::sync::Arc::clone(&session);
        Box::pin(async move {
            for stmt in session.iter() {
                sqlx::query(sqlx::AssertSqlSafe(stmt.clone()))
                    .execute(&mut *conn)
                    .await?;
            }
            Ok(())
        })
    })
}

pub(super) fn replica_pool(url: &url::Url, limits: &Limits) -> anyhow::Result<Db> {
    let options = pool_options(
        limits.database_replica_max_connections,
        limits.acquire_timeout_secs(),
    );
    let session = vec![
        "SET default_transaction_read_only = on".to_owned(),
        format!(
            "SET statement_timeout = '{}s'",
            limits.database_statement_timeout_secs
        ),
    ];
    on_connect(options, session)
        .connect_lazy(url.as_str())
        .map_err(|_| anyhow::anyhow!("DATABASE_REPLICA_URLS contains an invalid connection option"))
}

async fn open_reader(url: &str, max: u32, acquire_timeout_secs: u64) -> anyhow::Result<Db> {
    let session = [
        "PRAGMA busy_timeout=5000",
        "PRAGMA query_only=ON",
        "PRAGMA mmap_size=268435456",
    ]
    .map(str::to_string)
    .to_vec();
    Ok(on_connect(pool_options(max, acquire_timeout_secs), session)
        .connect(url)
        .await?)
}

/// Lifts `DATABASE_STATEMENT_TIMEOUT_SECS` for the transaction `tx`: the schema init, purges,
/// sweeps and bulk delete batches may run longer than a request. Does nothing on SQLite.
pub(in crate::db) async fn no_statement_limit(tx: &mut AnyConnection) -> sqlx::Result<()> {
    if tx.backend_name() == "PostgreSQL" {
        sqlx::query("SET LOCAL statement_timeout = 0")
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

/// What the Postgres connection limit leaves for more copies of this process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct ConnectionBudget {
    /// This process's pool size.
    pub pool: u32,
    /// `max_connections` less the slots reserved for superusers and privileged roles.
    pub allowed: i64,
    /// Client connections open now, this process's included.
    pub used: i64,
}

impl ConnectionBudget {
    /// How many more copies with the same pool fit once this one and every open connection of
    /// the others are counted in full.
    pub fn room(&self) -> i64 {
        let ConnectionBudget {
            pool,
            allowed,
            used,
        } = *self;
        let pool = i64::from(pool.max(1));
        ((allowed - (used - 1).max(0) - pool) / pool).max(0)
    }

    /// Under two more copies fit: worth a warning.
    pub fn tight(&self) -> bool {
        self.room() < 2
    }

    pub fn message(&self) -> String {
        let ConnectionBudget {
            pool,
            allowed,
            used,
        } = *self;
        format!(
            "A pool of {pool} database connections leaves room for {} more copies like this one ({used} of {allowed} Postgres connections in use)",
            self.room()
        )
    }
}

/// The connection budget of the Postgres behind `db`, `None` on SQLite.
pub async fn connection_budget(db: &Db) -> sqlx::Result<Option<ConnectionBudget>> {
    if is_sqlite(db) {
        return Ok(None);
    }
    let row = sqlx::query("SELECT CAST(current_setting('max_connections') AS BIGINT) - CAST(current_setting('superuser_reserved_connections') AS BIGINT) - COALESCE(CAST(current_setting('reserved_connections', true) AS BIGINT), 0), (SELECT COUNT(*) FROM pg_stat_activity WHERE backend_type = 'client backend')")
        .fetch_one(db)
        .await?;
    Ok(Some(ConnectionBudget {
        pool: db.options().get_max_connections(),
        allowed: row.try_get(0)?,
        used: row.try_get(1)?,
    }))
}

#[cfg(test)]
mod tests;

/// The non-test code of every source file under `src`, as (path under `src`, code).
#[cfg(test)]
pub(crate) fn test_sources(src: &std::path::Path, found: &mut Vec<(String, String)>) {
    tests::sources(src, src, found);
}
