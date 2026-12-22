//! Recurring maintenance belongs to the jobs role. A bus lease limits duplicate
//! attempts across copies. Long operations must still claim their own database rows.
use std::time::Duration;

use tokio::time::{Interval, MissedTickBehavior};
use tracing::{info, warn};

use super::{AppState, Held};
use crate::{api, db, e2ee, ws};

/// A dispatch on the selected jobs process, bound to its instance.
#[derive(Clone, Copy)]
pub(crate) struct Jobs<'a>(&'a AppState);

impl<'a> Jobs<'a> {
    pub(crate) fn state(self) -> &'a AppState {
        self.0
    }

    #[cfg(test)]
    pub(crate) fn for_tests(state: &'a AppState) -> Self {
        Self(state)
    }
}

async fn acquired(state: &AppState, name: &str, lease: Duration) -> bool {
    match &state.bus {
        Some(bus) => bus.try_lock(name, lease).await,
        None => true,
    }
}

fn timer(period: Duration) -> Interval {
    let mut ticks = tokio::time::interval(period);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    ticks
}

#[derive(Clone, Copy)]
struct Schedule {
    period: Duration,
    lease: Duration,
}

impl Schedule {
    const fn new(seconds: u64, lease_ms: u64) -> Self {
        assert!(lease_ms > 0 && lease_ms < seconds * 1000);
        Self {
            period: Duration::from_secs(seconds),
            lease: Duration::from_millis(lease_ms),
        }
    }

    async fn run(self, state: AppState, name: &'static str, mut work: impl AsyncFnMut(Jobs<'_>)) {
        let mut ticks = timer(self.period);
        loop {
            ticks.tick().await;
            if acquired(&state, name, self.lease).await {
                work(Jobs(&state)).await;
            }
        }
    }
}

const QUICK: Schedule = Schedule::new(5, 4_500);
const MINUTE: Schedule = Schedule::new(60, 55_000);
const REQUESTS: Schedule = Schedule::new(e2ee::committer::CHECK_SECS, 4_000);
const DEVICES: Schedule = Schedule::new(e2ee::sessions::CHECK_SECS, 55_000);
const ROSTERS: Schedule = Schedule::new(e2ee::driver::SWEEP_SECS, 55_000);
const LETTERS: Schedule = Schedule::new(60, 55_000);
const PURGES: Schedule = Schedule::new(
    api::admin::PURGE_SWEEP_SECS,
    (api::admin::PURGE_SWEEP_SECS - 5) * 1000,
);

pub(super) fn spawn(state: &AppState, held: &mut Held) {
    held.hold([api::follows::spawn(state)]);
    held.spawn(api::push::work(state.clone()));
    let (indexes, limits) = (state.db.clone(), state.limits.clone());
    held.spawn(async move {
        match db::build_online(&indexes, &limits).await {
            Ok(built) => {
                if !built.built.is_empty() || !built.dropped.is_empty() {
                    info!(
                        "Online indexes: built {:?}, dropped {:?}",
                        built.built, built.dropped
                    );
                }
            }
            Err(e) => warn!("online index builds failed: {e}"),
        }
    });
    let search = state.db.clone();
    held.spawn(async move {
        loop {
            let built = db::build_channel_index(&search).await;
            if let Err(e) = &built {
                warn!("channel search index maintenance: {e}");
            }
            if built.is_ok() && !db::is_sqlite(&search) {
                break;
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
    let sso = state.clone();
    held.spawn(async move {
        if acquired(&sso, "sso-reconcile", Duration::from_secs(300)).await
            && crate::sso::groups::reconcile_all(&sso).await.is_err()
        {
            warn!("Startup SSO group reconciliation failed");
        }
    });

    held.spawn(
        Schedule::new(5, 4_000).run(state.clone(), "follow-sweep", async |job| {
            if let Err(e) = api::follows::sweep(job.state()).await {
                warn!("could not remove expired channel follows: {e}");
            }
        }),
    );
    held.spawn(MINUTE.run(state.clone(), "media-sweep", async |job| {
        let state = job.state();
        if let Err(e) = db::expire_messages(&state.db, state.clock.unix()).await {
            warn!("message expiry failed: {e}");
        }
        api::media::sweep_expired(state).await;
    }));
    held.spawn(MINUTE.run(state.clone(), "onboarding-sweep", async |job| {
        match api::onboarding::members::admit_due(job.state()).await {
            Ok(0) => {}
            Ok(n) => info!("let in {n} members whose waiting time passed"),
            Err(e) => warn!("onboarding sweep failed: {e}"),
        }
    }));
    held.spawn(REQUESTS.run(state.clone(), "e2ee-requests", async |job| {
        if let Err(e) = e2ee::committer::check(job.state()).await {
            warn!("encryption requests could not be checked: {}", e.error());
        }
    }));
    held.spawn(DEVICES.run(state.clone(), "e2ee-sessions", async |job| {
        e2ee::sessions::ended(job.state()).await;
    }));
    let mut after = String::new();
    held.spawn(
        ROSTERS.run(
            state.clone(),
            "e2ee-reconcile",
            async move |job| match e2ee::driver::sweep(job.state(), &after).await {
                Ok(next) => after = next.unwrap_or_default(),
                Err(e) => warn!("encryption reconcile failed: {}", e.error()),
            },
        ),
    );
    held.spawn(MINUTE.run(state.clone(), "session-sweep", async |job| {
        match api::auth::sweep_sessions(job.state()).await {
            Ok(0) => {}
            Ok(n) => info!("ended {n} sessions past their age or idle limit"),
            Err(e) => warn!("session sweep failed: {e}"),
        }
        if let Err(e) = api::admin_cli::announce_resets(job.state()).await {
            warn!("could not look for passwords reset at the command line: {e}");
        }
    }));
    // Remote Letters are persisted in a host-scoped outbox. The authenticated
    // instance transport is not part of this server yet, so claim due rows and
    // move them to a durable held state instead of leaving them indefinitely
    // reported as queued or repeatedly burning retry attempts.
    held.spawn(LETTERS.run(state.clone(), "letters-outbox", async |job| {
        let state = job.state();
        match db::letters::hold_due_without_transport(
            &state.db,
            "letters-outbox",
            state.clock.unix(),
        )
        .await
        {
            Ok(true) => {
                warn!("held a remote Letter delivery because the instance transport is unavailable")
            }
            Ok(false) => {}
            Err(e) => warn!("remote Letter outbox sweep failed: {e}"),
        }
    }));
    held.spawn(
        Schedule::new(600, 590_000).run(state.clone(), "db-sweep", async |job| {
            let state = job.state();
            if let Err(e) = api::applications::proposals::sweep(state).await {
                warn!("application sweep failed: {}", e.error());
            }
            match db::sweep_stale(&state.db, &state.limits).await {
                Ok(swept) if swept != db::Swept::default() => info!("swept stale rows: {swept:?}"),
                Ok(_) => {}
                Err(e) => warn!("stale row sweep failed: {e}"),
            }
        }),
    );
    held.spawn(
        Schedule::new(3600, 3_500_000).run(state.clone(), "trust-keys", async |job| {
            match api::trust::keys::rotate_due(job).await {
                Ok(false) => {}
                Ok(true) => info!("rotated the trust keys"),
                Err(e) => warn!("trust key rotation failed: {e}"),
            }
        }),
    );
    held.spawn(
        Schedule::new(3600, 3_500_000).run(state.clone(), "oauth-keys", async |job| {
            if let Err(e) = api::oauth::keys::rotate_due(job.state()).await {
                warn!("provider signing key rotation failed: {}", e.error());
            }
        }),
    );
    held.spawn(sealing(state.clone()));
    held.spawn(PURGES.run(state.clone(), "purge-sweep", async |job| {
        match api::admin::resume_purges(job.state()).await {
            Ok(0) => {}
            Ok(n) => info!("resumed {n} interrupted deletions"),
            Err(e) => warn!("resuming interrupted deletions failed: {e}"),
        }
    }));
    held.spawn(QUICK.run(state.clone(), "scheduled-send", async |job| {
        if let Err(e) = api::scheduled::run_due(job).await {
            warn!("sending scheduled messages failed: {e}");
        }
    }));
    let mut passwords = state.clock.unix();
    let mut timeouts = passwords;
    held.spawn(QUICK.run(state.clone(), "voice-sweep", async move |job| {
        let state = job.state();
        ws::sweep_and_log(job).await;
        if let Err(e) = api::polls::close_due(job).await {
            warn!("closing due polls failed: {e}");
        }
        match api::bulk_delete::resume_jobs(state).await {
            Ok(0) => {}
            Ok(n) => info!("resumed {n} interrupted bulk deletions"),
            Err(e) => warn!("resuming bulk deletions failed: {e}"),
        }
        let until = state.clock.unix();
        if until > passwords {
            match ws::announce_expired_passwords(job, passwords, until).await {
                Ok(()) => passwords = until,
                Err(e) => warn!("password expiry recheck failed: {e}"),
            }
        }
        if until > timeouts {
            match api::timeouts::announce_expired_timeouts(job, timeouts, until).await {
                Ok(()) => timeouts = until,
                Err(e) => warn!("timeout expiry announcement failed: {e}"),
            }
        }
    }));
}

async fn sealing(state: AppState) {
    let mut ticks = timer(Duration::from_secs(300));
    loop {
        ticks.tick().await;
        // Every copy needs its own view of the current key ring, including
        // copies which do not hold the shared lease for the database writes.
        if let Err(e) = state.crypt.note_keys(&state.db).await {
            warn!("reading the data keys' states failed: {e}");
        }
        if !acquired(&state, "seal-sweep", Duration::from_secs(290)).await {
            continue;
        }
        if let Err(e) = api::seal::sweep(&state.db).await {
            warn!("the sweep for messages to encrypt failed: {e}");
        }
        if let Err(e) = api::scheduled::seal_pending(&state.db).await {
            warn!("the sweep for scheduled messages to encrypt failed: {e}");
        }
        if let Err(e) = api::avatars::stored::seal_accounts(&state.db).await {
            warn!("the sweep for account pictures to encrypt failed: {e}");
        }
        if let Err(e) = api::media::sealed::sweep(&state).await {
            warn!("the sweep for files to encrypt failed: {e}");
        }
        if let Err(e) = api::seal::resume_jobs(&state).await {
            warn!("resuming the jobs over stored messages failed: {e}");
        }
        if let Err(e) = api::seal::rotate::keep_up(&state).await {
            warn!("keeping the data keys failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::time::{Instant, advance};

    #[tokio::test(start_paused = true)]
    async fn a_stalled_sweep_does_not_replay_a_burst_of_ticks() {
        let mut ticks = timer(QUICK.period);
        let start = ticks.tick().await;
        advance(Duration::from_secs(62)).await;
        ticks.tick().await;
        assert!(Instant::now() >= start + Duration::from_secs(62));
        assert_eq!(ticks.tick().await, start + Duration::from_secs(65));
    }

    #[tokio::test]
    async fn the_dispatch_keeps_its_database_and_cursor_between_ticks() {
        let (state, path) = api::test_util::temp_state("job_dispatch").await;
        let db = state.db.clone();
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        let mut count = 0;
        tokio::time::pause();
        let task = tokio::spawn(QUICK.run(state.clone(), "local", async move |job| {
            count += 1;
            let owner = job.state().db.connect_options();
            tx.send((count, std::sync::Arc::ptr_eq(&owner, &db.connect_options())))
                .await
                .unwrap();
        }));
        assert_eq!(rx.recv().await, Some((1, true)));
        advance(QUICK.period).await;
        assert_eq!(rx.recv().await, Some((2, true)));
        task.abort();
        let _ = task.await;
        tokio::time::resume();
        api::test_util::done(state, path).await;
    }
}
