//! Plugin sets across copies. Each copy reports its plugin-set hash and the plugins it runs in
//! the copies list. During a rollout copies run different sets, so:
//!
//! - a plugin **takes effect** on the site only once every live copy runs it: a plugin new to
//!   the site, and a fail-closed plugin switched back on, wait ("Waiting for 1 copy"); a
//!   fail-open plugin the site already ran comes back on at once; the admin page warns while
//!   sets differ;
//! - a copy that **doesn't run a fail-closed plugin in effect on the site** fails its readiness
//!   check and serves nothing: one built without it, one whose copy of it is older than the
//!   site's data (its schema is newer, so the plugin is off on that copy), one where it didn't
//!   start. A rollback, an old image or an autoscaled pod from a stale tag would otherwise
//!   answer what the other copies hide. To take such a plugin out, the operator first marks it
//!   removed, on the admin page or with `rchat-server plugins mark-removed <id>` (a host
//!   command, for a single copy whose admin page can't be reached);
//! - with the bus down a copy can't see the others: a plugin waiting to take effect keeps
//!   waiting.

use std::collections::{BTreeMap, BTreeSet};

/// One plugin a copy runs: `id@version#hash16`, and the schema version its build carries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Running {
    pub label: String,
    pub schema: u32,
}

/// What a copy reports in the copies list: the plugins it **runs**, and those it has built in
/// but doesn't run, with why. A plugin off on that copy because the site's data is newer than
/// its copy of it is not running.
#[derive(Clone, Debug, Default)]
pub struct CopyReport {
    pub copy: String,
    pub running: BTreeMap<String, Running>,
    pub stopped: BTreeMap<String, String>,
}

impl CopyReport {
    pub fn new(copy: &str) -> CopyReport {
        CopyReport {
            copy: copy.to_string(),
            ..CopyReport::default()
        }
    }

    pub fn runs(mut self, id: &str, version: &str, hash: &[u8; 32], schema: u32) -> CopyReport {
        let short: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
        self.stopped.remove(id);
        self.running.insert(
            id.to_string(),
            Running {
                label: format!("{id}@{version}#{short}"),
                schema,
            },
        );
        self
    }

    pub fn stopped(mut self, id: &str, why: &str) -> CopyReport {
        self.running.remove(id);
        self.stopped.insert(id.to_string(), why.to_string());
        self
    }

    fn set(&self) -> BTreeSet<&String> {
        self.running.values().map(|r| &r.label).collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rollout {
    On,
    Off,
    Waiting {
        copies: usize,
    },
    /// The bus is down: this copy can't know whether the others run it.
    WaitingForBus,
}

impl Rollout {
    pub fn text(&self) -> String {
        match self {
            Rollout::On => "On".into(),
            Rollout::Off => "Off".into(),
            Rollout::Waiting { copies: 1 } => "Waiting for 1 copy".into(),
            Rollout::Waiting { copies } => format!("Waiting for {copies} copies"),
            Rollout::WaitingForBus => "Waiting: the copies can't reach each other".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Effect {
    Off,
    /// Switched on, waiting for every live copy to run it.
    Arming,
    On,
}

#[derive(Clone, Debug)]
struct Record {
    fail_closed: bool,
    effect: Effect,
    /// The highest schema version of the plugin the site's data was migrated to.
    schema: u32,
    removed: bool,
    /// The plugin was in effect on the site before.
    known: bool,
}

/// The site's record of its plugins, kept in the settings table so every copy reads the same
/// with or without the bus.
#[derive(Clone, Debug, Default)]
pub struct Site {
    plugins: BTreeMap<String, Record>,
}

impl Site {
    /// A plugin the site sees for the first time: it waits for every live copy.
    pub fn add(&mut self, id: &str, fail_closed: bool, schema: u32) {
        self.plugins.entry(id.to_string()).or_insert(Record {
            fail_closed,
            effect: Effect::Arming,
            schema,
            removed: false,
            known: false,
        });
    }

    /// The admin's `plugin.<id>` switch. Off takes effect at once. On: a fail-closed plugin,
    /// or one the site never ran, waits for every live copy; a fail-open plugin the site ran
    /// before is on at once.
    pub fn switch(&mut self, id: &str, on: bool) {
        if let Some(r) = self.plugins.get_mut(id) {
            r.effect = match (on, r.fail_closed || !r.known) {
                (false, _) => Effect::Off,
                (true, true) => Effect::Arming,
                (true, false) => Effect::On,
            };
            r.removed &= !on;
        }
    }

    /// The step before taking a plugin out of the plugins file: it is off everywhere, and
    /// copies built without it may serve.
    pub fn mark_removed(&mut self, id: &str) {
        if let Some(r) = self.plugins.get_mut(id) {
            r.effect = Effect::Off;
            r.removed = true;
        }
    }

    /// The plugin's state on the site, given the live copies (`None` while the bus is down). A
    /// plugin waiting to take effect does so once every live copy runs it.
    pub fn state(&mut self, id: &str, copies: Option<&[CopyReport]>) -> Rollout {
        let Some(r) = self.plugins.get_mut(id) else {
            return Rollout::Off;
        };
        match (r.effect, copies) {
            (Effect::On, _) => Rollout::On,
            (Effect::Off, _) => Rollout::Off,
            (Effect::Arming, None) => Rollout::WaitingForBus,
            (Effect::Arming, Some([])) => Rollout::WaitingForBus,
            (Effect::Arming, Some(copies)) => match copies
                .iter()
                .filter(|c| {
                    c.stopped.contains_key(id)
                        || c.running.get(id).is_none_or(|run| run.schema < r.schema)
                })
                .count()
            {
                0 => {
                    r.effect = Effect::On;
                    r.known = true;
                    Rollout::On
                }
                n => Rollout::Waiting { copies: n },
            },
        }
    }

    /// A copy's readiness: it may serve only when it runs every fail-closed plugin in effect
    /// on the site (not marked removed), at a schema version no older than the site's data.
    /// It reads the site's record from the database, so this holds with the bus down too.
    pub fn ready(&self, copy: &CopyReport) -> Result<(), String> {
        for (id, r) in &self.plugins {
            if !r.fail_closed || r.removed || r.effect != Effect::On {
                continue;
            }
            let fix = format!(
                "Build it in, mark it removed on the admin page, or run `rchat-server plugins mark-removed {id}`."
            );
            match (copy.running.get(id), copy.stopped.get(id)) {
                (_, Some(why)) => {
                    return Err(format!(
                        "This copy doesn't run {id}, which the site runs: {why}. {fix}"
                    ));
                }
                (Some(run), None) if run.schema >= r.schema => {}
                (Some(run), _) => {
                    return Err(format!(
                        "This copy runs {id} at schema {}, older than the site's data (schema {}). {fix}",
                        run.schema, r.schema
                    ));
                }
                (None, None) => {
                    return Err(format!("This copy lacks {id}, which the site runs. {fix}"));
                }
            }
        }
        Ok(())
    }

    /// The site's data was migrated to a newer schema of the plugin.
    pub fn migrated(&mut self, id: &str, schema: u32) {
        if let Some(r) = self.plugins.get_mut(id) {
            r.schema = r.schema.max(schema);
        }
    }
}

/// The admin page's warning while copies run different sets.
pub fn mismatch(copies: &[CopyReport]) -> Option<String> {
    let sets: BTreeSet<BTreeSet<&String>> = copies.iter().map(CopyReport::set).collect();
    (sets.len() > 1).then(|| {
        format!(
            "Copies run {} different plugin sets; answers can differ until the rollout ends.",
            sets.len()
        )
    })
}
