//! Where plugin handlers run.
//!
//! Every plugin's handlers run on a runtime of the plugin's own (a bounded
//! pool, `PLUGIN_WORKERS` threads, default 2, at a lower OS priority than core's), never on
//! core's workers. The host sends the handler's future there and waits for its answer over a
//! oneshot under the deadline, so the host's own timer fires even when the handler blocks its
//! thread. A meter adds up how long the handler's polls held the plugin's thread, read on the
//! host's clock (it counts a thread blocked in a sync call as well as one computing), less the
//! time the thread waited on the OS run queue inside those polls where the platform reports it
//! (`/proc/thread-self/schedstat` on Linux), read only when a call is about to be struck:
//!
//! - **done** in time: the answer is used;
//! - **panicked**: a failure and a strike;
//! - **late, busy**: the deadline passed and the handler's polls had held its thread for at
//!   least half its budget: a failure and a strike; its task is aborted;
//! - **late, waiting**: the deadline passed while the handler waited (a timer, the database,
//!   a free thread of its plugin, the OS run queue): a failure (the handler's `on_fail`
//!   answer) but no strike; its task is aborted, so it never runs on after its call.
//!
//! Around every poll the host also tells the API crate which call it is polling
//! (`seal::polling`), so a `Gated` value works only inside its own call.
//!
//! A **watchdog**: the runtime is wedged when every thread of a plugin has been held by one
//! poll for `WEDGED_AFTER` of that call's deadlines, or when a probe task the host posted to
//! the runtime hasn't run for `WEDGED_AFTER` deadlines of a call that waits (a task the plugin
//! spawned can hold its threads outside any poll the host meters). The host counts a strike,
//! leaves the stuck threads behind (counted) and gives the plugin a new runtime.
//!
//! Timing tests can use a paused clock and simulated worker slots.

#[cfg(test)]
use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

#[cfg(test)]
use rchat_server_api::BoxFut;
use rchat_server_api::seal;
use tokio::runtime::Handle;
use tokio::time::Instant;

use crate::catch::{Caught, Clock, caught};
use crate::host_seal;

/// A plugin's runtime is wedged when each of its threads has been held by one poll for this
/// many of that call's deadlines.
pub const WEDGED_AFTER: u32 = 4;

#[derive(Default)]
struct MeterState {
    held: Duration,
    since: Option<Instant>,
    #[cfg(test)]
    holds: Vec<(Instant, Instant)>,
    /// Run-queue wait inside holds (`Sim`).
    #[cfg(test)]
    preempted: Duration,
    /// The threads this call was polled on, each with its run-queue wait at the call's first
    /// poll there (`Pool`, where the platform reports it).
    threads: Vec<(String, u64)>,
}

thread_local! {
    /// This thread's run-queue counter (`/proc/<pid>/task/<tid>/schedstat`), found once.
    static SCHEDSTAT: Option<String> = std::fs::read_link("/proc/thread-self")
        .ok()
        .map(|t| format!("/proc/{}/schedstat", t.display()));
}

/// Nanoseconds a thread has waited on the OS run queue (the second field of `schedstat`).
fn run_queue_wait(path: &str) -> Option<u64> {
    std::fs::read_to_string(path)
        .ok()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// How long one call's polls held its plugin's thread, on the host's clock.
#[derive(Default)]
pub struct Meter {
    state: Mutex<MeterState>,
}

impl Meter {
    fn enter(&self, now: Instant) {
        self.state.lock().expect("meter").since = Some(now);
    }

    fn leave(&self, now: Instant) {
        let mut s = self.state.lock().expect("meter");
        if let Some(t) = s.since.take() {
            s.held += now.saturating_duration_since(t);
        }
    }

    #[cfg(test)]
    fn hold(&self, from: Instant, until: Instant) {
        self.state.lock().expect("meter").holds.push((from, until));
    }

    #[cfg(test)]
    fn preempt(&self, d: Duration) {
        self.state.lock().expect("meter").preempted += d;
    }

    /// Notes the thread a poll runs on: its run-queue counter is read on the call's first poll
    /// there, and once more only if the call is about to be struck.
    fn on_thread(&self) {
        SCHEDSTAT.with(|p| {
            let Some(path) = p.as_deref() else {
                return;
            };
            let mut s = self.state.lock().expect("meter");
            if !s.threads.iter().any(|(t, _)| t == path)
                && let Some(w) = run_queue_wait(path)
            {
                s.threads.push((path.to_string(), w));
            }
        });
    }

    /// What counts toward a busy strike: the held time less the run-queue wait inside it. Read
    /// only for a call that held its thread for at least `floor` (a strike candidate), so the
    /// counters are read once per call at most. Over-counting the wait (the thread also waited
    /// during other calls' polls) can only spare a strike, never add one.
    pub fn charged(&self, now: Instant, floor: Duration) -> Duration {
        let busy = self.busy(now);
        if busy < floor {
            return busy;
        }
        let s = self.state.lock().expect("meter");
        let os = s
            .threads
            .iter()
            .filter_map(|(p, w0)| run_queue_wait(p).map(|w| w.saturating_sub(*w0)))
            .fold(0u64, u64::saturating_add);
        #[cfg(test)]
        let busy = busy.saturating_sub(s.preempted);
        busy.saturating_sub(Duration::from_nanos(os))
    }

    /// Time the call's polls held its thread up to `now`, the current poll included.
    pub fn busy(&self, now: Instant) -> Duration {
        let s = self.state.lock().expect("meter");
        let polls = s.held
            + s.since
                .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        #[cfg(test)]
        let polls = polls
            + s.holds
                .iter()
                .map(|(from, until)| (*until).min(now).saturating_duration_since(*from))
                .sum::<Duration>();
        polls
    }
}

/// A thread held by one call: since when, until when (`Sim`), and that call's budget. A
/// thread held by a task the plugin spawned has no budget: no poll of the host holds it.
#[derive(Clone, Copy)]
struct Held {
    token: u64,
    since: Instant,
    #[cfg(test)]
    until: Option<Instant>,
    budget: Option<Duration>,
}

fn wedged(held: &[Held], workers: usize, now: Instant) -> bool {
    held.len() >= workers
        && held.iter().all(|h| {
            h.budget
                .is_some_and(|b| now.saturating_duration_since(h.since) >= b * WEDGED_AFTER)
        })
}

/// A plugin's simulated threads on the host's runtime.
#[cfg(test)]
pub struct Slots {
    workers: usize,
    held: Mutex<Vec<Held>>,
    tokens: AtomicU64,
    /// Since when no thread has been free for the host's probe.
    probe_since: Mutex<Option<Instant>>,
}

#[cfg(test)]
impl Slots {
    pub fn new(workers: usize) -> Arc<Slots> {
        Arc::new(Slots {
            workers: workers.max(1),
            held: Mutex::new(Vec::new()),
            tokens: AtomicU64::new(1),
            probe_since: Mutex::new(None),
        })
    }

    /// The host's probe on simulated threads: it runs as soon as a thread is free, so the
    /// runtime is wedged when none has been free for `WEDGED_AFTER` of `budget`.
    fn probe_wedged(&self, now: Instant, budget: Duration) -> bool {
        let mut since = self.probe_since.lock().expect("probe");
        match self.busy_until(now) {
            None => {
                *since = None;
                false
            }
            Some(_) => {
                now.saturating_duration_since(*since.get_or_insert(now)) >= budget * WEDGED_AFTER
            }
        }
    }

    fn live(&self, now: Instant) -> Vec<Held> {
        let mut h = self.held.lock().expect("slots");
        h.retain(|x| x.until.is_none_or(|u| u > now));
        h.clone()
    }

    /// `None` when a thread is free now; otherwise when the first one frees.
    fn busy_until(&self, now: Instant) -> Option<Instant> {
        let held = self.live(now);
        match held.len() >= self.workers {
            true => held
                .iter()
                .filter_map(|h| h.until)
                .min()
                .or(Some(now + Duration::from_secs(3600))),
            false => None,
        }
    }
}

/// The simulated thread a handler is being polled on: its plugin's slots, its call's meter
/// and budget.
#[cfg(test)]
type OnSim = Option<(Arc<Slots>, Arc<Meter>, Duration)>;

#[cfg(test)]
thread_local! {
    static SIM: RefCell<OnSim> = const { RefCell::new(None) };
}

/// What a handler's `hold(d)` does: on a simulated thread it holds the thread for
/// `d` of the host's (paused) clock, even if the call is dropped meanwhile; on a real thread
/// it blocks it.
#[cfg(test)]
pub fn hold(d: Duration) -> BoxFut<()> {
    hold_as(d, false)
}

/// What `preempt(d)` does: holds the simulated thread for `d`, as run-queue wait.
#[cfg(test)]
pub fn preempt(d: Duration) -> BoxFut<()> {
    hold_as(d, true)
}

#[cfg(test)]
fn hold_as(d: Duration, preempted: bool) -> BoxFut<()> {
    match SIM.with(|s| s.borrow().clone()) {
        Some((slots, meter, budget)) => {
            let since = Instant::now();
            let until = since + d;
            let token = slots.tokens.fetch_add(1, Ordering::SeqCst);
            slots.held.lock().expect("slots").push(Held {
                token,
                since,
                until: Some(until),
                budget: Some(budget),
            });
            meter.hold(since, until);
            if preempted {
                meter.preempt(d);
            }
            Box::pin(async move { tokio::time::sleep_until(until).await })
        }
        None => {
            std::thread::sleep(d);
            Box::pin(async {})
        }
    }
}

/// What `hold_detached(d)` does: on a simulated thread, a task of the plugin's own
/// holds one of its threads for `d`, outside any call.
#[cfg(test)]
pub fn hold_detached(d: Duration) {
    if let Some((slots, _, _)) = SIM.with(|s| s.borrow().clone()) {
        let since = Instant::now();
        let token = slots.tokens.fetch_add(1, Ordering::SeqCst);
        slots.held.lock().expect("slots").push(Held {
            token,
            since,
            until: Some(since + d),
            budget: None,
        });
    }
}

/// Polls `inner` with panics caught, only on a free simulated thread, under its call.
#[cfg(test)]
struct SimBusy<F> {
    inner: Caught<F>,
    slots: Arc<Slots>,
    meter: Arc<Meter>,
    budget: Duration,
    call: u64,
    wait: Option<Pin<Box<tokio::time::Sleep>>>,
}

#[cfg(test)]
impl<F: Future> Future for SimBusy<F> {
    type Output = Result<F::Output, ()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        while let Some(when) = this.slots.busy_until(Instant::now()) {
            let w = this
                .wait
                .get_or_insert_with(|| Box::pin(tokio::time::sleep_until(when)));
            if w.deadline() != when {
                w.as_mut().reset(when);
            }
            match w.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(()) => this.wait = None,
            }
        }
        let prev =
            SIM.with(|s| s.replace(Some((this.slots.clone(), this.meter.clone(), this.budget))));
        let polling = seal::polling(host_seal(), this.call);
        let out = Pin::new(&mut this.inner).poll(cx);
        drop(polling);
        SIM.with(|s| *s.borrow_mut() = prev);
        out
    }
}

/// How much lower than core's threads a plugin's threads run (a nice value on Linux).
pub const PLUGIN_NICE: i32 = 10;

/// Lowers the calling thread's OS priority, where the platform allows it.
fn lower_priority() {
    #[cfg(target_os = "linux")]
    // SAFETY: `setpriority` with `PRIO_PROCESS` and 0 changes only the calling thread on Linux
    // and touches no memory.
    unsafe {
        libc::setpriority(libc::PRIO_PROCESS, 0, PLUGIN_NICE);
    }
}

/// The host's probe on a real runtime: posted when none is out, so a runtime whose threads a
/// task of the plugin's own holds is seen although no poll of the host holds them.
struct Probe {
    posted: Instant,
    ran: Arc<std::sync::atomic::AtomicBool>,
}

/// A plugin's own runtime. Dropped without waiting for handlers still running: a thread
/// stuck in a poll is left behind until that poll returns.
pub struct Pool {
    rt: Option<tokio::runtime::Runtime>,
    workers: usize,
    held: Arc<Mutex<Vec<Held>>>,
    tokens: AtomicU64,
    probe: Mutex<Option<Probe>>,
}

impl Pool {
    pub fn new(plugin: &str, workers: usize) -> std::io::Result<Arc<Pool>> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers.max(1))
            .thread_name(format!("plugin-{plugin}"))
            .on_thread_start(lower_priority)
            .enable_all()
            .build()?;
        Ok(Arc::new(Pool {
            rt: Some(rt),
            workers: workers.max(1),
            held: Arc::new(Mutex::new(Vec::new())),
            tokens: AtomicU64::new(1),
            probe: Mutex::new(None),
        }))
    }

    /// Whether the probe has waited `WEDGED_AFTER` of `budget`; posts a new one when the last
    /// one ran.
    fn probe_wedged(&self, now: Instant, budget: Duration) -> bool {
        let mut probe = self.probe.lock().expect("probe");
        if let Some(p) = probe.as_ref() {
            match p.ran.load(Ordering::SeqCst) {
                true => *probe = None,
                false => return now.saturating_duration_since(p.posted) >= budget * WEDGED_AFTER,
            }
        }
        let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = ran.clone();
        self.handle()
            .spawn(async move { flag.store(true, Ordering::SeqCst) });
        *probe = Some(Probe { posted: now, ran });
        false
    }

    /// A probe is out and hasn't run: every thread counts as stuck.
    fn probe_stuck(&self) -> bool {
        self.probe
            .lock()
            .expect("probe")
            .as_ref()
            .is_some_and(|p| !p.ran.load(Ordering::SeqCst))
    }

    fn handle(&self) -> &tokio::runtime::Handle {
        self.rt.as_ref().expect("running").handle()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

/// The host's clock, read from a plugin's thread.
fn host_now(host: &Handle) -> Instant {
    let _in = host.enter();
    Instant::now()
}

/// Polls `inner` on a plugin's thread with panics caught, metered on the host's clock, under
/// its call; registers the thread as held while it polls (for the watchdog).
struct PoolBusy<F> {
    inner: Caught<F>,
    meter: Arc<Meter>,
    host: Handle,
    held: Arc<Mutex<Vec<Held>>>,
    token: u64,
    budget: Duration,
    call: u64,
}

impl<F: Future> Future for PoolBusy<F> {
    type Output = Result<F::Output, ()>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        let now = host_now(&this.host);
        this.meter.enter(now);
        this.meter.on_thread();
        this.held.lock().expect("held").push(Held {
            token: this.token,
            since: now,
            #[cfg(test)]
            until: None,
            budget: Some(this.budget),
        });
        let polling = seal::polling(host_seal(), this.call);
        let out = Pin::new(&mut this.inner).poll(cx);
        drop(polling);
        let now = host_now(&this.host);
        this.held
            .lock()
            .expect("held")
            .retain(|h| h.token != this.token);
        this.meter.leave(now);
        out
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome<T> {
    Done(T),
    Panicked,
    Late { busy: bool },
}

#[derive(Clone)]
pub enum Exec {
    #[cfg(test)]
    Sim(Arc<Slots>),
    Pool(Arc<Pool>),
}

impl Exec {
    /// Whether the plugin's runtime is wedged, for a call of deadline `budget` about to wait
    /// on it: every thread held by one of the host's polls for `WEDGED_AFTER` deadlines, or the
    /// host's probe not run for `WEDGED_AFTER` of `budget`.
    pub fn wedged(&self, budget: Duration) -> bool {
        let now = Instant::now();
        match self {
            #[cfg(test)]
            Exec::Sim(s) => wedged(&s.live(now), s.workers, now) || s.probe_wedged(now, budget),
            Exec::Pool(p) => {
                wedged(&p.held.lock().expect("held"), p.workers, now) || p.probe_wedged(now, budget)
            }
        }
    }

    /// A new runtime of the same size; how many threads the replaced one leaves behind.
    pub fn rebuilt(&self, plugin: &str) -> std::io::Result<(Exec, usize)> {
        #[cfg(test)]
        let now = Instant::now();
        Ok(match self {
            #[cfg(test)]
            Exec::Sim(s) => (Exec::Sim(Slots::new(s.workers)), s.live(now).len()),
            Exec::Pool(p) => {
                let held = p.held.lock().expect("held").len();
                let stuck = match p.probe_stuck() {
                    true => held.max(p.workers),
                    false => held,
                };
                (Exec::Pool(Pool::new(plugin, p.workers)?), stuck)
            }
        })
    }
}

/// Runs one handler call of call `call` under `clock` and reports how it ended. A late call
/// is aborted: dropped (`Sim`) or its task aborted (`Pool`).
pub async fn call<T: Send + 'static>(
    exec: &Exec,
    clock: &Clock,
    call: u64,
    f: impl Future<Output = T> + Send + 'static,
) -> Outcome<T> {
    let meter = Arc::new(Meter::default());
    let over = |m: &Meter| m.charged(Instant::now(), clock.budget) >= clock.budget;
    let mostly = |m: &Meter| m.charged(Instant::now(), clock.budget / 2) >= clock.budget / 2;
    match exec {
        #[cfg(test)]
        Exec::Sim(slots) => {
            let fut = SimBusy {
                inner: caught(f),
                slots: slots.clone(),
                meter: meter.clone(),
                budget: clock.budget,
                call,
                wait: None,
            };
            tokio::pin!(fut);
            tokio::select! {
                biased;
                _ = clock.expired() => Outcome::Late { busy: mostly(&meter) },
                v = &mut fut => match v {
                    Err(()) => Outcome::Panicked,
                    Ok(_) if over(&meter) => Outcome::Late { busy: true },
                    Ok(v) => Outcome::Done(v),
                },
            }
        }
        Exec::Pool(pool) => {
            let (tx, mut rx) = tokio::sync::oneshot::channel();
            let job = PoolBusy {
                inner: caught(f),
                meter: meter.clone(),
                host: Handle::current(),
                held: pool.held.clone(),
                token: pool.tokens.fetch_add(1, Ordering::SeqCst),
                budget: clock.budget,
                call,
            };
            let task = pool.handle().spawn(async move {
                let _ = tx.send(job.await);
            });
            let _cancel = CancelCall(task.abort_handle());
            tokio::select! {
                biased;
                _ = clock.expired() => Outcome::Late { busy: mostly(&meter) },
                v = &mut rx => match v {
                    Ok(Ok(_)) if over(&meter) => Outcome::Late { busy: true },
                    Ok(Ok(v)) => Outcome::Done(v),
                    Ok(Err(())) | Err(_) => Outcome::Panicked,
                },
            }
        }
    }
}

// Dropping a request cancels the outstanding plugin call, including when
// cancellation came from the connection instead of its deadline.
struct CancelCall(tokio::task::AbortHandle);

impl Drop for CancelCall {
    fn drop(&mut self) {
        self.0.abort();
    }
}
