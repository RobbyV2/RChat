//! The running plugin set: registration at start, start-up checks, strikes and late answers,
//! the live on/off switch per plugin, the narrow generation, and the call counts conformance
//! reads.
//!
//! - A **strike** is a panic, a busy overrun, a wrong answer shape, an invalid refusal, a
//!   changed identity, a `Gated` value used outside its call, too much extension data, or a
//!   wedged runtime. A **late** answer is a deadline missed while waiting. Both get the
//!   handler's `on_fail` answer. A `Gated` value used after its call ended (`Refused::Ended`)
//!   is neither: it answers nothing.
//! - 3 strikes in 10 minutes turn a **fail-open** plugin off (its own `auto_off` state, apart
//!   from the admin's switch). A **fail-closed** plugin
//!   (a `Deny` narrow or a `Refuse` before) never turns itself off: its strikes raise an
//!   alert and the admin turns it off by hand. Late answers count toward the same alert
//!   (3 failures of either kind in 10 minutes) and never turn anything off.
//! - A wedged runtime (`exec::Exec::wedged`) is a strike and gets a new runtime, at most
//!   `REBUILDS` times until the admin turns the plugin on again, which also rebuilds it. A copy
//!   that has left `STUCK_MAX` threads behind builds no more runtimes: its admin page says to
//!   restart the copy.
//! - An engine plugin registers only apps.engine@1; the public `on` of a plugin is the admin's
//!   switch alone.
//! - Every change of what a plugin answers that the host knows of (switch, auto-off, the
//!   plugin's controls) bumps the narrow generation, so cached answers go stale at once.

use std::any::Any;
use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rchat_app_engines::{Manifest, Origin};
use rchat_server_api::{
    Ctx, Host, Kind, OnFail, Plugin, PluginKind, Point, Registrar, SafeBit, Seal,
};
use tokio::time::Instant;

use crate::catch::Clock;
#[cfg(test)]
use crate::exec::Slots;
use crate::exec::{self, Exec, Outcome, Pool};

/// Failures that turn a fail-open plugin off, or raise the alert, and their window.
pub const STRIKES_OFF: usize = 3;
pub const STRIKE_WINDOW: Duration = Duration::from_secs(600);
/// New runtimes the watchdog gives one plugin before the admin turns it on again.
pub const REBUILDS: usize = 3;
/// Threads replaced runtimes may leave behind on one copy, all plugins together, before the
/// host builds no more runtimes and the admin page says to restart the copy.
pub const STUCK_MAX: usize = 8;

pub(crate) struct Registered {
    marker: std::any::TypeId,
    pub plugin: &'static str,
    /// Position in the plugins file: breaks priority ties.
    pub order: usize,
    pub point: &'static str,
    pub major: u32,
    pub kind: Kind,
    pub priority: i8,
    pub on_fail: OnFail,
    pub handler: Box<dyn Any + Send + Sync>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum StartError {
    /// Two plugins replace one point at the same priority.
    Conflict {
        point: String,
        first: &'static str,
        second: &'static str,
    },
    Priority {
        plugin: &'static str,
        point: String,
        priority: i8,
    },
    /// `on_fail(Refuse)` on anything but a before, or `on_fail(Deny)` on anything but a narrow.
    OnFail {
        plugin: &'static str,
        point: String,
        kind: Kind,
        on_fail: OnFail,
    },
    Register {
        plugin: &'static str,
        message: String,
    },
    Panicked {
        plugin: &'static str,
    },
    /// An engine plugin registered something besides its engine, or a feature plugin
    /// provided an engine.
    Engine {
        plugin: &'static str,
        what: String,
    },
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::Conflict {
                point,
                first,
                second,
            } => write!(
                f,
                "plugins {first} and {second} both replace {point} at the same priority; give one a higher priority or remove one"
            ),
            StartError::Priority {
                plugin,
                point,
                priority,
            } => write!(
                f,
                "plugin {plugin} gives {point} priority {priority}; priorities go from -100 to 100"
            ),
            StartError::OnFail {
                plugin,
                point,
                kind,
                on_fail,
            } => write!(
                f,
                "plugin {plugin} sets on_fail({on_fail:?}) on a {} handler of {point}; Refuse is for before handlers and Deny for narrow handlers",
                kind.name()
            ),
            StartError::Register { plugin, message } => {
                write!(f, "plugin {plugin} could not start: {message}")
            }
            StartError::Panicked { plugin } => {
                write!(f, "plugin {plugin} panicked while registering")
            }
            StartError::Engine { plugin, what } => write!(
                f,
                "plugin {plugin}: {what}; an engine plugin registers only apps.engine@1, its EngineServer, controls and secrets"
            ),
        }
    }
}

/// Where handlers run: on the caller's runtime (exact tests on a paused clock), or on a
/// runtime of each plugin's own.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Run {
    /// Simulated threads (2 per plugin) on the caller's runtime: exact on a paused clock.
    #[cfg(test)]
    Here,
    #[cfg(test)]
    Sim { workers: usize },
    /// A runtime of each plugin's own.
    Pools { workers: usize },
}

/// What the admin page shows for a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    On,
    Off,
    OffFailures,
}

#[derive(Default)]
struct Health {
    strikes: HashMap<&'static str, Vec<Instant>>,
    late: HashMap<&'static str, Vec<Instant>>,
    /// Strikes and late answers together: the "not answering" alert.
    failures: HashMap<&'static str, Vec<Instant>>,
    switched_off: HashSet<&'static str>,
    auto_off: HashSet<&'static str>,
    alerted: HashSet<&'static str>,
    rebuilds: HashMap<&'static str, usize>,
    leaked: HashMap<&'static str, usize>,
    /// The copy left `STUCK_MAX` threads behind: it builds no more runtimes.
    restart_copy: bool,
}

pub struct Live {
    pub(crate) entries: Vec<Registered>,
    by_point: HashMap<std::any::TypeId, Vec<usize>>,
    pub(crate) engines: Vec<Manifest>,
    pub(crate) seal: &'static Seal,
    ctxs: HashMap<&'static str, Ctx>,
    pub(crate) events: HashMap<&'static str, crate::events::Events>,
    pub(crate) phase: Mutex<crate::events::Phase>,
    execs: Mutex<HashMap<&'static str, Exec>>,
    widens: HashMap<&'static str, Vec<SafeBit>>,
    fail_closed: HashSet<&'static str>,
    health: Mutex<Health>,
    generation: AtomicU64,
    calls: Mutex<HashMap<(&'static str, &'static str, Kind), usize>>,
    acted: Mutex<HashSet<(&'static str, &'static str, Kind)>>,
    /// Instance audit lines the host wrote.
    audit: Mutex<Vec<String>>,
}

fn recent(times: Option<&Vec<Instant>>) -> usize {
    let now = Instant::now();
    times
        .into_iter()
        .flatten()
        .filter(|at| now.duration_since(**at) < STRIKE_WINDOW)
        .count()
}

pub(crate) fn plain(text: &str, limit: usize) -> bool {
    !text.is_empty() && text.len() <= limit && text.bytes().all(|byte| (32..=126).contains(&byte))
}

pub fn valid_id(id: &str) -> bool {
    (2..=24).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !["core", "rchat", "admin", "x"]
            .iter()
            .any(|prefix| id.starts_with(prefix))
}

/// A table must have exactly one owner. Include ids retained by the schema
/// registry even when a previous plugin is absent from the new build.
pub fn overlaps(id: &str, other: &str) -> bool {
    id != other
        && (id.strip_prefix(other).is_some_and(|s| s.starts_with('_'))
            || other.strip_prefix(id).is_some_and(|s| s.starts_with('_')))
}

impl Live {
    /// Runs each plugin's `register` in file order, with handlers on per-plugin runtimes.
    pub(crate) fn start(
        plugins: &[(&'static str, &'static dyn Plugin)],
        host: Arc<dyn Host>,
    ) -> Result<Live, StartError> {
        Live::start_with(plugins, host, Run::Pools { workers: 2 })
    }

    pub(crate) fn start_with(
        plugins: &[(&'static str, &'static dyn Plugin)],
        host: Arc<dyn Host>,
        run: Run,
    ) -> Result<Live, StartError> {
        Self::start_set(plugins, host, run, &[], &[])
    }

    pub(crate) fn start_set(
        plugins: &[(&'static str, &'static dyn Plugin)],
        host: Arc<dyn Host>,
        run: Run,
        local_engines: &[&str],
        stored_ids: &[&str],
    ) -> Result<Live, StartError> {
        let seal = crate::host_seal();
        if plugins.len() > 128 {
            return Err(StartError::Register {
                plugin: "host",
                message: "Too many plugins in this build.".into(),
            });
        }
        let mut ids = HashSet::new();
        for &(id, _) in plugins {
            if !valid_id(id) || !ids.insert(id) {
                return Err(StartError::Register {
                    plugin: id,
                    message: "Invalid or duplicate plugin id.".into(),
                });
            }
            if stored_ids.iter().any(|other| overlaps(id, other))
                || ids.iter().any(|other| overlaps(id, other))
            {
                return Err(StartError::Register {
                    plugin: id,
                    message: "Two plugins have overlapping table prefixes.".into(),
                });
            }
        }
        let mut entries = Vec::new();
        let mut engines = Vec::new();
        let mut ctxs = HashMap::new();
        let mut execs = HashMap::new();
        let mut widens = HashMap::new();
        for (order, (id, plugin)) in plugins.iter().enumerate() {
            let about = catch_unwind(AssertUnwindSafe(|| plugin.about()))
                .map_err(|_| StartError::Panicked { plugin: id })?;
            let engine = about.kind == PluginKind::Engine;
            if !plain(about.name, 80) || !plain(about.description, 500) {
                return Err(StartError::Register {
                    plugin: id,
                    message: "Use a printable name and description.".into(),
                });
            }
            let mut r = Registrar::__new(seal, id);
            match catch_unwind(AssertUnwindSafe(|| plugin.register(&mut r))) {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    return Err(StartError::Register {
                        plugin: id,
                        message: if plain(&e.0, 500) {
                            e.0
                        } else {
                            "Registration failed.".into()
                        },
                    });
                }
                Err(_) => return Err(StartError::Panicked { plugin: id }),
            }
            if engine && !r.__widens(seal).is_empty() {
                return Err(StartError::Engine {
                    plugin: id,
                    what: "it declares capabilities for perms.effective@1".into(),
                });
            }
            widens.insert(*id, r.__widens(seal));
            let registered = r.__entries(seal);
            if registered.len() > 256 {
                return Err(StartError::Register {
                    plugin: id,
                    message: "Too many handlers registered by one plugin.".into(),
                });
            }
            if engine && registered.len() != 1 {
                return Err(StartError::Engine {
                    plugin: id,
                    what: "an engine must provide exactly one manifest".into(),
                });
            }
            for e in registered {
                let rchat_server_api::Entry {
                    plugin,
                    marker,
                    point,
                    major,
                    kind,
                    priority,
                    on_fail,
                    handler,
                } = e;
                type Engine = rchat_server_api::points::apps::Engine1;
                let is_engine = marker == std::any::TypeId::of::<Engine>()
                    && point == Engine::ID
                    && major == Engine::MAJOR
                    && kind == Kind::Provide;
                match (engine, is_engine) {
                    (true, true) => {
                        let source = if local_engines.contains(&plugin) {
                            Origin::Operator
                        } else {
                            Origin::Upstream
                        };
                        let raw = handler.downcast_ref::<&'static str>().ok_or_else(|| {
                            StartError::Engine {
                                plugin,
                                what: "invalid engine payload".into(),
                            }
                        })?;
                        let manifest =
                            Manifest::read(plugin, raw.as_bytes(), source).map_err(|error| {
                                StartError::Engine {
                                    plugin,
                                    what: error.message().into(),
                                }
                            })?;
                        engines.push(manifest);
                    }
                    (false, false) if point != Engine::ID && kind != Kind::Provide => {}
                    (true, false) => {
                        return Err(StartError::Engine {
                            plugin,
                            what: format!("it registered {point}@{major} {}", kind.name()),
                        });
                    }
                    (false, _) => {
                        return Err(StartError::Engine {
                            plugin,
                            what: "it provides apps.engine@1 without About::engine".into(),
                        });
                    }
                }
                if !(-100..=100).contains(&priority) {
                    return Err(StartError::Priority {
                        plugin,
                        point: format!("{point}@{major}"),
                        priority,
                    });
                }
                let misused = match (on_fail, kind) {
                    (OnFail::Refuse, Kind::Before) | (OnFail::Deny, Kind::Narrow) => false,
                    (OnFail::Refuse | OnFail::Deny, _) => true,
                    (OnFail::Allow, _) => false,
                };
                if misused {
                    return Err(StartError::OnFail {
                        plugin,
                        point: format!("{point}@{major}"),
                        kind,
                        on_fail,
                    });
                }
                entries.push(Registered {
                    marker,
                    plugin,
                    order,
                    point,
                    major,
                    kind,
                    priority,
                    on_fail,
                    handler,
                });
            }
            ctxs.insert(*id, Ctx::__new(seal, id, host.clone()));
            let exec = match run {
                #[cfg(test)]
                Run::Here => Exec::Sim(Slots::new(2)),
                #[cfg(test)]
                Run::Sim { workers } => Exec::Sim(Slots::new(workers)),
                Run::Pools { workers } => {
                    Exec::Pool(Pool::new(id, workers).map_err(|_| StartError::Register {
                        plugin: id,
                        message: "Could not start the plugin workers.".into(),
                    })?)
                }
            };
            execs.insert(*id, exec);
        }
        entries.sort_by(|a, b| b.priority.cmp(&a.priority).then(a.order.cmp(&b.order)));
        let replaces: Vec<&Registered> =
            entries.iter().filter(|e| e.kind == Kind::Replace).collect();
        for (i, a) in replaces.iter().enumerate() {
            for b in &replaces[i + 1..] {
                if a.point == b.point && a.major == b.major && a.priority == b.priority {
                    return Err(StartError::Conflict {
                        point: format!("{}@{}", a.point, a.major),
                        first: a.plugin,
                        second: b.plugin,
                    });
                }
            }
        }
        let fail_closed = entries
            .iter()
            .filter(|e| matches!(e.on_fail, OnFail::Deny | OnFail::Refuse))
            .map(|e| e.plugin)
            .collect();
        // Preserve priority and registration order while keeping unrelated
        // handlers off the request path, including the availability checks.
        let mut by_point = HashMap::<_, Vec<usize>>::new();
        for (index, entry) in entries.iter().enumerate() {
            by_point.entry(entry.marker).or_default().push(index);
        }
        Ok(Live {
            entries,
            by_point,
            engines,
            seal,
            phase: Mutex::new(crate::events::Phase::Starting),
            events: ctxs
                .keys()
                .map(|id| (*id, crate::events::Events::default()))
                .collect(),
            ctxs,
            execs: Mutex::new(execs),
            widens,
            fail_closed,
            health: Mutex::new(Health::default()),
            generation: AtomicU64::new(0),
            calls: Mutex::new(HashMap::new()),
            acted: Mutex::new(HashSet::new()),
            audit: Mutex::new(Vec::new()),
        })
    }

    fn ctx(&self, plugin: &'static str) -> Ctx {
        self.ctxs[plugin].clone()
    }

    pub fn dropped_events(&self, plugin: &str) -> u64 {
        self.events
            .get(plugin)
            .map_or(0, crate::events::Events::dropped)
    }

    pub fn take_audit(&self) -> Vec<String> {
        std::mem::take(&mut *self.audit.lock().expect("audit"))
    }

    fn record(&self, text: String) {
        let mut lines = self.audit.lock().expect("audit");
        if lines.len() == 1024 {
            lines.remove(0);
        }
        lines.push(text);
    }

    pub fn fails_closed(&self, plugin: &str) -> bool {
        self.fail_closed.contains(plugin)
    }

    pub(crate) fn has_view_hooks(&self) -> bool {
        self.by_point
            .contains_key(&std::any::TypeId::of::<rchat_server_api::points::gate::View1>())
    }

    /// The capabilities a plugin declared it may add (perms.effective@1).
    pub fn widens(&self, plugin: &str) -> Vec<SafeBit> {
        self.widens.get(plugin).cloned().unwrap_or_default()
    }

    /// Whether a plugin registers perms.effective@1: only its changes can move members' rights.
    pub fn widening(&self, plugin: &str) -> bool {
        self.entries.iter().any(|e| {
            e.plugin == plugin
                && e.point == rchat_server_api::points::perms::Effective1::ID
                && e.kind == Kind::After
        })
    }

    /// What `GET /api/v1/instance` may say (`apps.engines[].on`): the admin's switch alone,
    /// never auto-off or a rollout state.
    pub fn public_on(&self, plugin: &str) -> bool {
        self.ctxs.contains_key(plugin)
            && !self
                .health
                .lock()
                .expect("health")
                .switched_off
                .contains(plugin)
    }

    fn exec(&self, plugin: &str) -> Exec {
        self.execs.lock().expect("execs")[plugin].clone()
    }

    /// Gives a plugin a new runtime; the replaced one's stuck threads are left behind. Refused once
    /// the copy has left `STUCK_MAX` threads behind: only restarting the copy frees them.
    fn rebuild(&self, plugin: &'static str) -> bool {
        let mut h = self.health.lock().expect("health");
        if h.restart_copy {
            return false;
        }
        let mut execs = self.execs.lock().expect("execs");
        let Ok((fresh, stuck)) = execs[plugin].rebuilt(plugin) else {
            self.record(format!("plugin.runtime_unavailable {plugin}"));
            return false;
        };
        execs.insert(plugin, fresh);
        drop(execs);
        *h.leaked.entry(plugin).or_default() += stuck;
        if h.leaked.values().sum::<usize>() >= STUCK_MAX {
            h.restart_copy = true;
            self.record(format!(
                "plugin.stuck_threads this copy left {STUCK_MAX} threads behind; restart this copy"
            ));
        }
        true
    }

    /// The copy left `STUCK_MAX` threads behind and builds no more runtimes: "Restart this copy."
    pub fn restart_needed(&self) -> bool {
        self.health.lock().expect("health").restart_copy
    }

    /// Threads left behind by replaced runtimes.
    pub fn leaked(&self, plugin: &str) -> usize {
        self.health
            .lock()
            .expect("health")
            .leaked
            .get(plugin)
            .copied()
            .unwrap_or(0)
    }

    /// Runtimes the watchdog replaced since the plugin was last turned on.
    pub fn rebuilds(&self, plugin: &str) -> usize {
        self.health
            .lock()
            .expect("health")
            .rebuilds
            .get(plugin)
            .copied()
            .unwrap_or(0)
    }

    pub fn is_on(&self, plugin: &str) -> bool {
        let h = self.health.lock().expect("health");
        self.ctxs.contains_key(plugin)
            && !h.switched_off.contains(plugin)
            && !h.auto_off.contains(plugin)
    }

    /// Skip the embedding server's extra gate and DTO preparation when this
    /// point has no active handler. A failing closed check remains active.
    pub fn handles<P: Point>(&self) -> bool {
        let Some(indices) = self.by_point.get(&std::any::TypeId::of::<P>()) else {
            return false;
        };
        let h = self.health.lock().expect("health");
        indices.iter().any(|&index| {
            let plugin = self.entries[index].plugin;
            !h.switched_off.contains(plugin) && !h.auto_off.contains(plugin)
        })
    }

    pub fn state(&self, plugin: &str) -> State {
        if !self.ctxs.contains_key(plugin) {
            return State::Off;
        }
        let h = self.health.lock().expect("health");
        match (h.switched_off.contains(plugin), h.auto_off.contains(plugin)) {
            (true, _) => State::Off,
            (false, true) => State::OffFailures,
            (false, false) => State::On,
        }
    }

    /// The narrow generation: part of every cached narrow answer's key.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// The host changed something a plugin's answers depend on (one of its controls).
    pub fn bump(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// The admin page's `plugin.<id>` switch. On ("Turn on again") also clears auto-off,
    /// strikes, late answers and alerts, and gives the plugin a new runtime.
    pub fn set_on(&self, plugin: &'static str, on: bool) {
        if !self.ctxs.contains_key(plugin) {
            return;
        }
        self.events[plugin].invalidate();
        {
            let mut h = self.health.lock().expect("health");
            match on {
                true => {
                    h.switched_off.remove(plugin);
                    h.auto_off.remove(plugin);
                    h.strikes.remove(plugin);
                    h.late.remove(plugin);
                    h.failures.remove(plugin);
                    h.alerted.remove(plugin);
                    h.rebuilds.remove(plugin);
                }
                false => {
                    h.switched_off.insert(plugin);
                }
            }
        }
        if on {
            let _ = self.rebuild(plugin);
        }
        self.bump();
    }

    fn window(list: &mut Vec<Instant>) -> usize {
        let now = Instant::now();
        list.retain(|t| now.duration_since(*t) < STRIKE_WINDOW);
        if list.len() == STRIKES_OFF {
            list.remove(0);
        }
        list.push(now);
        list.len()
    }

    /// The "not answering" alert, once until the plugin is turned on again: one audit kind
    /// for strikes and late answers alike.
    fn alert(&self, h: &mut Health, plugin: &'static str, point: &str) {
        if h.alerted.insert(plugin) {
            let how = match self.fail_closed.contains(plugin) {
                true => "it fails closed, so it stays on",
                false => "it fails open, so its rules aren't applied while it doesn't answer",
            };
            self.record(format!(
                "plugin.failing {plugin} ({STRIKES_OFF} failures in 10 minutes, last in {point}); {how}"
            ));
        }
    }

    /// Counts a failed call (a strike).
    pub fn strike(&self, plugin: &'static str, point: &str) {
        let mut h = self.health.lock().expect("health");
        let strikes = Live::window(h.strikes.entry(plugin).or_default());
        let failures = Live::window(h.failures.entry(plugin).or_default());
        let fail_open = !self.fail_closed.contains(plugin);
        if fail_open && strikes >= STRIKES_OFF {
            if h.auto_off.insert(plugin) {
                self.events[plugin].invalidate();
                self.record(format!(
                    "plugin.disabled_after_failures {plugin} ({STRIKES_OFF} failures in 10 minutes, last in {point})"
                ));
                drop(h);
                self.bump();
            }
            return;
        }
        if failures >= STRIKES_OFF {
            self.alert(&mut h, plugin, point);
        }
    }

    /// A strike for a plugin named at run time (`Host::misused`).
    pub fn strike_by(&self, plugin: &str, point: &str) {
        if let Some((id, _)) = self.ctxs.get_key_value(plugin) {
            self.strike(id, point);
        }
    }

    /// Counts a late answer (a deadline missed while waiting): toward the alert, never off.
    pub fn late(&self, plugin: &'static str, point: &str) {
        let mut h = self.health.lock().expect("health");
        Live::window(h.late.entry(plugin).or_default());
        if Live::window(h.failures.entry(plugin).or_default()) >= STRIKES_OFF {
            self.alert(&mut h, plugin, point);
        }
    }

    /// Whether the "not answering" alert is up.
    pub fn alerting(&self, plugin: &str) -> bool {
        self.health.lock().expect("health").alerted.contains(plugin)
    }

    pub fn strikes(&self, plugin: &str) -> usize {
        let h = self.health.lock().expect("health");
        recent(h.strikes.get(plugin))
    }

    pub fn lates(&self, plugin: &str) -> usize {
        let h = self.health.lock().expect("health");
        recent(h.late.get(plugin))
    }

    /// A fresh id for one around layer of one call (what its `Stored` carries).
    pub fn next_call(&self) -> u64 {
        // IDs must never overlap between two servers in one process.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    /// One handler call of call `call` (the request, hook call or job run its `Gated` values
    /// belong to): counted, run where the plugin's handlers run, under `clock`. `Some` only
    /// when it answered in time; otherwise a strike or a late answer is recorded. A wedged
    /// runtime is a strike and is replaced first.
    pub(crate) async fn call<T: Send + 'static>(
        &self,
        call: u64,
        plugin: &'static str,
        point: &'static str,
        kind: Kind,
        clock: &Clock,
        f: impl std::future::Future<Output = T> + Send + 'static,
    ) -> Option<T> {
        *self
            .calls
            .lock()
            .expect("calls")
            .entry((plugin, point, kind))
            .or_default() += 1;
        let mut exec = self.exec(plugin);
        if exec.wedged(clock.budget) {
            let again = {
                let mut h = self.health.lock().expect("health");
                let blocked = h.restart_copy;
                let n = h.rebuilds.entry(plugin).or_default();
                let again = *n < REBUILDS && !blocked;
                *n += usize::from(again);
                again
            };
            self.strike(plugin, point);
            if again && self.rebuild(plugin) {
                exec = self.exec(plugin);
            }
        }
        match exec::call(&exec, clock, call, f).await {
            Outcome::Done(v) => Some(v),
            Outcome::Panicked | Outcome::Late { busy: true } => {
                self.strike(plugin, point);
                None
            }
            Outcome::Late { busy: false } => {
                self.late(plugin, point);
                None
            }
        }
    }

    /// A handler had an effect (a refusal, a narrowing that wasn't Allow).
    pub fn acted(&self, plugin: &'static str, point: &'static str, kind: Kind) {
        self.acted
            .lock()
            .expect("acted")
            .insert((plugin, point, kind));
    }

    /// What conformance fails on: registered handlers that never ran, and
    /// before or narrow handlers that never acted, during the scenarios.
    pub fn idle(&self) -> Vec<String> {
        let calls = self.calls.lock().expect("calls");
        let acted = self.acted.lock().expect("acted");
        let mut out = Vec::new();
        for e in &self.entries {
            let key = (e.plugin, e.point, e.kind);
            let label = format!("{}@{} {}", e.point, e.major, e.kind.name());
            match (calls.get(&key).copied().unwrap_or(0), e.kind) {
                (_, Kind::Provide) => continue,
                (0, _) => out.push(format!("{}: {label} never ran; add a Conformance::seed that reaches it", e.plugin)),
                (_, Kind::Before | Kind::Narrow) if !acted.contains(&key) => out.push(format!(
                    "{}: {label} ran but never refused or narrowed; add a Conformance::seed where it does",
                    e.plugin
                )),
                _ => {}
            }
        }
        out
    }

    /// The handlers of one kind on point `P`, in call order: priority (higher first), then
    /// the plugins file order. Plugins that are off are left out.
    pub(crate) fn handlers<P: Point, F: Clone + 'static>(&self, kind: Kind) -> Vec<Handler<F>> {
        let Some(indices) = self.by_point.get(&std::any::TypeId::of::<P>()) else {
            return Vec::new();
        };
        let health = self.health.lock().expect("health");
        indices
            .iter()
            .map(|&index| &self.entries[index])
            .filter(|e| e.kind == kind)
            .filter(|e| {
                !health.switched_off.contains(e.plugin) && !health.auto_off.contains(e.plugin)
            })
            .map(|e| Handler {
                plugin: e.plugin,
                on_fail: e.on_fail,
                ctx: self.ctx(e.plugin),
                f: e.handler
                    .downcast_ref::<F>()
                    .expect("a handler of the point's own type")
                    .clone(),
            })
            .collect()
    }
}

pub struct Handler<F> {
    pub plugin: &'static str,
    pub on_fail: OnFail,
    pub ctx: Ctx,
    pub f: F,
}
