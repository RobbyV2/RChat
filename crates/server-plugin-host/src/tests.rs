use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::chain::{self, Original, Stop};
use crate::live::{Live, Run, State};
use crate::{exec, host_seal};
use rchat_server_api::{
    AccountRef, BoxFut, Caller, DomainId, Host, MessageDraft, MessageDto, PlaceRef, Refused,
    points::{gate, message},
    prelude::*,
};

struct Isolated;

impl Host for Isolated {
    fn setting(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn domain_setting(&self, _: &str, _: DomainId, _: &str) -> Option<String> {
        None
    }
    fn server_setting(&self, _: &str, _: &str, _: &str) -> Option<String> {
        None
    }
    fn recent_messages(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: usize,
    ) -> BoxFut<Option<Vec<MessageDto>>> {
        Box::pin(async { None })
    }
    fn emit(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: &str,
        _: &str,
    ) -> Result<(), Refused> {
        Err(Refused::Denied)
    }
    fn act_send(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: String,
    ) -> BoxFut<Result<MessageDto, Refused>> {
        Box::pin(async { Err(Refused::Denied) })
    }
    fn access_changed(&self, _: &str, _: &str) {}
    fn account_key(&self, plugin: &str, account: &AccountRef) -> String {
        crate::cursor::account_key(&[9; 32], plugin, account.uid(host_seal()))
    }
    fn misused(&self, _: &str, _: &str) {}
}

pub(crate) struct Hooks(pub fn(&mut Registrar));

impl Plugin for Hooks {
    fn about(&self) -> About {
        About::feature("Notes", "Limits the channels visible to a member.")
    }

    fn register(&self, registrar: &mut Registrar) -> Result<(), Setup> {
        (self.0)(registrar);
        Ok(())
    }
}

pub(crate) fn start(hooks: &'static Hooks) -> Arc<Live> {
    Arc::new(Live::start_with(&[("notes", hooks)], Arc::new(Isolated), Run::Here).unwrap())
}

pub(crate) fn caller(domain: i64) -> Caller {
    let s = host_seal();
    Caller::issue(
        s,
        Some(AccountRef::issue(s, 12, "kim", "Kim")),
        false,
        DomainId::issue(s, domain),
    )
}

fn draft() -> MessageDraft {
    let place = PlaceRef::issue(host_seal(), "space", Some((1, "notes")));
    let author = caller(1).account().unwrap().clone();
    MessageDraft::issue(host_seal(), place, author, Some("a".to_string()))
}

fn store(counter: Arc<AtomicUsize>, delay: Duration) -> Original<message::Create1> {
    Arc::new(move |draft| {
        let count = counter.clone();
        Box::pin(async move {
            count.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            Ok(MessageDto::issue(
                host_seal(),
                7,
                draft.place().clone(),
                draft.author().clone(),
                draft.text().map(str::to_owned),
                draft.__ext_all().to_vec(),
            ))
        })
    })
}

#[tokio::test(start_paused = true)]
async fn a_before_panic_even_while_making_the_future_fails_closed() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.before::<message::Create1, _, _>(|_, draft| {
            assert!(draft.encrypted(), "A synchronous handler failure");
            async move { Step::Go(draft) }
        })
        .on_fail(OnFail::Refuse);
    });
    let live = start(&PLUGIN);
    let count = Arc::new(AtomicUsize::new(0));
    for _ in 0..4 {
        assert!(matches!(
            chain::run::<message::Create1>(&live, draft(), store(count.clone(), Duration::ZERO))
                .await,
            Err(Stop::Unavailable { plugin: "notes" })
        ));
    }
    assert!(live.alerting("notes"));
    assert_eq!(live.state("notes"), State::On);
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert_eq!(live.take_audit().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn a_slow_store_does_not_use_up_the_outer_deadline_and_is_never_repeated() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.around::<message::Create1, _, _>(|_, draft, next| async move {
            let stored = next.run(draft).await?;
            tokio::time::sleep(Duration::from_secs(5)).await;
            Ok(Answer::pass(stored))
        });
    });
    let live = start(&PLUGIN);
    let count = Arc::new(AtomicUsize::new(0));
    let stored = chain::run::<message::Create1>(
        &live,
        draft(),
        store(count.clone(), Duration::from_secs(3)),
    )
    .await
    .unwrap();
    assert_eq!(stored.id(), 7);
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert_eq!(live.lates("notes"), 1);
    assert_eq!(live.strikes("notes"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_foreign_draft_in_next_falls_back_once_and_strikes_the_handler() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.around::<message::Create1, _, _>(|_, _, next| async move {
            let mut forged = draft();
            forged.set_text("other");
            Ok(Answer::pass(next.run(forged).await?))
        });
    });
    let live = start(&PLUGIN);
    let count = Arc::new(AtomicUsize::new(0));
    let stored =
        chain::run::<message::Create1>(&live, draft(), store(count.clone(), Duration::ZERO))
            .await
            .unwrap();
    assert_eq!(stored.text(), Some("a"));
    assert_eq!(count.load(Ordering::Relaxed), 1);
    assert_eq!(live.strikes("notes"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_busy_check_auto_disables_only_when_it_fails_open() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::View1, _, _>(|_, ask| async move {
            exec::hold(Duration::from_millis(90)).await;
            vec![Narrowing::Hide; ask.subjects.len()]
        })
        .on_fail(OnFail::Allow);
    });
    let live = start(&PLUGIN);
    for _ in 0..3 {
        let ask = [PlaceRef::issue(host_seal(), "space", None)];
        let answer = chain::narrow::<gate::View1>(&live, &caller(1), &ask).await;
        assert_eq!(answer.got, [Narrowing::Allow]);
        assert_eq!(answer.failed, [true]);
    }
    assert_eq!(live.state("notes"), State::OffFailures);
    live.set_on("notes", true);
    assert_eq!(live.state("notes"), State::On);
    assert_eq!(live.strikes("notes"), 0);
}

#[test]
fn hidden_copy_settings_wait_for_current_schema_even_on_reenable() {
    use crate::rollout::*;
    let mut site = Site::default();
    let fresh = CopyReport::new("a").runs("notes", "1.2.0", &[2; 32], 2);
    let old = CopyReport::new("b").runs("notes", "1.0.0", &[3; 32], 1);
    site.add("notes", true, 2);
    assert_eq!(site.state("notes", Some(&[])), Rollout::WaitingForBus);
    assert_eq!(
        site.state("notes", Some(std::slice::from_ref(&old))),
        Rollout::Waiting { copies: 1 }
    );
    assert_eq!(site.state("notes", Some(&[fresh])), Rollout::On);
    assert!(site.ready(&old).is_err());
    site.switch("notes", false);
    assert!(site.ready(&old).is_ok());
    site.switch("notes", true);
    assert_eq!(site.state("notes", None), Rollout::WaitingForBus);
}

#[test]
fn a_cursor_can_only_be_used_by_its_viewer_on_its_list() {
    use crate::cursor::*;
    let key = [0x71; 32];
    let cursor = seal_cursor(&key, "books/kim/space", 437);
    assert_eq!(open_cursor(&key, "books/kim/space", &cursor), Some(437));
    assert_eq!(open_cursor(&key, "books/jon/space", &cursor), None);
    assert_eq!(open_cursor(&key, "mentions/kim/space", &cursor), None);
    assert_eq!(
        open_cursor(&key, "books/kim/space", &"f".repeat(100_000)),
        None
    );
    assert_ne!(account_key(&key, "notes", 1), account_key(&key, "books", 1));
}

#[tokio::test(start_paused = true)]
async fn scheduler_wait_is_late_without_a_busy_strike() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::View1, _, _>(|_, ask| async move {
            exec::preempt(Duration::from_millis(90)).await;
            vec![Narrowing::Allow; ask.subjects.len()]
        });
    });
    let live = start(&PLUGIN);
    let subject = [PlaceRef::issue(host_seal(), "space", None)];
    let answer = chain::narrow::<gate::View1>(&live, &caller(1), &subject).await;
    assert_eq!(answer.failed, [true]);
    assert_eq!(live.strikes("notes"), 0);
    assert_eq!(live.lates("notes"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_detached_task_cannot_permanently_starve_a_fail_closed_plugin() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::View1, _, _>(|_, ask| async move {
            exec::hold_detached(Duration::from_secs(3));
            vec![Narrowing::Allow; ask.subjects.len()]
        });
    });
    let live = Arc::new(
        Live::start_with(
            &[("notes", &PLUGIN)],
            Arc::new(Isolated),
            Run::Sim { workers: 1 },
        )
        .unwrap(),
    );
    let subject = [PlaceRef::issue(host_seal(), "space", None)];
    let first = chain::narrow::<gate::View1>(&live, &caller(1), &subject).await;
    assert_eq!(first.failed, [false]);
    let blocked = chain::narrow::<gate::View1>(&live, &caller(1), &subject).await;
    assert_eq!(blocked.failed, [true]);
    assert_ne!(blocked.got, [Narrowing::Allow]);
    tokio::time::advance(Duration::from_millis(250)).await;
    let fresh = chain::narrow::<gate::View1>(&live, &caller(1), &subject).await;
    assert_eq!(fresh.failed, [false]);
    assert_eq!(fresh.got, [Narrowing::Allow]);
    assert_eq!(live.strikes("notes"), 1);
    assert_eq!(live.rebuilds("notes"), 1);
    assert_eq!(live.leaked("notes"), 1);
    assert!(!live.restart_needed());
}
