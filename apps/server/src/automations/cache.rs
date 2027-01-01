//! The automations of each server as the shared rules compile them, read again when the server's
//! `automations_version` moves: at once on this copy, through `automations_changed` on every other
//! copy, and after at most `STALE` whatever reached it.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use arc_swap::ArcSwap;
use rchat_automation::eval::Id;
use rchat_automation::model::Automation;
use rchat_automation::validate::{self, Caps, Compiled, GuardSet};
use sqlx::{AnyConnection, Row};
use tokio::time::Instant;

use crate::db::Db;

/// How long a server's compiled automations are used before their version is read again.
pub const STALE: Duration = Duration::from_secs(5);

/// The bit of a server's mask that says it has a guard switched on.
const GUARDS: u32 = 1 << 31;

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
    /// Stored as a guard: it runs in the send or join path.
    pub guard: bool,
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
    /// One scan over the keywords and patterns of its live guards.
    pub guards: Option<GuardSet>,
    /// Live guards the set leaves out: with them it passes the server's limits.
    pub over: Vec<i64>,
    /// The version of the shared rules its guard set was last timed with.
    pub timed_with: Option<String>,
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
            .fold(0, |m, (_, c)| match c.guard {
                true => m | GUARDS,
                false => m | c.event,
            })
    }

    /// The live guards of `trigger` (`message_sent` or `member_joined`) that run now, in id
    /// order: Pause all leaves only the locked ones.
    pub fn guards(&self, trigger: &str) -> Vec<(i64, &Automation, &Compiled)> {
        self.automations
            .iter()
            .filter(|e| !self.paused || e.locked())
            .filter_map(|e| e.live().map(|(a, c)| (e.id, a, c)))
            .filter(|(id, a, c)| c.guard && a.trigger.name() == trigger && !self.over.contains(id))
            .collect()
    }
}

/// The guard set of `automations` (each with its id), within `caps`: the ones that would take
/// it past the limits, in id order, are left out and listed.
pub fn guard_set(automations: &[(i64, &Automation)], caps: &Caps) -> (Option<GuardSet>, Vec<i64>) {
    fn pairs<'a>(list: &[(i64, &'a Automation)]) -> Vec<(Id, &'a Automation)> {
        list.iter().map(|(id, a)| (Id::Num(*id), *a)).collect()
    }
    let has = |set: &GuardSet| set.keyword_entries() > 0 || !set.patterns().is_empty();
    if let Ok(set) = GuardSet::of(&pairs(automations), caps) {
        return (has(&set).then_some(set), Vec::new());
    }
    let mut kept: Vec<(i64, &Automation)> = Vec::new();
    let mut over = Vec::new();
    for (id, a) in automations {
        kept.push((*id, a));
        if GuardSet::of(&pairs(&kept), caps).is_err() {
            kept.pop();
            over.push(*id);
        }
    }
    let set = GuardSet::of(&pairs(&kept), caps).ok().filter(has);
    (set, over)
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
    /// Whether `server` has a guard switched on, without a lock or the database. The send and
    /// join paths ask before they read anything.
    pub fn has_guards(&self, server: &str) -> bool {
        self.masks
            .load()
            .by
            .get(server)
            .is_some_and(|mask| mask & GUARDS != 0)
    }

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

    /// The servers with an automation that listens to the trigger `kind`.
    pub fn listening(&self, kind: &str) -> Vec<String> {
        let Some(bit) = validate::event_bit(kind) else {
            return Vec::new();
        };
        self.masks
            .load()
            .by
            .iter()
            .filter(|(_, mask)| *mask & bit != 0)
            .map(|(server, _)| server.clone())
            .collect()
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
        if self.masks.load().by.get(server).copied().unwrap_or(0) == mask {
            return;
        }
        // A simultaneous refresh of another server must survive this update.
        self.masks.rcu(|now| {
            let mut next = now.by.clone();
            match mask {
                0 => next.remove(server),
                m => next.insert(server.to_string(), m),
            };
            Masks::of(next)
        });
    }

    /// Reads the event mask of every server.
    pub async fn load_masks(&self, db: &Db) -> sqlx::Result<()> {
        let rows = sqlx::query(
            "SELECT server, events, guard FROM automations WHERE enabled <> 0 AND status = 'ok'",
        )
        .fetch_all(db)
        .await?;
        let mut masks = HashMap::<String, u32>::new();
        for r in &rows {
            *masks.entry(r.try_get(0)?).or_default() |= stored_bits(r, 1)?;
        }
        self.masks.store(Arc::new(Masks::of(masks)));
        Ok(())
    }

    /// Reads the event mask of `server` again.
    pub async fn reload_mask(&self, db: &Db, server: &str) -> sqlx::Result<()> {
        let rows = sqlx::query(
            "SELECT events, guard FROM automations WHERE server = $1 AND enabled <> 0 AND status = 'ok'",
        )
        .bind(server)
        .fetch_all(db)
        .await?;
        let mut mask = 0u32;
        for r in &rows {
            mask |= stored_bits(r, 0)?;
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
            "SELECT automations_version, automations_paused, guards_timed_with FROM servers WHERE name = $1",
        )
        .bind(server)
        .fetch_optional(&mut *conn)
        .await?
        else {
            self.forget(server);
            return Ok(None);
        };
        let (version, paused): (i64, bool) = (row.try_get(0)?, row.try_get::<i64, _>(1)? != 0);
        let timed_with: Option<String> = row.try_get(2)?;
        let rules = match kept {
            Some((_, rules))
                if rules.version == version
                    && rules.paused == paused
                    && rules.timed_with == timed_with =>
            {
                rules
            }
            Some(_) | None => {
                Arc::new(load(conn, caps, server, version, paused, timed_with).await?)
            }
        };
        self.set_mask(server, rules.mask());
        self.servers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(server.to_string(), (Instant::now(), rules.clone()));
        Ok(Some(rules))
    }
}

/// The mask bits of one stored automation (its `events` and `guard` columns from `at`): a
/// guard's are `GUARDS`, since it takes no jobs.
fn stored_bits(r: &sqlx::any::AnyRow, at: usize) -> sqlx::Result<u32> {
    Ok(match r.try_get::<i64, _>(at + 1)? != 0 {
        true => GUARDS,
        false => r.try_get::<i64, _>(at)? as u32,
    })
}

async fn load(
    conn: &mut AnyConnection,
    caps: &Caps,
    server: &str,
    version: i64,
    paused: bool,
    timed_with: Option<String>,
) -> sqlx::Result<Rules> {
    let rows = sqlx::query(
        "SELECT id, owner, enabled, status, body, guard FROM automations WHERE server = $1 ORDER BY id",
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
            guard: r.try_get::<i64, _>(5)? != 0,
            status: Status::parse(&r.try_get::<String, _>(3)?),
            rules,
        });
    }
    let live: Vec<(i64, &Automation)> = automations
        .iter()
        .filter_map(|e| e.live().map(|(a, c)| (e.id, a, c)))
        .filter(|(_, _, c)| c.guard)
        .map(|(id, a, _)| (id, a))
        .collect();
    let (guards, over) = guard_set(&live, caps);
    Ok(Rules {
        version,
        paused,
        automations,
        guards,
        over,
        timed_with,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simultaneous_mask_refreshes_keep_the_other_servers_listening() {
        let cache = Cache::default();
        let event = validate::event_bit("message_sent").expect("event");
        let ready = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for n in 0..8 {
                let name = format!("server{n}");
                let (cache, ready) = (&cache, &ready);
                scope.spawn(move || {
                    ready.wait();
                    cache.set_mask(&name, event | GUARDS);
                });
            }
        });
        assert_eq!(cache.listening("message_sent").len(), 8);
        for n in 0..8 {
            let name = format!("server{n}");
            assert!(cache.has_guards(&name));
            assert!(cache.wants(&name, "message_sent"));
            cache.set_mask(&name, 0);
        }
        assert!(!cache.any("message_sent"));
    }
}
