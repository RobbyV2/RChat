//! One call of a hook point: the client plugins' async order (before, the winning replace or
//! the original, around outermost first, after, then events off the caller's path). Every
//! handler call runs where its plugin's handlers run, under a deadline, with panics caught
//! (`Live::call`). A failed handler gets its `on_fail` answer: before keeps its input (or,
//! with `Refuse`, refuses the call), replace falls back to the original, around to `next`
//! (or `next`'s one result when it ran), after keeps the output. `narrow` folds to the
//! strictest answer and says which answers came from failures, so they are never cached.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use rchat_server_api::{
    AfterHook, Answered, AroundFn, BeforeFn, BoxFut, Caller, EventFn, Kind, Narrow, NarrowAsk,
    NarrowFn, Narrowing, Next, OnFail, Point, Refusal, ReplaceFn, Step, Stored,
};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::catch::Clock;
use crate::live::Live;

/// Why a call ended without an output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// A plugin refused (reason kind `rule`).
    Refused {
        plugin: &'static str,
        refusal: Refusal,
    },
    /// A check that fails closed (`OnFail::Refuse`) failed: reason kind `unavailable`.
    Unavailable { plugin: &'static str },
    /// Core refused (validation, limits), as without plugins.
    Core(crate::ApiError),
}

pub type Original<P> =
    Arc<dyn Fn(<P as Point>::Input) -> BoxFut<Result<<P as Point>::Output, Stop>> + Send + Sync>;

/// A plugin's refusal text must be plain ASCII (API text rule); anything else is a failed
/// handler.
fn ascii(r: &Refusal) -> bool {
    crate::live::plain(r.message(), 200)
}

/// The inner chain of one around layer, run at most once, in its own task on the host's
/// runtime, so a handler that misses its deadline (and is dropped) never cancels a store
/// halfway, and core code never runs on a plugin's runtime.
struct Slot<O> {
    tx: watch::Sender<Option<Result<O, Stop>>>,
    // One transition owns the store. A timeout cannot close and fall back
    // between a separate check for "open" and marking "started".
    state: AtomicU8,
}

const OPEN: u8 = 0;
const STARTED: u8 = 1;
const INVALID: u8 = 2;
const CLOSED: u8 = 3;

impl<O: Clone + Send + Sync + 'static> Slot<O> {
    fn new() -> Arc<Slot<O>> {
        Arc::new(Slot {
            tx: watch::channel(None).0,
            state: AtomicU8::new(OPEN),
        })
    }

    fn start<I: Send + 'static>(
        self: &Arc<Self>,
        host: &Handle,
        clock: &Clock,
        inner: Arc<dyn Fn(I) -> BoxFut<Result<O, Stop>> + Send + Sync>,
        input: I,
    ) -> bool {
        let Some(pause) = clock.pause() else {
            self.reject();
            return false;
        };
        if self
            .state
            .compare_exchange(OPEN, STARTED, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        let me = self.clone();
        host.spawn(async move {
            let out = crate::catch::caught(async move { inner(input).await })
                .await
                .unwrap_or_else(|()| Err(Stop::Core(crate::ApiError::failed())));
            drop(pause);
            me.tx.send_replace(Some(out));
        });
        true
    }

    fn reject(&self) {
        let _ = self
            .state
            .compare_exchange(OPEN, INVALID, Ordering::AcqRel, Ordering::Acquire);
    }

    fn close(&self) -> u8 {
        self.state.swap(CLOSED, Ordering::AcqRel)
    }

    async fn result(&self) -> Result<O, Stop> {
        let mut rx = self.tx.subscribe();
        let got = rx.wait_for(|v| v.is_some()).await.expect("sender held");
        got.clone().expect("checked")
    }
}

/// One call of `P` as a call of its own (a hook call no request's `Gated` values belong to).
#[cfg(test)]
pub async fn run<P>(
    live: &Arc<Live>,
    input: P::Input,
    original: Original<P>,
) -> Result<P::Output, Stop>
where
    P: Point,
    P::Input: Clone,
    P::Output: Clone + Sync,
{
    run_for::<P>(live, None, input, original).await
}

/// A point whose store is owned by the embedding server can run the two
/// halves separately and skip the second half on a no-op or failed commit.
pub(crate) async fn before<P>(
    live: &Arc<Live>,
    call: u64,
    viewer: Option<&Caller>,
    input: P::Input,
) -> Result<P::Input, Stop>
where
    P: Point,
    P::Input: Clone,
{
    let mut x = input;
    for h in live.handlers::<P, BeforeFn<P>>(Kind::Before) {
        let backup = x.clone();
        let clock = Clock::new(P::DEADLINE);
        let got = live
            .call(
                call,
                h.plugin,
                P::ID,
                Kind::Before,
                &clock,
                (h.f)(h.ctx.__for_call(live.seal, call, viewer), x),
            )
            .await;
        match got {
            Some(Step::Go(v)) if P::permits_input(&backup, &v, h.plugin) => {
                x = v;
                continue;
            }
            Some(Step::Refuse(r)) if ascii(&r) => {
                live.acted(h.plugin, P::ID, Kind::Before);
                return Err(Stop::Refused {
                    plugin: h.plugin,
                    refusal: r,
                });
            }
            // Out of bounds, or a refusal in non-ASCII: a failure of the handler's own.
            Some(_) => live.strike(h.plugin, P::ID),
            None => {}
        }
        match h.on_fail {
            OnFail::Refuse => return Err(Stop::Unavailable { plugin: h.plugin }),
            OnFail::Allow | OnFail::Deny => x = backup,
        }
    }

    Ok(x)
}

pub(crate) async fn run_for<P>(
    live: &Arc<Live>,
    viewer: Option<&Caller>,
    input: P::Input,
    original: Original<P>,
) -> Result<P::Output, Stop>
where
    P: Point,
    P::Input: Clone,
    P::Output: Clone + Sync,
{
    let host = Handle::current();
    let call = live.next_call();
    let x = before::<P>(live, call, viewer, input).await?;
    let replaces = live.handlers::<P, ReplaceFn<P>>(Kind::Replace);
    let core: Original<P> = match replaces.into_iter().next() {
        None => original.clone(),
        Some(w) => {
            let ctx = w.ctx.__for_call(live.seal, call, viewer);
            let live = live.clone();
            let original = original.clone();
            Arc::new(move |i: P::Input| {
                let (live, original, f, ctx, plugin) = (
                    live.clone(),
                    original.clone(),
                    w.f.clone(),
                    ctx.clone(),
                    w.plugin,
                );
                Box::pin(async move {
                    let clock = Clock::new(P::DEADLINE);
                    match live
                        .call(
                            call,
                            plugin,
                            P::ID,
                            Kind::Replace,
                            &clock,
                            f(ctx, i.clone()),
                        )
                        .await
                    {
                        Some(Ok(o)) => Ok(o),
                        Some(Err(r)) if ascii(&r) => Err(Stop::Refused { plugin, refusal: r }),
                        Some(Err(_)) => {
                            live.strike(plugin, P::ID);
                            original(i).await
                        }
                        None => original(i).await,
                    }
                })
            })
        }
    };

    let arounds = live.handlers::<P, AroundFn<P>>(Kind::Around);
    let wrapped = arounds.into_iter().rev().fold(core, |inner, h| {
        let ctx = h.ctx.__for_call(live.seal, call, viewer);
        let (live, host) = (live.clone(), host.clone());
        let layer: Original<P> = Arc::new(move |i: P::Input| {
            let (live, host, inner, f, ctx, plugin) = (
                live.clone(),
                host.clone(),
                inner.clone(),
                h.f.clone(),
                ctx.clone(),
                h.plugin,
            );
            Box::pin(async move {
                let layer = live.next_call();
                let seal = live.seal;
                let slot = Slot::<P::Output>::new();
                let clock = Clock::new(P::DEADLINE);
                let (s, inner2, c, host2) =
                    (slot.clone(), inner.clone(), clock.clone(), host.clone());
                let issued = i.clone();
                let next = Next::<P>::__new(seal, move |j| {
                    Box::pin(async move {
                        if rchat_server_api::seal::polled() != Some(call)
                            || !P::permits_input(&issued, &j, plugin)
                        {
                            s.reject();
                            return Err(Refusal::rule("This call cannot continue."));
                        }
                        match s.start(&host2, &c, inner2, j) {
                            true => match s.result().await {
                                Ok(o) => Ok(Stored::issue(seal, layer, o)),
                                Err(Stop::Refused { refusal, .. }) => Err(refusal),
                                Err(Stop::Unavailable { .. }) => Err(Refusal::rule("Unavailable")),
                                Err(Stop::Core(e)) => Err(Refusal::rule(e.message)),
                            },
                            false => Err(Refusal::rule("Late")),
                        }
                    })
                });
                let got = live
                    .call(
                        call,
                        plugin,
                        P::ID,
                        Kind::Around,
                        &clock,
                        f(ctx, i.clone(), next),
                    )
                    .await;
                let ran = match slot.close() {
                    INVALID => {
                        live.strike(plugin, P::ID);
                        return inner(i).await;
                    }
                    state => state == STARTED,
                };
                match (got, ran) {
                    (Some(Ok(answer)), _) => match answer.__into() {
                        // Only AnswerSelf points let an around build an `Answer::own`.
                        Answered::Own(o) => Ok(o),
                        Answered::Pass(stored) => match (stored.__parts().0 == layer, ran) {
                            (true, true) => slot.result().await,
                            // A `Stored` kept from another call: what it says never reaches
                            // the caller.
                            (_, ran) => {
                                live.strike(plugin, P::ID);
                                match ran {
                                    true => slot.result().await,
                                    false => inner(i).await,
                                }
                            }
                        },
                    },
                    // A refusal only short-circuits: one that didn't call `next`.
                    (Some(Err(r)), false) if ascii(&r) => Err(Stop::Refused { plugin, refusal: r }),
                    // After `next` ran, an error passes on what the inner chain answered; a
                    // refusal of a call that succeeded is a failed handler.
                    (Some(Err(_)), true) => {
                        let res = slot.result().await;
                        if res.is_ok() {
                            live.strike(plugin, P::ID);
                        }
                        res
                    }
                    (Some(Err(_)), false) => {
                        live.strike(plugin, P::ID);
                        inner(i).await
                    }
                    (None, false) => inner(i).await,
                    (None, true) => slot.result().await,
                }
            })
        });
        layer
    });

    let out = wrapped(x).await?;
    Ok(after::<P>(live, call, viewer, out).await)
}

pub(crate) async fn after<P: Point>(
    live: &Arc<Live>,
    call: u64,
    viewer: Option<&Caller>,
    mut out: P::Output,
) -> P::Output
where
    P::Output: Clone + Sync,
{
    for h in live.handlers::<P, AfterHook<P>>(Kind::After) {
        let backup = out.clone();
        let clock = Clock::new(P::DEADLINE);
        match live
            .call(
                call,
                h.plugin,
                P::ID,
                Kind::After,
                &clock,
                (h.f.f)(h.ctx.__for_call(live.seal, call, viewer), out),
            )
            .await
        {
            Some(v) if (h.f.same_identity)(&backup, &v) => out = v,
            Some(_) => {
                live.strike(h.plugin, P::ID);
                out = backup;
            }
            None => out = backup,
        }
    }

    dispatch_for::<P>(live, viewer, out.clone());
    out
}

pub(crate) fn dispatch<P: Point>(live: &Arc<Live>, out: P::Output)
where
    P::Output: Sync,
{
    dispatch_for::<P>(live, None, out);
}

pub(crate) fn dispatch_for<P: Point>(live: &Arc<Live>, viewer: Option<&Caller>, out: P::Output)
where
    P::Output: Sync,
{
    let phase = live.phase.lock().expect("plugin lifecycle");
    if !matches!(*phase, crate::events::Phase::Stopping) {
        enqueue::<P>(live, viewer, out, None, None);
    }
}

/// Callers hold the lifecycle lock until all recipients have their queue entry.
/// This puts stop after already accepted events, without blocking on a worker.
pub(crate) fn enqueue<P: Point>(
    live: &Arc<Live>,
    viewer: Option<&Caller>,
    out: P::Output,
    owner: Option<&str>,
    flush: Option<&crate::events::Flush>,
) where
    P::Output: Sync,
{
    let shared = Arc::new(out);
    for h in live.handlers::<P, EventFn<P>>(Kind::Event) {
        if owner.is_some_and(|id| id != h.plugin) {
            continue;
        }
        let (weak, shared) = (Arc::downgrade(live), shared.clone());
        let own = live.next_call();
        let ctx = h.ctx.__for_call(live.seal, own, viewer);
        let flush = flush.cloned();
        live.events[h.plugin].enqueue(Box::pin(async move {
            let Some(live) = weak.upgrade() else { return };
            if !live.is_on(h.plugin) {
                return;
            }
            let budget = flush.as_ref().map_or(P::DEADLINE, |f| {
                f.deadline
                    .saturating_duration_since(tokio::time::Instant::now())
            });
            if budget.is_zero() {
                return;
            }
            let clock = Clock::new(budget);
            live.call(
                own,
                h.plugin,
                P::ID,
                Kind::Event,
                &clock,
                (h.f)(ctx, shared),
            )
            .await;
            drop(flush);
        }));
    }
}

/// The most subjects in one narrow call. The deadline is the point's per 50 subjects.
pub const BATCH: usize = 500;

/// Narrow answers for a batch, and which of them a failure gave (never cached).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answers {
    pub got: Vec<Narrowing>,
    pub failed: Vec<bool>,
}

/// The narrow chain on subjects: every handler, in order, on the subjects not yet hidden,
/// in batches of at most `BATCH`; the strictest answer wins; a failed handler answers its
/// `on_fail` (default Deny) for its batch.
pub async fn narrow<P: Narrow>(
    live: &Arc<Live>,
    viewer: &Caller,
    subjects: &[P::Subject],
) -> Answers {
    let mut got = vec![Narrowing::Allow; subjects.len()];
    let mut failed = vec![false; subjects.len()];
    for h in live.handlers::<P, NarrowFn<P::Subject>>(Kind::Narrow) {
        let open: Vec<usize> = (0..subjects.len())
            .filter(|i| got[*i] != Narrowing::Hide)
            .collect();
        if open.is_empty() {
            break;
        }
        for chunk in open.chunks(BATCH) {
            let ask = NarrowAsk {
                viewer: viewer.clone(),
                subjects: chunk.iter().map(|i| subjects[*i].clone()).collect(),
            };
            let clock = Clock::new(P::DEADLINE * chunk.len().div_ceil(50) as u32);
            // Give each batch a distinct binding even though it has no Gated
            // values. A saved context cannot follow the next viewer.
            let call = live.next_call();
            let answer = live
                .call(
                    call,
                    h.plugin,
                    P::ID,
                    Kind::Narrow,
                    &clock,
                    (h.f)(h.ctx.clone().__for_call(live.seal, call, Some(viewer)), ask),
                )
                .await;
            let answer = match answer {
                Some(v) if v.len() == chunk.len() => {
                    if v.iter().any(|a| *a != Narrowing::Allow) {
                        live.acted(h.plugin, P::ID, Kind::Narrow);
                    }
                    v
                }
                other => {
                    if other.is_some() {
                        live.strike(h.plugin, P::ID);
                    }
                    for i in chunk {
                        failed[*i] = true;
                    }
                    let fail = match h.on_fail {
                        OnFail::Deny | OnFail::Refuse => Narrowing::Deny,
                        OnFail::Allow => Narrowing::Allow,
                    };
                    vec![fail; chunk.len()]
                }
            };
            for (i, a) in chunk.iter().zip(answer) {
                got[*i] = got[*i].and(a);
            }
        }
    }
    Answers { got, failed }
}
