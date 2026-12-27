//! The secrets the instance keeps in its database, sealed under the `secrets` data key.

pub(crate) mod account;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use sqlx::{AnyConnection, Row};
use zeroize::Zeroizing;

use super::ring::{RESET_SETTING, Ring, SecretsReset};
use super::{Key, Purpose, header, open, row_aad, seal};
use crate::api::seal::rotate::{Outcome, Tally};
use crate::db::Db;

pub const SIGNING_KEY: &str = "instance_signing_key";
pub const PEPPER: &str = "password_pepper";
pub const RELAY_SECRET: &str = "relay_secret";
pub const P2P_SECRET: &str = "p2p_secret";
/// The `settings` rows that hold a secret. Each is stored sealed under `<key>.sealed`.
pub const SETTINGS: [&str; 6] = [
    SIGNING_KEY,
    PEPPER,
    RELAY_SECRET,
    P2P_SECRET,
    PUSH_VAPID,
    PUSH_DEVICES,
];
pub const PUSH_VAPID: &str = "push_vapid_key";
pub const PUSH_DEVICES: &str = "push_devices_key";
const E2EE_DS_KEY: &str = "e2ee_ds_key";
const E2EE_COMMIT_SECRET: &str = "e2ee_commit_secret";
const WAKU_KEM: &str = "waku_kem";

/// A `settings` secret made the first time it is needed, never at a start. Stored sealed under
/// `<key>.sealed` like the `SETTINGS` secrets, and never made again: one that cannot be opened
/// stays an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnUse {
    /// The encryption delivery service's Ed25519 secret key, 32 bytes.
    E2eeDsKey,
    /// The 32 random bytes the encryption delivery service binds commits with.
    E2eeCommitSecret,
    /// Seed for this instance's sealed-delivery key, independent of its signing keys.
    WakuKem,
}

impl OnUse {
    pub const ALL: [OnUse; 3] = [OnUse::E2eeDsKey, OnUse::E2eeCommitSecret, OnUse::WakuKem];

    /// Its key in the `settings` table.
    pub fn key(self) -> &'static str {
        match self {
            OnUse::E2eeDsKey => E2EE_DS_KEY,
            OnUse::E2eeCommitSecret => E2EE_COMMIT_SECRET,
            OnUse::WakuKem => WAKU_KEM,
        }
    }
}

/// Every stored secret of the `settings` table: the `SETTINGS` ones and the `OnUse` ones.
pub fn every_setting() -> impl Iterator<Item = &'static str> {
    SETTINGS
        .into_iter()
        .chain(OnUse::ALL.into_iter().map(OnUse::key))
}
const SETTINGS_TABLE: &str = "settings";
const SETTINGS_COLUMN: &str = "value";
/// The table and column of the outgoing webhook secrets, sealed into `secret_sealed`.
pub const HOOK_TABLE: &str = "outgoing_webhooks";
pub const HOOK_COLUMN: &str = "secret";
const HOOK_BATCH: i64 = 500;
/// The table and column of the secrets of P2P rooms' outgoing webhooks, sealed into
/// `secret_sealed`.
pub const OUT_HOOK_TABLE: &str = "p2p_out_hooks";
pub const OUT_HOOK_COLUMN: &str = "secret";
/// The table and column of invite link codes, sealed into `link_code_sealed`.
pub const LINK_TABLE: &str = "server_passwords";
pub const LINK_COLUMN: &str = "link_code";

/// A secret column kept plain or sealed per row: `plain`, and `sealed` beside it.
struct Sealed {
    table: &'static str,
    plain: &'static str,
    sealed: &'static str,
    what: &'static str,
}

const HOOKS: Sealed = Sealed {
    table: HOOK_TABLE,
    plain: HOOK_COLUMN,
    sealed: "secret_sealed",
    what: "outgoing webhooks",
};

const OUT_HOOKS: Sealed = Sealed {
    table: OUT_HOOK_TABLE,
    plain: OUT_HOOK_COLUMN,
    sealed: "secret_sealed",
    what: "outgoing webhooks of P2P rooms",
};

const LINKS: Sealed = Sealed {
    table: LINK_TABLE,
    plain: LINK_COLUMN,
    sealed: "link_code_sealed",
    what: "invite links",
};

pub fn sealed_name(key: &str) -> String {
    format!("{key}.sealed")
}

/// Which stored secrets the env replaces, so a start does not need them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Supplied {
    pub pepper: bool,
    pub signing_key: bool,
}

fn fresh(key: &str) -> anyhow::Result<String> {
    Ok(match key {
        PUSH_VAPID => crate::api::push::new_vapid_key()?,
        SIGNING_KEY => crate::identity::new_seed(),
        E2EE_DS_KEY | E2EE_COMMIT_SECRET | WAKU_KEM => {
            let mut bytes = Zeroizing::new([0u8; 32]);
            rand::rng().fill_bytes(bytes.as_mut_slice());
            URL_SAFE_NO_PAD.encode(bytes.as_slice())
        }
        _ => crate::api::auth::new_token(),
    })
}

fn opened(
    key: &Key,
    id: u32,
    table: &str,
    column: &str,
    binding: &str,
    record: &[u8],
) -> anyhow::Result<Zeroizing<String>> {
    let plain = Zeroizing::new(open(key, &row_aad(table, column, binding, id), record)?);
    Ok(Zeroizing::new(std::str::from_utf8(&plain)?.to_owned()))
}

/// Seals new secrets under the active `secrets` data key. Taken before a transaction begins,
/// it seals inside it without asking the database for the key.
pub struct Sealer(Option<(u32, Key)>);

impl Sealer {
    pub async fn of(db: &Db) -> anyhow::Result<Sealer> {
        let ring = crate::db::ring(db);
        Ok(Sealer(ring.data_key(db, Purpose::Secrets).await?))
    }

    /// Whether a key seals secrets here.
    pub fn seals(&self) -> bool {
        let Sealer(held) = self;
        held.is_some()
    }

    /// The record of `plain` bound to its row, or `None` when no key seals secrets and the
    /// caller stores it plain.
    pub fn seal(&self, table: &str, column: &str, binding: &str, plain: &str) -> Option<Vec<u8>> {
        let Sealer(held) = self;
        let (id, key) = held.as_ref()?;
        Some(seal(
            *id,
            key,
            &row_aad(table, column, binding, *id),
            plain.as_bytes(),
        ))
    }
}

/// The secret of a row: its plain column when that holds one, else its sealed record opened.
/// A row stored sealed keeps its plain column empty, so a plain value is the newer one.
pub async fn open_or(
    db: &Db,
    table: &str,
    column: &str,
    binding: &str,
    sealed: Option<Vec<u8>>,
    plain: String,
) -> anyhow::Result<Zeroizing<String>> {
    let record = match (sealed, plain.is_empty()) {
        (Some(record), true) => record,
        (Some(_), false) | (None, _) => return Ok(Zeroizing::new(plain)),
    };
    let id = header(&record)?.key_id;
    let held = crate::db::ring(db).key_by_id(db, id).await?;
    opened_under(held, id, table, column, binding, &record)
}

/// `open_or` on one connection with the key ring of its database, for a caller inside a
/// transaction.
pub async fn open_or_on(
    ring: &Ring,
    conn: &mut AnyConnection,
    table: &str,
    column: &str,
    binding: &str,
    sealed: Option<Vec<u8>>,
    plain: String,
) -> anyhow::Result<Zeroizing<String>> {
    let record = match (sealed, plain.is_empty()) {
        (Some(record), true) => record,
        (Some(_), false) | (None, _) => return Ok(Zeroizing::new(plain)),
    };
    let id = header(&record)?.key_id;
    let held = ring.key_by_id_on(conn, id).await?;
    opened_under(held, id, table, column, binding, &record)
}

fn opened_under(
    held: Option<(Purpose, Key)>,
    id: u32,
    table: &str,
    column: &str,
    binding: &str,
    record: &[u8],
) -> anyhow::Result<Zeroizing<String>> {
    match held {
        Some((Purpose::Secrets, key)) => opened(&key, id, table, column, binding, record),
        Some(_) | None => anyhow::bail!("the data key {id} of {table}.{column} is not held"),
    }
}

async fn stored(conn: &mut AnyConnection, key: &str) -> sqlx::Result<Option<String>> {
    sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

async fn store(conn: &mut AnyConnection, key: &str, value: &str) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(key)
        .bind(value)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

async fn store_sealed(
    conn: &mut AnyConnection,
    key: &str,
    (id, dek): &(u32, Key),
    plain: &str,
) -> sqlx::Result<()> {
    let aad = row_aad(SETTINGS_TABLE, SETTINGS_COLUMN, key, *id);
    let record = URL_SAFE_NO_PAD.encode(seal(*id, dek, &aad, plain.as_bytes()));
    store(conn, &sealed_name(key), &record).await?;
    sqlx::query("DELETE FROM settings WHERE key = $1")
        .bind(key)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

async fn open_setting(
    ring: &Ring,
    conn: &mut AnyConnection,
    key: &str,
    record: &str,
) -> anyhow::Result<Zeroizing<String>> {
    let record = URL_SAFE_NO_PAD.decode(record.trim())?;
    let id = header(&record)?.key_id;
    match ring.key_by_id_on(conn, id).await? {
        Some((Purpose::Secrets, dek)) => {
            opened(&dek, id, SETTINGS_TABLE, SETTINGS_COLUMN, key, &record)
        }
        Some(_) | None => anyhow::bail!("the data key {id} is not held"),
    }
}

/// Seals the secrets of `col` stored plain, a batch at a time, over any older sealed record of
/// the same row. A row is written only while it still holds the secret that was read.
async fn seal_plain(
    conn: &mut AnyConnection,
    (id, dek): &(u32, Key),
    col: &Sealed,
) -> sqlx::Result<()> {
    let Sealed {
        table,
        plain,
        sealed: sealed_col,
        what,
    } = *col;
    let (mut after, mut sealed) = (0_i64, 0);
    loop {
        let rows: Vec<(i64, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT id, {plain} FROM {table} WHERE {plain} <> '' AND id > $1 ORDER BY id LIMIT $2"
        )))
        .bind(after)
        .bind(HOOK_BATCH)
        .fetch_all(&mut *conn)
        .await?;
        let Some((last, _)) = rows.last() else {
            break;
        };
        after = *last;
        for (row, secret) in rows {
            let secret = Zeroizing::new(secret);
            let aad = row_aad(table, plain, &row.to_string(), *id);
            sealed += sqlx::query(sqlx::AssertSqlSafe(format!(
                "UPDATE {table} SET {plain} = '', {sealed_col} = $1 WHERE id = $2 AND {plain} = $3"
            )))
            .bind(seal(*id, dek, &aad, secret.as_bytes()))
            .bind(row)
            .bind(secret.as_str())
            .execute(&mut *conn)
            .await?
            .rows_affected();
        }
    }
    if sealed > 0 {
        tracing::info!("sealed the stored secrets of {sealed} {what}");
    }
    Ok(())
}

/// The prefix of a trust key row stored sealed: `s:` and the record, base64url.
const TRUST_SEALED: &str = "s:";

/// The stored form of the trust key row `name`: sealed under the active `secrets` key when one
/// seals, else plain.
pub fn seal_trust_key(sealer: &Sealer, name: &str, plain: &str) -> Zeroizing<String> {
    match sealer.seal(SETTINGS_TABLE, SETTINGS_COLUMN, name, plain) {
        Some(record) => Zeroizing::new(format!("{TRUST_SEALED}{}", URL_SAFE_NO_PAD.encode(record))),
        None => Zeroizing::new(plain.to_owned()),
    }
}

/// The plain value of the trust key row `name`: its sealed record opened, or the row itself when
/// it is stored plain.
pub async fn open_trust_key(
    ring: &Ring,
    conn: &mut AnyConnection,
    name: &str,
    stored: &str,
) -> anyhow::Result<Zeroizing<String>> {
    match stored.strip_prefix(TRUST_SEALED) {
        Some(record) => open_setting(ring, conn, name, record).await,
        None => Ok(Zeroizing::new(stored.to_owned())),
    }
}

/// Whether the trust key row value `stored` is sealed.
pub fn trust_key_sealed(stored: &str) -> bool {
    stored.starts_with(TRUST_SEALED)
}

/// Seals the trust key rows a key of `retiring` sealed (or that are plain, when a key seals)
/// again under the active `secrets` key, each only while it still holds what was read.
async fn reseal_trust_keys(
    ring: &Ring,
    conn: &mut AnyConnection,
    retiring: &[u32],
    active: Option<&(u32, Key)>,
    tally: &mut Tally,
) -> anyhow::Result<()> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT key, value FROM settings WHERE key LIKE 'trust!_key!_%' ESCAPE '!'")
            .fetch_all(&mut *conn)
            .await?;
    for (name, stored) in rows {
        let due = match stored.strip_prefix(TRUST_SEALED) {
            Some(record) => URL_SAFE_NO_PAD
                .decode(record.trim())
                .ok()
                .and_then(|raw| header(&raw).ok())
                .is_some_and(|h| retiring.contains(&h.key_id)),
            None => false,
        };
        if !due {
            continue;
        }
        let Ok(plain) = open_trust_key(ring, conn, &name, &stored).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Some((id, dek)) = active.filter(|(id, _)| !retiring.contains(id)) else {
            tally.add(Outcome::Left);
            continue;
        };
        let aad = row_aad(SETTINGS_TABLE, SETTINGS_COLUMN, &name, *id);
        let fresh = format!(
            "{TRUST_SEALED}{}",
            URL_SAFE_NO_PAD.encode(seal(*id, dek, &aad, plain.as_bytes()))
        );
        sqlx::query("UPDATE settings SET value = $1 WHERE key = $2 AND value = $3")
            .bind(fresh)
            .bind(&name)
            .bind(&stored)
            .execute(&mut *conn)
            .await?;
        tally.add(Outcome::Moved);
    }
    Ok(())
}

/// Seals the stored `settings` secrets a key of `retiring` sealed again under the active `secrets`
/// key, each only while it still holds the record that was read.
pub(crate) async fn reseal_settings(db: &Db, retiring: &[u32]) -> anyhow::Result<Tally> {
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let conn = &mut *conn;
    let mut tally = Tally::default();
    let active = ring.stored_data_key_on(conn, Purpose::Secrets).await?;
    for key in every_setting() {
        let name = sealed_name(key);
        let Some(record) = stored(conn, &name).await? else {
            continue;
        };
        let raw = URL_SAFE_NO_PAD.decode(record.trim())?;
        if !header(&raw).is_ok_and(|h| retiring.contains(&h.key_id)) {
            continue;
        }
        let Ok(plain) = open_setting(&ring, conn, key, &record).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Some((id, dek)) = active.as_ref().filter(|(id, _)| !retiring.contains(id)) else {
            tally.add(Outcome::Left);
            continue;
        };
        let aad = row_aad(SETTINGS_TABLE, SETTINGS_COLUMN, key, *id);
        let fresh = URL_SAFE_NO_PAD.encode(seal(*id, dek, &aad, plain.as_bytes()));
        sqlx::query("UPDATE settings SET value = $1 WHERE key = $2 AND value = $3")
            .bind(fresh)
            .bind(&name)
            .bind(&record)
            .execute(&mut *conn)
            .await?;
        tally.add(Outcome::Moved);
    }
    reseal_trust_keys(&ring, conn, retiring, active.as_ref(), &mut tally).await?;
    Ok(tally)
}

/// Seals a batch of the outgoing webhook secrets a key of `retiring` sealed again under the
/// active `secrets` key, after the hook `at`.
pub(crate) async fn reseal_hooks(db: &Db, retiring: &[u32], at: &str) -> anyhow::Result<Tally> {
    reseal(db, retiring, at, &HOOKS).await
}

/// The same for the outgoing webhooks of P2P rooms, after the hook `at`.
pub(crate) async fn reseal_out_hooks(db: &Db, retiring: &[u32], at: &str) -> anyhow::Result<Tally> {
    reseal(db, retiring, at, &OUT_HOOKS).await
}

/// The same for invite link codes, after the row `at`.
pub(crate) async fn reseal_links(db: &Db, retiring: &[u32], at: &str) -> anyhow::Result<Tally> {
    reseal(db, retiring, at, &LINKS).await
}

async fn reseal(db: &Db, retiring: &[u32], at: &str, col: &Sealed) -> anyhow::Result<Tally> {
    let Sealed {
        table,
        plain: column,
        sealed: sealed_col,
        what: _,
    } = *col;
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let conn = &mut *conn;
    let rows: Vec<(i64, Vec<u8>)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id, {sealed_col} FROM {table} WHERE {sealed_col} IS NOT NULL AND id > $1 ORDER BY id LIMIT $2"
    )))
    .bind(at.parse::<i64>().unwrap_or(0))
    .bind(HOOK_BATCH)
    .fetch_all(&mut *conn)
    .await?;
    let active = ring.stored_data_key_on(conn, Purpose::Secrets).await?;
    let mut tally = Tally::default();
    for (hook, record) in &rows {
        let Ok(h) = header(record) else {
            continue;
        };
        if !retiring.contains(&h.key_id) {
            continue;
        }
        let binding = hook.to_string();
        let plain = match ring.key_by_id_on(conn, h.key_id).await? {
            Some((Purpose::Secrets, old)) => {
                opened(&old, h.key_id, table, column, &binding, record).ok()
            }
            Some(_) | None => None,
        };
        let Some(plain) = plain else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Some((id, dek)) = active.as_ref().filter(|(id, _)| !retiring.contains(id)) else {
            tally.add(Outcome::Left);
            continue;
        };
        let aad = row_aad(table, column, &binding, *id);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE {table} SET {sealed_col} = $1 WHERE id = $2 AND {sealed_col} = $3"
        )))
        .bind(seal(*id, dek, &aad, plain.as_bytes()))
        .bind(hook)
        .bind(record)
        .execute(&mut *conn)
        .await?;
        tally.add(Outcome::Moved);
    }
    tally.next = match rows.last() {
        Some((last, _)) if rows.len() as i64 == HOOK_BATCH => Some(last.to_string()),
        _ => None,
    };
    Ok(tally)
}

/// The stored `settings` secrets sealed under the data key `id`.
pub async fn settings_under(db: &Db, id: u32) -> anyhow::Result<i64> {
    let mut conn = db.acquire().await?;
    let mut named = 0;
    for key in every_setting() {
        let Some(record) = stored(&mut conn, &sealed_name(key)).await? else {
            continue;
        };
        let raw = URL_SAFE_NO_PAD.decode(record.trim())?;
        named += i64::from(header(&raw).is_ok_and(|h| h.key_id == id));
    }
    Ok(named)
}

/// One of the `SETTINGS` secrets: its sealed row opened, else its plain row.
pub async fn secret_setting(db: &Db, key: &str) -> anyhow::Result<Zeroizing<String>> {
    match stored_secret(db, key).await? {
        Some(secret) => Ok(secret),
        None => anyhow::bail!("settings.{key} is missing"),
    }
}

/// The `OnUse` secret `which` when it was made, without making it.
pub async fn made(db: &Db, which: OnUse) -> anyhow::Result<Option<Zeroizing<String>>> {
    stored_secret(db, which.key()).await
}

/// The `OnUse` secret `which`, made now when it is missing: sealed when a key seals secrets
/// here, plain otherwise, and only when no other caller stored one first, so every caller
/// and every copy of the server ends with the same value. One that cannot be opened is an
/// error and is never replaced.
pub async fn made_once(db: &Db, which: OnUse) -> anyhow::Result<Zeroizing<String>> {
    let key = which.key();
    if let Some(secret) = stored_secret(db, key).await? {
        return Ok(secret);
    }
    let sealer = Sealer::of(db).await?;
    let fresh = Zeroizing::new(fresh(key)?);
    let (name, value) = match &sealer {
        Sealer(Some((id, dek))) => {
            let aad = row_aad(SETTINGS_TABLE, SETTINGS_COLUMN, key, *id);
            (
                sealed_name(key),
                Zeroizing::new(URL_SAFE_NO_PAD.encode(seal(*id, dek, &aad, fresh.as_bytes()))),
            )
        }
        Sealer(None) => (key.to_owned(), fresh),
    };
    sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING")
        .bind(&name)
        .bind(value.as_str())
        .execute(db)
        .await?;
    secret_setting(db, key).await
}

/// A stored `settings` secret: its sealed row opened, else its plain row, else `None`.
async fn stored_secret(db: &Db, key: &str) -> anyhow::Result<Option<Zeroizing<String>>> {
    let mut conn = db.acquire().await?;
    stored_secret_on(&mut conn, &crate::db::ring(db), key).await
}

/// Read a settled secret inside the opening transaction, before the pool is published.
pub(crate) async fn stored_secret_on(
    conn: &mut AnyConnection,
    ring: &Ring,
    key: &str,
) -> anyhow::Result<Option<Zeroizing<String>>> {
    let rows = sqlx::query("SELECT key, value FROM settings WHERE key = $1 OR key = $2")
        .bind(key)
        .bind(sealed_name(key))
        .fetch_all(&mut *conn)
        .await?;
    let (mut sealed, mut plain) = (None, None);
    for row in rows {
        let (name, value): (String, String) = (row.try_get(0)?, row.try_get(1)?);
        match name == key {
            true => plain = Some(value),
            false => sealed = Some(value),
        }
    }
    match (sealed, plain) {
        (Some(record), _) => open_setting(ring, conn, key, &record)
            .await
            .map(Some)
            .map_err(|e| {
                anyhow::anyhow!("the stored {key} is encrypted and cannot be opened: {e}")
            }),
        (None, Some(plain)) => Ok(Some(Zeroizing::new(plain))),
        (None, None) => Ok(None),
    }
}

/// Brings the stored secrets in line at a start. A tool that opens the database without keys
/// (`ring` is `None`) only makes the ones a new database lacks. A server start checks the data
/// keys, then seals every plain secret and removes its plain row, makes missing ones sealed,
/// and seals the outgoing webhook secrets still stored plain. A sealed secret is never made
/// again while its record opens.
///
/// The `OnUse` secrets are sealed and checked the same way but never made here.
///
/// A sealed pepper or signing key that cannot be opened refuses the start unless the env
/// supplies that secret. A sealed relay or P2P secret that cannot be opened refuses it too,
/// unless `ENCRYPTION_ALLOW_LOST=on`: then a new one is made, and which ones and when is
/// recorded under `RESET_SETTING`.
pub async fn settle(
    conn: &mut AnyConnection,
    ring: Option<&Ring>,
    supplied: Supplied,
) -> anyhow::Result<()> {
    let Some(ring) = ring else {
        for key in SETTINGS {
            if stored(conn, &sealed_name(key)).await?.is_none()
                && stored(conn, key).await?.is_none()
            {
                sqlx::query(
                    "INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING",
                )
                .bind(key)
                .bind(fresh(key)?)
                .execute(&mut *conn)
                .await?;
            }
        }
        return Ok(());
    };
    ring.check_on(conn).await?;
    let dek = match ring.data_key_on(conn, Purpose::Secrets).await {
        Ok(dek) => dek,
        Err(_) if ring.allow_lost() => ring.renew_on(conn, Purpose::Secrets).await?,
        Err(e) => return Err(e),
    };
    let mut reset = Vec::new();
    for key in SETTINGS {
        let sealed = stored(conn, &sealed_name(key)).await?;
        let plain = stored(conn, key).await?.map(Zeroizing::new);
        let lost = match &sealed {
            Some(record) => open_setting(ring, conn, key, record).await.err(),
            None => None,
        };
        let replaced = match key {
            PEPPER => supplied.pepper,
            SIGNING_KEY => supplied.signing_key,
            _ => false,
        };
        match (sealed, lost, plain, &dek) {
            (Some(_), None, None, _) => {}
            (Some(_), None, Some(_), _) => {
                sqlx::query("DELETE FROM settings WHERE key = $1")
                    .bind(key)
                    .execute(&mut *conn)
                    .await?;
            }
            (Some(_), Some(e), _, _) => match key {
                PEPPER | SIGNING_KEY if replaced => {
                    tracing::error!("the stored {key} is encrypted and cannot be opened: {e}");
                }
                PEPPER | SIGNING_KEY => anyhow::bail!(
                    "the stored {key} is encrypted and cannot be opened: {e}. Restore the encryption key. ENCRYPTION_ALLOW_LOST does not cover it"
                ),
                _ => match (ring.allow_lost(), &dek) {
                    (true, Some(dek)) => {
                        tracing::error!(
                            "the stored {key} is encrypted and cannot be opened: {e}. Made a new one"
                        );
                        store_sealed(conn, key, dek, &fresh(key)?).await?;
                        reset.push(key.to_owned());
                    }
                    (true, None) | (false, _) => anyhow::bail!(
                        "the stored {key} is encrypted and cannot be opened: {e}. Restore the encryption key, or set ENCRYPTION_ALLOW_LOST=on to make a new one"
                    ),
                },
            },
            (None, _, Some(plain), Some(dek)) => store_sealed(conn, key, dek, &plain).await?,
            (None, _, Some(_), None) => {}
            (None, _, None, Some(dek)) => store_sealed(conn, key, dek, &fresh(key)?).await?,
            (None, _, None, None) => store(conn, key, &fresh(key)?).await?,
        }
    }
    for which in OnUse::ALL {
        settle_on_use(conn, ring, which, &dek).await?;
    }
    if !reset.is_empty() {
        let reset = SecretsReset {
            at: crate::db::now(),
            secrets: reset,
        };
        store(conn, RESET_SETTING, &serde_json::to_string(&reset)?).await?;
    }
    if let Some(dek) = &dek {
        seal_plain(conn, dek, &HOOKS).await?;
        seal_plain(conn, dek, &LINKS).await?;
        seal_plain(conn, dek, &OUT_HOOKS).await?;
    }
    Ok(())
}

/// Seals an `OnUse` secret stored plain and removes a plain row its sealed one replaced. One
/// that is missing is not made. One that cannot be opened refuses the start unless
/// `ENCRYPTION_ALLOW_LOST=on`; it is never made again.
async fn settle_on_use(
    conn: &mut AnyConnection,
    ring: &Ring,
    which: OnUse,
    dek: &Option<(u32, Key)>,
) -> anyhow::Result<()> {
    let key = which.key();
    let sealed = stored(conn, &sealed_name(key)).await?;
    let plain = stored(conn, key).await?.map(Zeroizing::new);
    let lost = match &sealed {
        Some(record) => open_setting(ring, conn, key, record).await.err(),
        None => None,
    };
    match (sealed, lost, plain, dek) {
        (Some(_), None, None, _) | (None, _, None, _) | (None, _, Some(_), None) => {}
        (Some(_), None, Some(_), _) => {
            sqlx::query("DELETE FROM settings WHERE key = $1")
                .bind(key)
                .execute(&mut *conn)
                .await?;
        }
        (Some(_), Some(e), _, _) => match ring.allow_lost() {
            true => tracing::error!(
                "the stored {key} is encrypted and cannot be opened: {e}. End-to-end encryption cannot run until the encryption key is restored"
            ),
            false => anyhow::bail!(
                "the stored {key} is encrypted and cannot be opened: {e}. Restore the encryption key, or set ENCRYPTION_ALLOW_LOST=on to start without end-to-end encryption"
            ),
        },
        (None, _, Some(plain), Some(dek)) => store_sealed(conn, key, dek, &plain).await?,
    }
    Ok(())
}

#[cfg(test)]
mod tests;
