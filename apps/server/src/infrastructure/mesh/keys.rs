//! Mesh secrets use the instance secrets ring. Only the H1 ciphertext needs
//! to persist for a device, since the server can repeat its decapsulation.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_crypto::{Suite, kem::DecapsulationKey, random};
use rchat_mesh::keys::{Reader, Route, Scope};
use rchat_mesh::roots::{Pairing, REDRAWS_MAX};
use sqlx::AnyConnection;
use std::collections::HashSet;
use zeroize::Zeroizing;

use crate::api::ApiError;
use crate::crypt::{self, Key, Purpose};
use crate::db::{self, Db};

pub(super) fn encode(bytes: impl AsRef<[u8]>) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn decode(text: &str, field: &str) -> Result<Vec<u8>, ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .map_err(|_| ApiError::invalid("Expected unpadded base64url", field))
}

fn unavailable() -> ApiError {
    ApiError::unavailable("Cannot open the mesh pairing keys", None)
}

pub(super) struct Writer(u32, Key);

impl Writer {
    // Request the data key before opening the transaction. Data keys must
    // never be created inside a transaction that may roll back.
    pub(super) async fn load(db: &Db) -> Result<Self, ApiError> {
        let (id, key) = db::ring(db)
            .data_key(db, Purpose::Secrets)
            .await?
            .ok_or_else(unavailable)?;
        Ok(Self(id, key))
    }

    pub(super) fn seal(&self, table: &str, binding: &str, bytes: &[u8]) -> Vec<u8> {
        crypt::seal(
            self.0,
            &self.1,
            &crypt::row_aad(table, "mesh", binding, self.0),
            bytes,
        )
    }
}

pub(super) async fn open(
    db: &Db,
    conn: &mut AnyConnection,
    table: &str,
    binding: &str,
    record: &[u8],
) -> Result<Zeroizing<Vec<u8>>, ApiError> {
    let id = crypt::header(record).map_err(|_| unavailable())?.key_id;
    let Some((Purpose::Secrets, key)) = db::ring(db).key_by_id_on(conn, id).await? else {
        return Err(unavailable());
    };
    crypt::open(&key, &crypt::row_aad(table, "mesh", binding, id), record)
        .map(Zeroizing::new)
        .map_err(|_| unavailable())
}

pub(super) async fn instance(db: &Db) -> Result<DecapsulationKey, ApiError> {
    const READ: &str = "SELECT seed_wrapped FROM mesh_instance_key WHERE id=1";
    let record: Vec<u8> = match sqlx::query_scalar(READ).fetch_optional(db).await? {
        Some(record) => record,
        None => {
            let key = Writer::load(db).await?;
            let seed = Zeroizing::new(random::array::<32>().map_err(ApiError::internal)?);
            let wrapped = key.seal("mesh_instance_key", "1", seed.as_slice());
            sqlx::query("INSERT INTO mesh_instance_key(id,seed_wrapped) VALUES(1,$1) ON CONFLICT(id) DO NOTHING")
                .bind(wrapped).execute(db).await?;
            sqlx::query_scalar(READ).fetch_one(db).await?
        }
    };
    let seed = open(
        db,
        &mut *db.acquire().await?,
        "mesh_instance_key",
        "1",
        &record,
    )
    .await?;
    let seed = seed.as_slice().try_into().map_err(|_| unavailable())?;
    Ok(DecapsulationKey::from_seed(Suite::H1, seed))
}

pub(super) async fn root(
    db: &Db,
    conn: &mut AnyConnection,
    scope: &Scope,
    day: u32,
    row: i64,
    record: &[u8],
) -> Result<Key, ApiError> {
    let binding = format!("{}:{day}:{row}", scope.name());
    let raw = open(db, conn, "mesh_day_roots", &binding, record).await?;
    Ok(Zeroizing::new(
        raw.as_slice().try_into().map_err(|_| unavailable())?,
    ))
}

/// Try at most the shared implementation's draw bound. Later pairings can
/// still collide, so the address index must retain every matching row.
fn fresh(route: Route, scope: &Scope, day: u32, pairings: &[Pairing]) -> Result<Key, ApiError> {
    let mut best = None;
    let mut fewest = usize::MAX;
    for _ in 0..REDRAWS_MAX {
        let key = Zeroizing::new(random::array::<32>().map_err(ApiError::internal)?);
        let senders: HashSet<_> = pairings
            .iter()
            .map(|p| Reader::hosted(route, &key, scope, p, day).address().sender)
            .collect();
        let collisions = pairings.len() - senders.len();
        if collisions < fewest {
            best = Some(key);
            fewest = collisions;
        }
        if collisions == 0 {
            break;
        }
    }
    best.ok_or_else(unavailable)
}

pub(super) fn pairing(bytes: &[u8]) -> Result<Pairing, ApiError> {
    bytes.try_into().map_err(|_| unavailable())
}

pub(super) struct Schedule<'a> {
    pub db: &'a Db,
    pub writer: &'a Writer,
    pub route: Route,
    pub scope: &'a Scope,
    pub server: Option<&'a str>,
    pairings: Option<Vec<Pairing>>,
}

impl<'a> Schedule<'a> {
    pub(super) fn new(
        db: &'a Db,
        writer: &'a Writer,
        route: Route,
        place: &'a super::gate::Place,
    ) -> Self {
        Self {
            db,
            writer,
            route,
            scope: &place.scope,
            server: place.server(),
            pairings: None,
        }
    }

    pub(super) async fn current(
        &mut self,
        conn: &mut AnyConnection,
        day: u32,
    ) -> Result<(i64, Key), ApiError> {
        if let Some((id, record)) = sqlx::query_as::<_, (i64, Vec<u8>)>(
            "SELECT id,root_wrapped FROM mesh_day_roots WHERE scope=$1 AND day=$2 AND replaced_at IS NULL",
        )
        .bind(self.scope.name())
        .bind(i64::from(day))
        .fetch_optional(&mut *conn)
        .await?
        {
            return Ok((id, root(self.db,conn,self.scope,day,id,&record).await?));
        }
        if self.pairings.is_none() {
            let peers: Vec<Vec<u8>> =
                sqlx::query_scalar("SELECT pairing FROM mesh_scopes WHERE scope=$1")
                    .bind(self.scope.name())
                    .fetch_all(&mut *conn)
                    .await?;
            self.pairings = Some(peers.iter().map(|p| pairing(p)).collect::<Result<_, _>>()?);
        }
        let key = fresh(
            self.route,
            self.scope,
            day,
            self.pairings.as_deref().unwrap_or_default(),
        )?;
        // Reserve the database identity for the associated data. A placeholder
        // only exists within this transaction, and never contains plaintext.
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO mesh_day_roots(scope,server,day,root_wrapped) VALUES($1,$2,$3,$4) RETURNING id")
            .bind(self.scope.name()).bind(self.server).bind(i64::from(day)).bind(Vec::<u8>::new())
            .fetch_one(&mut *conn).await?;
        let binding = format!("{}:{day}:{id}", self.scope.name());
        let sealed = self.writer.seal("mesh_day_roots", &binding, key.as_slice());
        sqlx::query("UPDATE mesh_day_roots SET root_wrapped=$1 WHERE id=$2")
            .bind(sealed)
            .bind(id)
            .execute(conn)
            .await?;
        Ok((id, key))
    }
}

/// Rewrap the instance seed, device exchanges and day roots in bounded
/// batches. The rotation cursor contains only a table number and public row
/// number. An unpair or a concurrent rewrap always wins over an old read.
pub(crate) async fn reseal(
    db: &Db,
    retiring: &[u32],
    at: &str,
) -> Result<crate::api::seal::rotate::Tally, ApiError> {
    use crate::api::seal::rotate::{Outcome, Tally};
    const BATCH: i64 = 200;
    const TABLES: [(&str, &str, &str); 3] = [
        (
            "mesh_instance_key",
            "SELECT id,CAST(id AS TEXT) AS binding,seed_wrapped FROM mesh_instance_key WHERE id>$1 ORDER BY id LIMIT $2",
            "UPDATE mesh_instance_key SET seed_wrapped=$1 WHERE id=$2 AND seed_wrapped=$3",
        ),
        (
            "mesh_devices",
            "SELECT id,session_key,key_wrapped FROM mesh_devices WHERE id>$1 ORDER BY id LIMIT $2",
            "UPDATE mesh_devices SET key_wrapped=$1 WHERE id=$2 AND key_wrapped=$3",
        ),
        (
            "mesh_day_roots",
            "SELECT id,scope||':'||CAST(day AS TEXT)||':'||CAST(id AS TEXT),root_wrapped
             FROM mesh_day_roots WHERE id>$1 ORDER BY id LIMIT $2",
            "UPDATE mesh_day_roots SET root_wrapped=$1 WHERE id=$2 AND root_wrapped=$3",
        ),
    ];
    let (index, last) = match at.split_once(':') {
        Some((i, n)) => (
            i.parse::<usize>().map_err(ApiError::internal)?,
            n.parse::<i64>().map_err(ApiError::internal)?,
        ),
        None => (0, 0),
    };
    let &(table, select, update) = TABLES.get(index).ok_or_else(unavailable)?;
    let mut conn = db.acquire().await?;
    let rows: Vec<(i64, String, Vec<u8>)> = sqlx::query_as(select)
        .bind(last)
        .bind(BATCH)
        .fetch_all(&mut *conn)
        .await?;
    let mut tally = Tally::default();
    let active = db::ring(db)
        .stored_data_key_on(&mut conn, Purpose::Secrets)
        .await?
        .filter(|(id, _)| !retiring.contains(id))
        .map(|(id, key)| Writer(id, key));
    for (id, binding, record) in &rows {
        if !crypt::header(record).is_ok_and(|h| retiring.contains(&h.key_id)) {
            continue;
        }
        let Some(writer) = &active else {
            tally.add(Outcome::Left);
            continue;
        };
        let Ok(plain) = open(db, &mut conn, table, binding, record).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        sqlx::query(update)
            .bind(writer.seal(table, binding, &plain))
            .bind(*id)
            .bind(record)
            .execute(&mut *conn)
            .await?;
        tally.add(Outcome::Moved);
    }
    tally.next = match rows.last() {
        Some((last, ..)) if rows.len() as i64 == BATCH => Some(format!("{index}:{last}")),
        _ if index + 1 < TABLES.len() => Some(format!("{}:0", index + 1)),
        _ => None,
    };
    Ok(tally)
}
