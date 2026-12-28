//! Persist the federation state machine across workers and restarts. A writer takes the
//! specific host's row before applying a transition. No lock spans a network request.

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::TryStreamExt;
use rchat_fed::{
    call::Origin,
    health::{self, Dir, Event, Gate, Host},
    hello::Peer,
    keys::{self, Jwk, KeySet},
    levels::Service,
    limits::{call::JTI_KEEP, hello},
    negotiate::{Caps, Level, Payload},
    pb::CallHead,
    registry,
};
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;

use crate::db::{self, Db};

/// Advertise the services actually routed by this build. An optional service
/// is added here only when both the handler and its policy checks exist.
pub(super) const SERVICES: [Service; Service::ALL.len()] = Service::ALL;

pub(super) fn local_caps() -> &'static Caps {
    static CAPS: std::sync::OnceLock<Caps> = std::sync::OnceLock::new();
    CAPS.get_or_init(|| {
        let mut features = Vec::new();
        for service in SERVICES {
            for name in service.needs() {
                if !features.iter().any(|level: &Level| level.name == *name) {
                    features.push(Level {
                        name: name.to_string(),
                        level: Payload::level(name),
                        min: 1,
                    });
                }
            }
        }
        if !features
            .iter()
            .any(|level| level.name == rchat_fed::levels::SEALED)
        {
            features.push(Level {
                name: rchat_fed::levels::SEALED.to_string(),
                level: 1,
                min: 1,
            });
        }
        Caps {
            majors: rchat_fed::levels::MAJORS.to_vec(),
            features,
        }
    })
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub health: Host,
    #[serde(default)]
    pub allowed: bool,
    #[serde(default)]
    pub local_rev: u64,
    #[serde(default)]
    pub last_seen: BTreeMap<String, i64>,
    #[serde(default)]
    pub retired_at: BTreeMap<String, i64>,
    pub negotiated: bool,
    #[serde(default)]
    pub sealed_refused: bool,
    pub name: Option<String>,
    pub version: Option<String>,
    pub last_contact: Option<i64>,
    // Only public keys, indexed by locally computed thumbprints.
    public: BTreeMap<String, String>,
    // UTC day, calls received, calls sent. Keep at most seven daily buckets.
    calls: Vec<(i64, i64, i64)>,
}

impl Record {
    pub(super) fn payload(&self, feature: &str) -> Payload {
        match &self.health.caps {
            Some(caps) if self.negotiated => Payload::negotiated(feature, local_caps(), caps),
            _ => Payload::Json,
        }
    }

    pub(super) fn new(host: &str) -> Self {
        Self {
            health: health::fresh(host, None),
            allowed: false,
            local_rev: 0,
            last_seen: BTreeMap::new(),
            retired_at: BTreeMap::new(),
            negotiated: false,
            sealed_refused: false,
            name: None,
            version: None,
            last_contact: None,
            public: BTreeMap::new(),
            calls: Vec::new(),
        }
    }

    pub(super) fn decode(host: &str, value: &str) -> sqlx::Result<Self> {
        let row: Self = serde_json::from_str(value)
            .map_err(|_| sqlx::Error::Protocol("invalid federation state".into()))?;
        if row.health.host != host {
            return Err(sqlx::Error::Protocol(
                "inconsistent federation state".into(),
            ));
        }
        Ok(row)
    }

    fn encode(&self) -> sqlx::Result<String> {
        serde_json::to_string(self)
            .map_err(|_| sqlx::Error::Protocol("could not store federation state".into()))
    }

    pub(super) fn keys(&self) -> KeySet {
        keys::key_set(
            &self
                .public
                .values()
                .map(|public| Jwk {
                    kid: None,
                    public: public.clone(),
                })
                .collect::<Vec<_>>(),
        )
        .unwrap_or_default()
    }

    pub(super) fn current(&self, kid: &str) -> bool {
        self.health
            .keys
            .get(kid)
            .is_some_and(|k| k.call && !k.retired && !k.seal_only && k.omitted_since.is_none())
    }

    pub(super) fn pending(&self, kid: &str) -> bool {
        self.health
            .pending_keys
            .as_ref()
            .is_some_and(|pending| pending.iter().any(|k| k == kid))
    }

    fn proofs(&self) -> Vec<String> {
        self.health
            .keys
            .iter()
            .filter(|(kid, key)| key.proven && self.current(kid))
            .map(|(kid, _)| kid.clone())
            .collect()
    }

    /// Accept only the signer of the answer to this administrator's own challenge.
    /// A concurrent block or a recovered link must win over the stale action.
    pub(super) fn trust(&mut self, mut peer: Peer, served: &KeySet, now: i64) -> bool {
        let kid = peer.hello.signer.clone();
        if !self.pending(&kid)
            || self.health.blocked.is_some()
            || !served.contains_key(&kid)
            || (!self.health.keys.contains_key(&kid)
                && self.health.keys.len() >= rchat_fed::limits::keys::REMEMBERED_MAX)
        {
            return false;
        }
        self.health.pending_proven = vec![health::PendingProven {
            kid: kid.clone(),
            at: now,
        }];
        self.apply(Event::Op(health::Op::Trust(kid.clone())), now);
        // Trust is for one selected key, never all of its endorsements.
        peer.endorsements.clear();
        self.hello(peer, served, Dir::Out, now);
        self.current(&kid) && self.health.pending_keys.is_none()
    }

    pub(super) fn counts(&self, now: i64) -> (i64, i64) {
        self.calls
            .iter()
            .filter(|(d, _, _)| *d > now.div_euclid(86_400) - 7)
            .fold((0, 0), |(a, b), (_, received, sent)| {
                (a + received, b + sent)
            })
    }

    pub(super) fn contact(&mut self, dir: Dir, now: i64) {
        let day = now.div_euclid(86_400);
        let latest = self.last_contact.unwrap_or(now).max(now);
        let oldest = latest.div_euclid(86_400) - 7;
        self.calls.retain(|(d, _, _)| *d > oldest);
        if day > oldest {
            let index = self
                .calls
                .binary_search_by_key(&day, |(d, _, _)| *d)
                .unwrap_or_else(|index| {
                    self.calls.insert(index, (day, 0, 0));
                    index
                });
            let (_, received, sent) = &mut self.calls[index];
            match dir {
                Dir::In => *received += 1,
                Dir::Out => *sent += 1,
            }
        }
        self.last_contact = Some(latest);
    }

    pub(super) fn apply(&mut self, event: Event, now: i64) {
        if let Event::InOk { kid, .. } = &event {
            self.seen(kid, now);
        }
        self.health = health::step(&self.health, &event, now, local_caps());
        self.track_retirements(now);
    }

    fn seen(&mut self, kid: &str, now: i64) {
        let at = self.last_seen.entry(kid.to_owned()).or_insert(now);
        *at = (*at).max(now);
    }

    fn track_retirements(&mut self, now: i64) {
        for (kid, rec) in &self.health.keys {
            if rec.retired {
                self.retired_at.entry(kid.clone()).or_insert(now);
            } else {
                self.retired_at.remove(kid);
            }
        }
    }

    pub(super) fn hello(&mut self, mut peer: Peer, served: &KeySet, dir: Dir, now: i64) {
        let mut current = self.keys();
        current.retain(|kid, _| self.current(kid));
        peer.hello.endorsed = keys::endorsed_keys(
            &current,
            served,
            &peer.endorsements,
            &format!("https://{}", self.health.host),
        )
        .into_iter()
        .collect();
        // Only an answer to our own challenge attests to their policy for us.
        // An inbound Hello must not remove their outbound pause or circuit.
        let signer = peer.hello.signer.clone();
        let mut next = health::step(
            &self.health,
            &Event::HelloOk(Box::new(peer.hello)),
            now,
            local_caps(),
        );
        if next.pending_keys.is_none() {
            if dir == Dir::In {
                next.their_policy.clone_from(&self.health.their_policy);
                next.their_pause.clone_from(&self.health.their_pause);
                next.their_identity = self.health.their_identity;
                next.circuit = self.health.circuit;
                next.unauth_at = self.health.unauth_at;
                // A caller already offsets its iat for our clock. Its inbound
                // timestamp is not a measurement of the peer's own clock.
                next.skew = self.health.skew;
                next.next_hello = self.health.next_hello.min(next.next_hello);
                if next.hello_rev != self.health.hello_rev || next.id != self.health.id {
                    next.next_hello = now;
                }
            } else {
                self.sealed_refused = peer.sealed_refused;
            }
            self.negotiated |= next.hello_rev != 0;
            self.name = Some(peer.name);
            self.version = Some(peer.version);
            self.seen(&signer, now);
            for (kid, key) in served {
                if next.keys.contains_key(kid) {
                    self.public
                        .insert(kid.to_owned(), URL_SAFE_NO_PAD.encode(key.encode()));
                }
            }
        }
        self.health = next;
        self.track_retirements(now);
        self.contact(dir, now);
    }
}

pub(super) async fn read(db: &Db, host: &str) -> sqlx::Result<Option<Record>> {
    sqlx::query_scalar::<_, String>("SELECT record FROM fed_hosts WHERE host=$1")
        .bind(host)
        .fetch_optional(db)
        .await?
        .map(|raw| Record::decode(host, &raw))
        .transpose()
}

/// Check the entire envelope against the operator's list on the same
/// connection as the mailbox write. Unknown hosts are not on the list.
pub(crate) async fn hosts_listed(
    conn: &mut AnyConnection,
    hosts: &BTreeSet<&str>,
) -> sqlx::Result<bool> {
    if hosts.is_empty() {
        return Ok(true);
    }
    let sql = format!(
        "SELECT host,record FROM fed_hosts WHERE host IN ({})",
        crate::api::placeholders(1, hosts.len())
    );
    let mut query = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(sql));
    for host in hosts {
        query = query.bind(*host);
    }
    let records = query.fetch_all(conn).await?;
    if records.len() != hosts.len() {
        return Ok(false);
    }
    for (host, raw) in records {
        if !Record::decode(&host, &raw)?.allowed {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Only a key that signed for both hosts links them. Public instance ids
/// and other keys advertised in a Hello cannot impose a sibling's block.
pub(super) async fn sibling_gate(
    db: &Db,
    row: &Record,
    svc: Service,
    dir: Dir,
    now: i64,
) -> sqlx::Result<Gate> {
    if row.health.keys.is_empty() {
        return Ok(Gate::Go);
    }
    let mut records = sqlx::query_as::<_, (String, String)>(
        "SELECT host, record FROM fed_hosts WHERE host IN (
            SELECT other.host FROM fed_call_proofs AS own
            JOIN fed_call_proofs AS other ON own.kid=other.kid
            WHERE own.host=$1 AND other.host<>$1)",
    )
    .bind(&row.health.host)
    .fetch(db);
    while let Some((host, value)) = records.try_next().await? {
        let other = Record::decode(&host, &value)?;
        if !registry::are_siblings(&row.health, &other.health) {
            continue;
        }
        let gate = registry::sibling_gate(Gate::Go, [&other.health], svc, dir, now);
        if !gate.go() {
            return Ok(gate);
        }
    }
    Ok(Gate::Go)
}

/// An atomic upsert locks the existing record on PostgreSQL. SQLite has already
/// acquired the write lock. An unreadable record must never reset an operator block.
pub(super) async fn edit(
    conn: &mut AnyConnection,
    host: &str,
    now: i64,
    change: impl FnOnce(&mut Record),
) -> sqlx::Result<Record> {
    let raw = sqlx::query_scalar::<_, String>(
        "INSERT INTO fed_hosts(host,record,updated_at) VALUES($1,$2,$3)
         ON CONFLICT(host) DO UPDATE SET updated_at=excluded.updated_at RETURNING record",
    )
    .bind(host)
    .bind(Record::new(host).encode()?)
    .bind(now)
    .fetch_one(&mut *conn)
    .await?;
    let mut row = Record::decode(host, &raw)?;
    let before = row.proofs();
    change(&mut row);
    let after = row.proofs();
    if before != after {
        sqlx::query("DELETE FROM fed_call_proofs WHERE host=$1")
            .bind(host)
            .execute(&mut *conn)
            .await?;
        for kid in after {
            sqlx::query("INSERT INTO fed_call_proofs(host,kid) VALUES($1,$2)")
                .bind(host)
                .bind(kid)
                .execute(&mut *conn)
                .await?;
        }
    }
    sqlx::query("UPDATE fed_hosts SET record=$2 WHERE host=$1")
        .bind(host)
        .bind(row.encode()?)
        .execute(&mut *conn)
        .await?;
    Ok(row)
}

pub(super) async fn change(
    db: &Db,
    origin: &Origin,
    now: i64,
    update: impl FnOnce(&mut Record),
) -> sqlx::Result<Record> {
    let mut tx = db::begin_write(db).await?;
    let row = edit(&mut tx, origin.authority(), now, update).await?;
    tx.commit().await?;
    Ok(row)
}

pub(super) async fn claim(db: &Db, head: &CallHead, now: i64) -> sqlx::Result<bool> {
    let mut tx = db::begin_write(db).await?;
    sqlx::query("DELETE FROM fed_replays WHERE expires_at < $1")
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let inserted = sqlx::query(
        "INSERT INTO fed_replays(origin,jti,expires_at) VALUES ($1,$2,$3)
         ON CONFLICT(origin,jti) DO NOTHING",
    )
    .bind(&head.iss)
    .bind(URL_SAFE_NO_PAD.encode(&head.jti))
    .bind(head.exp.saturating_add(JTI_KEEP))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(inserted == 1)
}

pub(super) fn origin(host: &str) -> Option<Origin> {
    if host.len() > hello::ORIGIN_MAX {
        return None;
    }
    Origin::accept(&format!("https://{host}"), &rchat_fed::call::Ports::Any).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use rchat_fed::health::{KeyRec, Op, Why};

    #[tokio::test]
    async fn sibling_blocks_require_two_current_proofs_and_retirement_severs_the_link() {
        let (state, path) = temp_state("fed_siblings").await;
        let first = origin("one.example").unwrap();
        let second = origin("two.example").unwrap();
        let now = state.clock.unix();
        let key = "shared".to_owned();
        let seen = Event::InOk {
            svc: Service::Letters,
            kid: key.clone(),
        };
        change(&state.db, &first, now, |row| {
            row.apply(seen.clone(), now);
            row.apply(Event::Op(Op::BlockIn), now);
        })
        .await
        .unwrap();
        let listed = change(&state.db, &second, now, |row| {
            row.health.keys.insert(
                key.clone(),
                KeyRec {
                    first: now,
                    call: true,
                    retired: false,
                    proven: false,
                    seal_only: false,
                    omitted_since: None,
                },
            );
        })
        .await
        .unwrap();
        assert!(
            sibling_gate(&state.db, &listed, Service::Letters, Dir::In, now)
                .await
                .unwrap()
                .go()
        );
        let proven = change(&state.db, &second, now, |row| row.apply(seen, now))
            .await
            .unwrap();
        assert_eq!(
            sibling_gate(&state.db, &proven, Service::Letters, Dir::In, now)
                .await
                .unwrap(),
            Gate::No {
                why: Why::Blocked,
                until: None
            }
        );
        assert!(
            sibling_gate(&state.db, &proven, Service::Letters, Dir::Out, now)
                .await
                .unwrap()
                .go()
        );
        change(&state.db, &first, now, |row| {
            row.apply(Event::Op(Op::Distrust(key)), now)
        })
        .await
        .unwrap();
        assert!(
            sibling_gate(&state.db, &proven, Service::Letters, Dir::In, now)
                .await
                .unwrap()
                .go()
        );
        done(state, path).await;
    }
}
