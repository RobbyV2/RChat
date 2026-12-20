//! Account secrets. They are only ever stored sealed under the `secrets` data key, each record
//! bound to its account, its kind and its row, so a record copied anywhere else does not open.

use sqlx::AnyConnection;
use zeroize::Zeroizing;

use super::{Db, Outcome, Purpose, Ring, Sealer, Tally, header, open_or_on};

/// The largest sealed record kept or opened.
pub const MAX_RECORD: usize = 8192;
const BATCH: i64 = 500;
const PENDING_TABLE: &str = "auth_pending";
const PENDING_COLUMN: &str = "data";
const FACTOR_TABLE: &str = "account_factors";
const FACTOR_COLUMN: &str = "secret";

/// Where an account secret lives.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Slot<'a> {
    /// The answer to a successful refresh, retained for one retry window.
    Refresh { key: &'a str },
    /// Provider signing key, bound to its public key thumbprint.
    OAuth { kid: &'a str },
    /// Pairwise account identifier key, bound to its permanent version.
    Pairwise { version: u32 },
    /// The key of an authenticator (`account_factors` row `id`).
    Authenticator { uid: i64, id: i64 },
    /// The data of a step in progress (`auth_pending`), under its stored key `id`.
    Pending {
        uid: i64,
        id: &'a str,
        kind: &'a str,
    },
}

impl Slot<'_> {
    fn location(self) -> (&'static str, &'static str, String) {
        match self {
            Slot::Refresh { key } => ("grant_tokens", "successor", key.to_owned()),
            Slot::OAuth { kid } => ("oauth_keys", "private", kid.to_owned()),
            Slot::Pairwise { version } => ("pairwise_keys", "key", version.to_string()),
            Slot::Authenticator { uid, id } => {
                (FACTOR_TABLE, FACTOR_COLUMN, format!("{uid}:totp:{id}"))
            }
            Slot::Pending { uid, id, kind } => {
                (PENDING_TABLE, PENDING_COLUMN, format!("{uid}:{kind}:{id}"))
            }
        }
    }

    fn max_record(self) -> usize {
        // A returned ID token can include the roles of several selected
        // servers. Pending steps and other account secrets keep their bound.
        match self {
            Self::Refresh { .. } => 512 * 1024,
            _ => MAX_RECORD,
        }
    }

    /// `data` sealed for this slot. Fails when no key seals secrets here or the data is too long.
    pub(crate) fn seal(self, sealer: &Sealer, data: &str) -> anyhow::Result<Vec<u8>> {
        let (table, column, binding) = self.location();
        anyhow::ensure!(
            data.len() + 128 <= self.max_record(),
            "an account secret is too long"
        );
        sealer
            .seal(table, column, &binding, data)
            .ok_or_else(|| anyhow::anyhow!("no key seals account secrets"))
    }

    /// The data of `record`, sealed for this slot. Fails for a record of another slot, and for
    /// one whose key this process does not hold.
    pub(crate) async fn open(
        self,
        ring: &Ring,
        conn: &mut AnyConnection,
        record: Vec<u8>,
    ) -> anyhow::Result<Zeroizing<String>> {
        let (table, column, binding) = self.location();
        anyhow::ensure!(
            record.len() <= self.max_record(),
            "an account secret is too long"
        );
        open_or_on(
            ring,
            conn,
            table,
            column,
            &binding,
            Some(record),
            String::new(),
        )
        .await
    }
}

/// The key id a sealed record names, for the log line of a record that does not open.
pub(crate) fn key_id(record: &[u8]) -> Option<u32> {
    header(record).ok().map(|h| h.key_id)
}

/// Seals a batch of the steps in progress a key of `retiring` sealed again under the active
/// `secrets` key, after the row `at`.
pub(crate) async fn reseal_pending(db: &Db, retiring: &[u32], at: &str) -> anyhow::Result<Tally> {
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let conn = &mut *conn;
    let rows: Vec<(String, Option<i64>, String, Vec<u8>)> = sqlx::query_as(
        "SELECT id, uid, kind, data_sealed FROM auth_pending WHERE id > $1 ORDER BY id LIMIT $2",
    )
    .bind(at)
    .bind(BATCH)
    .fetch_all(&mut *conn)
    .await?;
    let sealer = Sealer(ring.stored_data_key_on(conn, Purpose::Secrets).await?);
    let mut tally = Tally::default();
    for (id, uid, kind, record) in &rows {
        if !key_id(record).is_some_and(|k| retiring.contains(&k)) {
            continue;
        }
        let slot = Slot::Pending {
            uid: uid.unwrap_or(0),
            id,
            kind,
        };
        let Ok(plain) = slot.open(&ring, conn, record.clone()).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Sealer(active) = &sealer;
        if !active.as_ref().is_some_and(|(k, _)| !retiring.contains(k)) {
            tally.add(Outcome::Left);
            continue;
        }
        sqlx::query("UPDATE auth_pending SET data_sealed = $1 WHERE id = $2 AND data_sealed = $3")
            .bind(slot.seal(&sealer, &plain)?)
            .bind(id)
            .bind(record)
            .execute(&mut *conn)
            .await?;
        tally.add(Outcome::Moved);
    }
    tally.next = match rows.last() {
        Some((last, ..)) if rows.len() as i64 == BATCH => Some(last.clone()),
        _ => None,
    };
    Ok(tally)
}

/// Seals a batch of the authenticator keys a key of `retiring` sealed again under the active
/// `secrets` key, after the row `at`.
pub(crate) async fn reseal_factors(db: &Db, retiring: &[u32], at: &str) -> anyhow::Result<Tally> {
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let conn = &mut *conn;
    let rows: Vec<(i64, i64, Vec<u8>)> = sqlx::query_as(
        "SELECT id, uid, secret_sealed FROM account_factors WHERE id > $1 AND secret_sealed IS NOT NULL ORDER BY id LIMIT $2",
    )
    .bind(at.parse::<i64>().unwrap_or(0))
    .bind(BATCH)
    .fetch_all(&mut *conn)
    .await?;
    let sealer = Sealer(ring.stored_data_key_on(conn, Purpose::Secrets).await?);
    let mut tally = Tally::default();
    for (id, uid, record) in &rows {
        if !key_id(record).is_some_and(|k| retiring.contains(&k)) {
            continue;
        }
        let slot = Slot::Authenticator { uid: *uid, id: *id };
        let Ok(plain) = slot.open(&ring, conn, record.clone()).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Sealer(active) = &sealer;
        if !active.as_ref().is_some_and(|(k, _)| !retiring.contains(k)) {
            tally.add(Outcome::Left);
            continue;
        }
        sqlx::query(
            "UPDATE account_factors SET secret_sealed = $1 WHERE id = $2 AND secret_sealed = $3",
        )
        .bind(slot.seal(&sealer, &plain)?)
        .bind(id)
        .bind(record)
        .execute(&mut *conn)
        .await?;
        tally.add(Outcome::Moved);
    }
    tally.next = match rows.last() {
        Some((last, ..)) if rows.len() as i64 == BATCH => Some(last.to_string()),
        _ => None,
    };
    Ok(tally)
}

/// Provider signing and pairwise keys participate in the same rotation as
/// authenticators, including the compare-and-swap against the old record.
pub(crate) async fn reseal_provider(
    db: &Db,
    retiring: &[u32],
    at: &str,
    pairwise: bool,
) -> anyhow::Result<Tally> {
    let ring = crate::db::ring(db);
    let mut conn = db.acquire().await?;
    let conn = &mut *conn;
    let (select, update) = if pairwise {
        (
            "SELECT CAST(version AS TEXT) AS binding,key_sealed FROM pairwise_keys WHERE CAST(version AS TEXT)>$1 ORDER BY binding LIMIT $2",
            "UPDATE pairwise_keys SET key_sealed=$1 WHERE CAST(version AS TEXT)=$2 AND key_sealed=$3",
        )
    } else {
        (
            "SELECT kid,private_sealed FROM oauth_keys WHERE kid>$1 AND private_sealed IS NOT NULL ORDER BY kid LIMIT $2",
            "UPDATE oauth_keys SET private_sealed=$1 WHERE kid=$2 AND private_sealed=$3",
        )
    };
    let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(select)
        .bind(at)
        .bind(BATCH)
        .fetch_all(&mut *conn)
        .await?;
    let sealer = Sealer(ring.stored_data_key_on(conn, Purpose::Secrets).await?);
    let mut tally = Tally::default();
    for (binding, record) in &rows {
        if !key_id(record).is_some_and(|k| retiring.contains(&k)) {
            continue;
        }
        let slot = if pairwise {
            Slot::Pairwise {
                version: binding.parse()?,
            }
        } else {
            Slot::OAuth { kid: binding }
        };
        let Ok(plain) = slot.open(&ring, conn, record.clone()).await else {
            tally.add(Outcome::Lost);
            continue;
        };
        let Sealer(active) = &sealer;
        if !active.as_ref().is_some_and(|(k, _)| !retiring.contains(k)) {
            tally.add(Outcome::Left);
            continue;
        }
        sqlx::query(update)
            .bind(slot.seal(&sealer, &plain)?)
            .bind(binding)
            .bind(record)
            .execute(&mut *conn)
            .await?;
        tally.add(Outcome::Moved);
    }
    if rows.len() as i64 == BATCH {
        tally.next = rows.last().map(|r| r.0.clone());
    }
    Ok(tally)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};

    #[tokio::test]
    async fn a_record_opens_only_in_its_own_slot() {
        let (state, path) = temp_state("account_slot").await;
        let ring = crate::db::ring(&state.db);
        let sealer = Sealer::of(&state.db).await.expect("sealer");
        let slot = Slot::Pending {
            uid: 4,
            id: "h:a",
            kind: "second_factor",
        };
        let record = slot.seal(&sealer, "the first proof").expect("sealed");
        assert!(!String::from_utf8_lossy(&record).contains("the first proof"));
        let mut conn = state.db.acquire().await.expect("conn");
        for other in [
            Slot::Pending {
                uid: 5,
                id: "h:a",
                kind: "second_factor",
            },
            Slot::Pending {
                uid: 4,
                id: "h:b",
                kind: "second_factor",
            },
            Slot::Pending {
                uid: 4,
                id: "h:a",
                kind: "totp_enrol",
            },
        ] {
            assert!(other.open(&ring, &mut conn, record.clone()).await.is_err());
        }
        let mut elsewhere = record.clone();
        elsewhere[2..6].copy_from_slice(&999_999u32.to_be_bytes());
        assert!(slot.open(&ring, &mut conn, elsewhere).await.is_err());
        assert_eq!(key_id(&record), header(&record).ok().map(|h| h.key_id));
        assert_eq!(
            slot.open(&ring, &mut conn, record)
                .await
                .expect("opens")
                .as_str(),
            "the first proof"
        );
        assert!(slot.seal(&sealer, &"x".repeat(MAX_RECORD)).is_err());
        assert!(slot.seal(&Sealer(None), "data").is_err());
        drop(conn);
        done(state, path).await;
    }
}
