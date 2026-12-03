//! The automations of each server as the shared rules compile them, read again when the server's
//! `automations_version` moves: at once on this copy, through `automations_changed` on every other
//! copy, and after at most `STALE` whatever reached it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use rchat_automation::model::Automation;
use rchat_automation::validate::{self, Caps, Compiled};
use sqlx::{AnyConnection, Row};
use tokio::time::Instant;

use crate::db::Db;

/// How long a server's compiled automations are used before their version is read again.
pub const STALE: Duration = Duration::from_secs(5);

/// Where an automation stands, as `automations.status` keeps it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Ok,
    /// Its owner lacks a right it needs, is held or is gone.
    PausedOwner,
    /// It posted past its bucket in each of five minutes in a row.
    PausedRate,
    /// Its body no longer passes the shared rules.
    Invalid,
    /// A status this build doesn't know: it doesn't run.
    Unknown,
}

impl Status {
    pub fn parse(s: &str) -> Status {
        match s {
            "ok" => Status::Ok,
            "paused_owner" => Status::PausedOwner,
            "paused_rate" => Status::PausedRate,
            "invalid" => Status::Invalid,
            _ => Status::Unknown,
        }
    }
}

/// One automation of a server.
pub struct Entry {
    pub id: i64,
    pub owner: Option<String>,
    pub enabled: bool,
    pub status: Status,
    /// The automation and its compiled form; `None` when the shared rules refuse it now.
    pub rules: Option<(Automation, Compiled)>,
}

impl Entry {
    /// Whether it may run at all: switched on, `ok` and valid.
    pub fn live(&self) -> Option<(&Automation, &Compiled)> {
        match (self.enabled, self.status, &self.rules) {
            (true, Status::Ok, Some((a, c))) => Some((a, c)),
            _ => None,
        }
    }

    /// Whether Pause all leaves it running.
    pub fn locked(&self) -> bool {
        self.rules.as_ref().is_some_and(|(a, _)| a.options.locked)
    }
}

/// The automations of one server, in id order.
pub struct Rules {
    pub version: i64,
    /// Pause all.
    pub paused: bool,
    pub automations: Vec<Entry>,
}

impl Rules {
    pub fn get(&self, id: i64) -> Option<&Entry> {
        self.automations.iter().find(|e| e.id == id)
    }

    /// The bits of the events its automations listen to. Guards run in the send and join paths
    /// and take no jobs.
    fn mask(&self) -> u32 {
        self.automations
            .iter()
            .filter_map(Entry::live)
            .filter(|(_, c)| !c.guard)
            .fold(0, |m, (_, c)| m | c.event)
    }
}

/// The event masks of the servers with automations, and their union.
#[derive(Default)]
struct Masks {
    by: HashMap<String, u32>,
    all: u32,
}

impl Masks {
    fn of(by: HashMap<String, u32>) -> Masks {
        let all = by.values().fold(0, |a, m| a | m);
        Masks { by, all }
    }
}

#[derive(Default)]
pub struct Cache {
    masks: ArcSwap<Masks>,
    servers: Mutex<HashMap<String, (Instant, Arc<Rules>)>>,
}

impl Cache {
    /// Whether an automation of `server` listens to the trigger `kind`, without a lock or the
    /// database. A producer asks before it calls `produce::event`.
    pub fn wants(&self, server: &str, kind: &str) -> bool {
        let Some(bit) = validate::event_bit(kind) else {
            return false;
        };
        self.masks
            .load()
            .by
            .get(server)
            .is_some_and(|mask| mask & bit != 0)
    }

    /// Whether an automation of any server listens to the trigger `kind`.
    pub fn any(&self, kind: &str) -> bool {
        let Some(bit) = validate::event_bit(kind) else {
            return false;
        };
        self.masks.load().all & bit != 0
    }

    /// Drops what is kept of `server`, after a change on this copy or another.
    pub fn forget(&self, server: &str) {
        self.servers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(server);
    }

    pub fn forget_all(&self) {
        self.servers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn set_mask(&self, server: &str, mask: u32) {
        let now = self.masks.load();
        if now.by.get(server).copied().unwrap_or(0) == mask {
            return;
        }
        let mut next = HashMap::clone(&now.by);
        match mask {
            0 => next.remove(server),
            m => next.insert(server.to_string(), m),
        };
        self.masks.store(Arc::new(Masks::of(next)));
    }

    /// Reads the event mask of every server.
    pub async fn load_masks(&self, db: &Db) -> sqlx::Result<()> {
        let rows = sqlx::query(
            "SELECT server, events FROM automations WHERE enabled <> 0 AND guard = 0 AND status = 'ok'",
        )
        .fetch_all(db)
        .await?;
        let mut masks = HashMap::<String, u32>::new();
        for r in &rows {
            let bits: i64 = r.try_get(1)?;
            *masks.entry(r.try_get(0)?).or_default() |= bits as u32;
        }
        self.masks.store(Arc::new(Masks::of(masks)));
        Ok(())
    }

    /// Reads the event mask of `server` again.
    pub async fn reload_mask(&self, db: &Db, server: &str) -> sqlx::Result<()> {
        let rows = sqlx::query("SELECT events FROM automations WHERE server = $1 AND enabled <> 0 AND guard = 0 AND status = 'ok'")
            .bind(server)
            .fetch_all(db)
            .await?;
        let mut mask = 0u32;
        for r in &rows {
            mask |= r.try_get::<i64, _>(0)? as u32;
        }
        self.set_mask(server, mask);
        Ok(())
    }

    /// The automations of `server`, read on `conn` when what is kept is older than `STALE` and
    /// its version moved. `None` for a server that is gone.
    pub async fn rules(
        &self,
        conn: &mut AnyConnection,
        caps: &Caps,
        server: &str,
    ) -> sqlx::Result<Option<Arc<Rules>>> {
        let kept = self
            .servers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(server)
            .cloned();
        if let Some((at, rules)) = &kept
            && at.elapsed() < STALE
        {
            return Ok(Some(rules.clone()));
        }
        let Some(row) = sqlx::query(
            "SELECT automations_version, automations_paused FROM servers WHERE name = $1",
        )
        .bind(server)
        .fetch_optional(&mut *conn)
        .await?
        else {
            self.forget(server);
            return Ok(None);
        };
        let (version, paused): (i64, bool) = (row.try_get(0)?, row.try_get::<i64, _>(1)? != 0);
        let rules = match kept {
            Some((_, rules)) if rules.version == version && rules.paused == paused => rules,
            Some(_) | None => Arc::new(load(conn, caps, server, version, paused).await?),
        };
        self.set_mask(server, rules.mask());
        self.servers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.to_string(), (Instant::now(), rules.clone()));
        Ok(Some(rules))
    }
}

async fn load(
    conn: &mut AnyConnection,
    caps: &Caps,
    server: &str,
    version: i64,
    paused: bool,
) -> sqlx::Result<Rules> {
    let rows = sqlx::query(
        "SELECT id, owner, enabled, status, body FROM automations WHERE server = $1 ORDER BY id",
    )
    .bind(server)
    .fetch_all(&mut *conn)
    .await?;
    let mut automations = Vec::with_capacity(rows.len());
    for r in &rows {
        let body: String = r.try_get(4)?;
        let rules = serde_json::from_str::<Automation>(&body)
            .ok()
            .and_then(|a| validate::validate(&a, caps).ok().map(|c| (a, c)));
        automations.push(Entry {
            id: r.try_get(0)?,
            owner: r.try_get(1)?,
            enabled: r.try_get::<i64, _>(2)? != 0,
            status: Status::parse(&r.try_get::<String, _>(3)?),
            rules,
        });
    }
    Ok(Rules {
        version,
        paused,
        automations,
    })
}
