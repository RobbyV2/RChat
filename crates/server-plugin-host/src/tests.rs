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

use crate::access::{Audience, Refusal as GateRefusal, Views};
use rchat_server_api::Perm;
use rchat_server_api::points::{perms, routes};
use std::collections::{BTreeMap, BTreeSet};

fn member(domain: i64) -> Audience {
    Audience::Member {
        viewer: caller(domain),
        member_bits: Perm::BanMembers.bit(),
    }
}

fn places() -> BTreeMap<i64, String> {
    [(1, "books".to_string()), (4, "hidden".to_string())]
        .into_iter()
        .collect()
}

#[tokio::test(start_paused = true)]
async fn lifecycle_is_ordered_per_copy_and_controls_are_private_to_the_owner() {
    use rchat_server_api::points::{instance, settings};
    static SEEN: std::sync::Mutex<Vec<(&str, &str)>> = std::sync::Mutex::new(Vec::new());
    static PLUGIN: Hooks = Hooks(|r| {
        r.event::<instance::Started1, _, _>(|ctx, _| async move {
            SEEN.lock().unwrap().push((ctx.plugin(), "start"));
        });
        r.event::<settings::Changed1, _, _>(|ctx, change| async move {
            assert_eq!(change.key(), "mode");
            assert_eq!(change.scope(), SettingScope::Account(ctx.domain().unwrap()));
            SEEN.lock().unwrap().push((ctx.plugin(), "changed"));
        });
        r.event::<instance::Stopping1, _, _>(|ctx, _| async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            SEEN.lock().unwrap().push((ctx.plugin(), "stop"));
        });
    });
    for _ in 0..2 {
        let live = Arc::new(
            Live::start_with(
                &[("notes", &PLUGIN), ("other", &PLUGIN)],
                Arc::new(Isolated),
                Run::Here,
            )
            .unwrap(),
        );
        let scope = SettingScope::Account(caller(7).domain());
        live.setting_changed("notes", "mode", scope);
        live.started();
        live.started();
        live.setting_changed("notes", "mode", scope);
        let done = live.stopping(None);
        live.setting_changed("notes", "mode", scope);
        done.await;
        live.stopping(None).await;
        let mut seen = SEEN.lock().unwrap();
        seen.sort_by_key(|(id, _)| *id);
        assert_eq!(
            *seen,
            [
                ("notes", "start"),
                ("notes", "changed"),
                ("notes", "stop"),
                ("other", "start"),
                ("other", "stop"),
            ]
        );
        seen.clear();
    }
}

#[tokio::test(start_paused = true)]
async fn stop_handlers_share_the_shutdown_deadline_and_respect_the_switch() {
    use rchat_server_api::points::instance::Stopping1;
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static PLUGIN: Hooks = Hooks(|r| {
        r.event::<Stopping1, _, _>(|_, _| async {
            CALLS.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<()>().await;
        });
    });
    for (grace, allowed) in [
        (None, Duration::from_secs(5)),
        (Some(Duration::from_millis(50)), Duration::from_millis(50)),
    ] {
        let live = start(&PLUGIN);
        live.started();
        let began = tokio::time::Instant::now();
        live.stopping(grace).await;
        // Tokio rounds timer deadlines to its millisecond tick.
        assert!((allowed..=allowed + Duration::from_millis(1)).contains(&began.elapsed()));
    }
    let off = start(&PLUGIN);
    off.set_on("notes", false);
    off.started();
    off.stopping(None).await;
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn only_a_current_member_creation_can_propose_a_topic_or_emit_an_event() {
    use rchat_server_api::Point;
    use rchat_server_api::points::channel::Create1;
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    static PLUGIN: Hooks = Hooks(|r| {
        r.before::<Create1, _, _>(|_, mut draft| async move {
            draft.set_topic("welcome");
            Step::Go(draft)
        });
        r.event::<Create1, _, _>(|_, created| async move {
            assert_eq!(created.place().channel(), Some(8));
            assert_eq!(created.topic(), Some("welcome"));
            SEEN.fetch_add(1, Ordering::SeqCst);
        });
    });
    let live = start(&PLUGIN);
    let gate = Views::new(live.clone()).server("garden".into());
    for audience in [Audience::Staff, Audience::Reader(caller(1))] {
        let view = gate
            .begin()
            .narrow(Some((audience, places())))
            .await
            .unwrap();
        assert!(view.create_channel("chat", "text").await.is_err());
    }
    let view = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    let first = view.create_channel("chat", "text").await.unwrap();
    let second = view.create_channel("chat", "text").await.unwrap();
    assert_eq!(first.current().unwrap().topic(), Some("welcome"));
    assert!(!Create1::permits_input(
        first.current().unwrap(),
        second.current().unwrap(),
        "notes"
    ));
    drop(first);
    second.committed(8, Some("welcome".into()));
    let stale = view.create_channel("next", "voice").await.unwrap();
    live.bump();
    assert!(stale.current().is_err());
    stale.committed(9, None);
    tokio::task::yield_now().await;
    assert_eq!(SEEN.load(Ordering::SeqCst), 1);
    assert_eq!(live.strikes("notes"), 0);
}

#[tokio::test(start_paused = true)]
async fn reaction_handlers_run_under_the_gate_and_only_committed_adds_are_observed() {
    use rchat_server_api::points::reaction::Add1;
    static AFTER: AtomicUsize = AtomicUsize::new(0);
    static EVENTS: AtomicUsize = AtomicUsize::new(0);
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::Send1, _, _>(|ctx, ask| async move {
            assert_eq!(ctx.domain(), Some(ask.viewer.domain()));
            ask.subjects
                .iter()
                .map(|s| {
                    assert_eq!(s.action(), gate::SendAction::React);
                    if s.place().channel() == Some(4) {
                        Narrowing::Deny
                    } else {
                        Narrowing::Allow
                    }
                })
                .collect()
        });
        r.before::<Add1, _, _>(|ctx, proposal| async move {
            assert_eq!(ctx.domain().unwrap().id(), 2);
            assert_eq!(proposal.text(), None);
            assert_eq!(proposal.author().username(), "sam");
            let metadata = proposal.reaction().unwrap();
            assert_eq!(metadata.actor().username(), "kim");
            match metadata.emoji() {
                "refuse" => Step::Refuse(Refusal::rule("Not here.")),
                "panic" => panic!("failed check"),
                _ => Step::Go(proposal),
            }
        })
        .on_fail(OnFail::Refuse);
        r.after::<Add1, _, _>(|ctx, value| async move {
            assert_eq!(ctx.domain().unwrap().id(), 2);
            AFTER.fetch_add(1, Ordering::Relaxed);
            value
        });
        r.event::<Add1, _, _>(|ctx, value| async move {
            assert_eq!(ctx.domain().unwrap().id(), 2);
            assert_eq!(value.reaction().unwrap().emoji(), "allowed");
            EVENTS.fetch_add(1, Ordering::Relaxed);
        });
    });
    let live = start(&PLUGIN);
    assert!(live.handles::<Add1>());
    let gate = Views::new(live.clone()).server("space".to_owned());
    let view = gate
        .begin()
        .narrow(Some((member(2), places())))
        .await
        .unwrap();
    let author = AccountRef::issue(host_seal(), 42, "sam", "Sam");
    let denied = view
        .reaction(4, 9, author.clone(), "allowed")
        .await
        .err()
        .unwrap();
    assert_eq!(denied.status, 403);
    let refused = view
        .reaction(1, 9, author.clone(), "refuse")
        .await
        .err()
        .unwrap();
    assert_eq!(refused.status, 400);
    let failed = view
        .reaction(1, 9, author.clone(), "panic")
        .await
        .err()
        .unwrap();
    assert_eq!(failed.status, 503);
    assert_eq!(live.strikes("notes"), 1);
    drop(
        view.reaction(1, 9, author.clone(), "duplicate")
            .await
            .unwrap(),
    );
    assert_eq!(AFTER.load(Ordering::Relaxed), 0);
    let write = view
        .reaction(1, 9, author.clone(), "allowed")
        .await
        .unwrap();
    write.current().unwrap();
    write.committed().await;
    tokio::task::yield_now().await;
    assert_eq!(AFTER.load(Ordering::Relaxed), 1);
    assert_eq!(EVENTS.load(Ordering::Relaxed), 1);
    let stale = view
        .reaction(1, 9, author.clone(), "changed")
        .await
        .unwrap();
    live.set_on("notes", false);
    assert!(stale.current().is_err());
    assert!(!live.handles::<Add1>());
    let staff = gate
        .begin()
        .narrow(Some((Audience::Staff, places())))
        .await
        .unwrap();
    assert_eq!(
        staff
            .reaction(1, 9, author, "allowed")
            .await
            .err()
            .unwrap()
            .status,
        404
    );
}

#[tokio::test(start_paused = true)]
async fn a_saved_reaction_cannot_replace_a_later_call_on_the_same_message() {
    use rchat_server_api::points::reaction::Add1;
    static PLUGIN: Hooks = Hooks(|r| {
        let last = Arc::new(std::sync::Mutex::new(None::<MessageDto>));
        r.before::<Add1, _, _>(move |_, proposal| {
            let last = last.clone();
            async move {
                let mut saved = last.lock().unwrap();
                Step::Go(saved.replace(proposal.clone()).unwrap_or(proposal))
            }
        })
        .on_fail(OnFail::Refuse);
    });
    let live = start(&PLUGIN);
    let gate = Views::new(live.clone()).server("space".into());
    let view = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    let author = AccountRef::issue(host_seal(), 42, "sam", "Sam");
    drop(view.reaction(1, 9, author.clone(), "same").await.unwrap());
    let refused = view.reaction(1, 9, author, "same").await.err().unwrap();
    assert_eq!(refused.status, 503);
    assert_eq!(live.strikes("notes"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_narrowing_is_scoped_to_the_viewer_and_domain_and_never_sees_staff() {
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::View1, _, _>(|_, ask| async move {
            SEEN.fetch_add(ask.subjects.len(), Ordering::Relaxed);
            ask.subjects
                .iter()
                .map(|place| {
                    if place.channel_name() == Some("hidden") && ask.viewer.domain().id() == 1 {
                        Narrowing::Hide
                    } else {
                        Narrowing::Allow
                    }
                })
                .collect()
        });
        r.narrow::<gate::Send1, _, _>(|_, ask| async move {
            ask.subjects
                .iter()
                .map(|subject| match subject.action() {
                    gate::SendAction::Pin => Narrowing::Deny,
                    _ => Narrowing::Allow,
                })
                .collect()
        });
    });
    let live = start(&PLUGIN);
    let gate = Views::new(live.clone()).server("space".into());
    assert!(gate.begin().narrow(None).await.is_err());
    let staff = gate
        .begin()
        .narrow(Some((Audience::Staff, places())))
        .await
        .unwrap();
    assert!(staff.visible(4));
    assert!(staff.rights(&BTreeSet::new()).await.unwrap().is_none());
    assert_eq!(SEEN.load(Ordering::Relaxed), 0);
    let one = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    assert_eq!(one.channels().collect::<Vec<_>>(), [(1, "books")]);
    assert!(!one.visible(7));
    assert_eq!(
        one.send(4, gate::SendAction::Pin, true).await,
        Err(GateRefusal::Hidden)
    );
    assert_eq!(
        one.send(1, gate::SendAction::Pin, true).await,
        Err(GateRefusal::Denied)
    );
    assert_eq!(
        one.send(1, gate::SendAction::Send, false).await,
        Err(GateRefusal::Denied)
    );
    assert_eq!(one.send(1, gate::SendAction::Send, true).await, Ok(()));
    let mut more = places();
    more.insert(8, "other".into());
    let added = gate.begin().narrow(Some((member(1), more))).await.unwrap();
    assert!(added.visible(8));
    assert_eq!(SEEN.load(Ordering::Relaxed), 4);
    let two = gate
        .begin()
        .narrow(Some((member(2), places())))
        .await
        .unwrap();
    assert!(two.visible(4));
    assert_eq!(SEEN.load(Ordering::Relaxed), 7);
    gate.changed();
    assert!(!two.visible(4));
    assert_eq!(one.finish(7), Err(GateRefusal::Changed));
    let request = gate.begin();
    live.set_on("notes", false);
    assert!(matches!(
        request.narrow(Some((member(2), places()))).await,
        Err(GateRefusal::Changed)
    ));
}

#[tokio::test(start_paused = true)]
async fn a_failed_view_is_never_cached_or_reused_for_a_new_lower_channel() {
    static COUNT: AtomicUsize = AtomicUsize::new(0);
    static PLUGIN: Hooks = Hooks(|r| {
        r.narrow::<gate::View1, _, _>(|_, ask| async move {
            if COUNT.fetch_add(1, Ordering::Relaxed) == 0 {
                return vec![];
            }
            ask.subjects
                .iter()
                .map(|p| {
                    if p.channel() == Some(3) {
                        Narrowing::Hide
                    } else {
                        Narrowing::Allow
                    }
                })
                .collect()
        });
    });
    let gate = Views::new(start(&PLUGIN)).server("space".into());
    assert!(matches!(
        gate.begin().narrow(Some((member(1), places()))).await,
        Err(GateRefusal::Hidden)
    ));
    for _ in 0..2 {
        let view = gate
            .begin()
            .narrow(Some((member(1), places())))
            .await
            .unwrap();
        assert!(view.visible(1));
    }
    assert_eq!(COUNT.load(Ordering::Relaxed), 2);
    let mut extra = places();
    extra.insert(3, "new".into());
    let view = gate.begin().narrow(Some((member(1), extra))).await.unwrap();
    assert!(!view.visible(3));
    assert_eq!(COUNT.load(Ordering::Relaxed), 3);
}

#[tokio::test(start_paused = true)]
async fn pin_is_declared_opted_in_and_applied_before_channel_overrides() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.widens(&[SafeBit::Pin]);
        r.after::<perms::Effective1, _, _>(|_, mut rights| async move {
            rights.add(SafeBit::Pin);
            rights
        });
    });
    let gate = Views::new(start(&PLUGIN)).server("space".into());
    let view = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    let none = view.rights(&BTreeSet::new()).await.unwrap().unwrap();
    let own = Perm::BanMembers.bit();
    assert_eq!(none.before_channel(), Ok(own));
    let enabled = BTreeSet::from(["notes".to_string()]);
    let rights = view.rights(&enabled).await.unwrap().unwrap();
    assert_eq!(rights.before_channel(), Ok(own | Perm::PinMessages.bit()));
    assert_eq!(rights.pin_actor(true), Ok(None));
    assert_eq!(rights.pin_actor(false), Ok(Some("notes")));
    assert_eq!(
        serde_json::to_value(rights.answer().unwrap()).unwrap(),
        serde_json::json!({"bits": own, "caps": ["pin"]})
    );
    let reader = gate
        .begin()
        .narrow(Some((Audience::Reader(caller(1)), places())))
        .await
        .unwrap();
    assert!(reader.rights(&enabled).await.unwrap().is_none());
    gate.changed();
    assert_eq!(rights.before_channel(), Err(GateRefusal::Changed));
}

#[tokio::test(start_paused = true)]
async fn routes_use_live_grants_and_uniform_missing_answers() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.replace::<routes::Place1, _, _>(|_, place| async move {
            assert_eq!(place.bound(), Ok(()));
            if place.value().channel() == Some(4) {
                return Err(Refusal::not_found());
            }
            Ok(r#"{"items":[]}"#.to_string())
        });
    });
    let live = start(&PLUGIN);
    let gate = Views::new(live.clone()).server("space".to_string());
    let view = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    let missing = Err(crate::ApiError::unknown_path());
    assert_eq!(
        view.route(1, "notes").await,
        Ok(serde_json::json!({"items": []}))
    );
    assert_eq!(view.route(2, "notes").await, missing);
    assert_eq!(view.route(4, "notes").await, missing);
    assert_eq!(view.route(1, "other").await, missing);
    live.set_on("notes", false);
    assert_eq!(view.route(1, "notes").await, missing);
}

#[tokio::test(start_paused = true)]
async fn message_draft_reenters_validation_before_a_single_commit() {
    static PLUGIN: Hooks = Hooks(|r| {
        r.before::<message::Create1, _, _>(|ctx, mut message| async move {
            message.set_text("edited");
            ctx.set_ext(&mut message, r#"{"ok":true}"#).unwrap();
            Step::Go(message)
        });
    });
    let gate = Views::new(start(&PLUGIN)).server("space".into());
    let view = gate
        .begin()
        .narrow(Some((member(1), places())))
        .await
        .unwrap();
    let answer = view
        .create_message(
            1,
            Ok(Some("before".into())),
            |draft| {
                if draft.text() == Some("edited") {
                    return Err(crate::ApiError::bad("Too long"));
                }
                Ok(())
            },
            |_| panic!("refused before writing"),
        )
        .await;
    assert_eq!(answer, Err(crate::ApiError::bad("Too long")));
    let answer = view
        .create_message(
            1,
            Ok(None),
            |_| Ok(()),
            |pending| {
                Box::pin(async move {
                    let message = pending.current()?;
                    assert!(message.encrypted());
                    assert_eq!(message.text(), None);
                    Ok(72)
                })
            },
        )
        .await
        .unwrap();
    assert_eq!(answer.id(), 72);
    assert_eq!(answer.ext("notes"), Some(r#"{"ok":true}"#));
}

#[test]
fn operation_body_vectors() {
    use crate::ops;
    use serde_json::Value;
    let doc: Value = serde_json::from_str(include_str!("../vectors/ops.json")).unwrap();
    let apidoc = &doc["apidoc"];
    let with = |c: &Value| match c.get("doc").and_then(Value::as_bool) {
        Some(true) => apidoc.clone(),
        _ => Value::Null,
    };
    for c in doc["project"].as_array().unwrap() {
        assert_eq!(
            ops::project_in(&c["value"], &c["schema"], &with(c)),
            c["want"],
            "{}",
            c["name"]
        );
    }
    for c in doc["undocumented"].as_array().unwrap() {
        let allowed: Vec<&str> = c["allowed"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let mut got = ops::undocumented_in(&c["value"], &c["schema"], &with(c), &allowed);
        got.sort();
        let want: Vec<String> = c["want"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect();
        assert_eq!(got, want, "{}", c["name"]);
    }
    for c in doc["merge"].as_array().unwrap() {
        let changed = ops::project_in(&c["changed"], &c["schema"], &with(c));
        assert_eq!(
            ops::merge_in(&c["core"], &changed, &c["schema"], &with(c)),
            c["want"],
            "{}",
            c["name"]
        );
    }
    for c in doc["stricter"].as_array().unwrap() {
        assert_eq!(
            ops::same_or_stricter(&c["stock"], &c["plugged"]).is_ok(),
            c["ok"].as_bool().unwrap(),
            "{}",
            c["name"]
        );
    }
}

#[tokio::test(start_paused = true)]
async fn no_account_hook_can_infer_a_hidden_bit_or_move_it_between_rows() {
    use crate::ops::AccountResponse;
    use rchat_server_api::points::http;
    use serde_json::{Value, json};
    static PLUGIN: Hooks = Hooks(|r| {
        r.after::<http::Me1, _, _>(|_, mut body| async move {
            let mut v: Value = serde_json::from_str(body.json()).unwrap();
            assert!(v.get("is_site_admin").is_none());
            assert!(v["servers"][0].get("owner").is_none());
            v["servers"].as_array_mut().unwrap().reverse();
            v["display_name"] = json!("Shown");
            body.set_json(v.to_string());
            body
        })
        .priority(10);
        r.after::<http::Me1, _, _>(|_, mut body| async move {
            body.set_json(r#"{"username":"kim","servers":[{"name":"other"}]}"#);
            body
        });
    });
    let live = start(&PLUGIN);
    let doc = json!({"components":{"schemas":{"Me":{
        "type":"object", "required":["username","servers"],
        "properties":{
            "username":{"type":"string"},
            "display_name":{"type":"string"},
            "servers":{"type":"array","items":{
                "type":"object","required":["name"],"properties":{"name":{"type":"string"}}
            }}
        }
    }}}});
    let projection = AccountResponse::from_document(&doc).unwrap();
    let core = json!({
        "username":"kim", "display_name":"Kim", "is_site_admin":true,
        "servers":[{"name":"a","owner":true},{"name":"b","owner":false}]
    });
    let result = projection.after(&live, &core).await;
    assert_eq!(result["display_name"], "Shown");
    assert_eq!(result["is_site_admin"], true);
    assert_eq!(result["servers"][0], json!({"name":"b","owner":false}));
    assert_eq!(result["servers"][1], json!({"name":"a","owner":true}));
    assert_eq!(live.strikes("notes"), 1);
}

#[test]
fn account_hooks_reject_cyclic_schemas_and_an_explicit_admin_flag() {
    use crate::ops::AccountResponse;
    use serde_json::json;
    for schema in [
        json!({"allOf":[{"$ref":"#/components/schemas/Me"}]}),
        json!({"properties":{"username":{"type":"string"},"is_site_admin":{"type":"boolean"}}}),
        json!({"$ref":"https://example.org/components/schemas/Me"}),
    ] {
        let doc = json!({"components":{"schemas":{"Me":schema}}});
        assert!(AccountResponse::from_document(&doc).is_none());
    }
}

struct EditorPlugin(&'static str, bool);

impl Plugin for EditorPlugin {
    fn about(&self) -> About {
        About::engine("Paper", "Edits documents.")
    }

    fn register(&self, r: &mut Registrar) -> Result<(), Setup> {
        r.provide_engine(self.0);
        if self.1 {
            r.narrow::<gate::View1, _, _>(|_, _| async { vec![Narrowing::Hide] });
        }
        Ok(())
    }
}

const EDITOR: &str = r#"{
    "format":1, "id":"paper", "name":"Paper", "version":"1.0.0",
    "homepage":"https://example.org", "licence":"MIT", "source":{"npm":{"paper":"1.0.0"}},
    "provides":[{"role":"editor","kind":"rich","shape":"rich@1","label":"Documents"}]
}"#;

#[test]
fn only_a_matching_engine_can_register_a_manifest() {
    static FEATURE: Hooks = Hooks(|r| {
        r.provide_engine(EDITOR);
    });
    static EDIT: EditorPlugin = EditorPlugin(EDITOR, false);
    static HIDE: EditorPlugin = EditorPlugin(EDITOR, true);
    static INVALID: EditorPlugin = EditorPlugin("{}", false);
    for (id, plugin) in [
        ("paper", &FEATURE as &'static dyn Plugin),
        ("paper", &HIDE),
        ("wrong", &EDIT),
        ("paper", &INVALID),
    ] {
        assert!(matches!(
            Live::start_with(&[(id, plugin)], Arc::new(Isolated), Run::Here),
            Err(crate::StartError::Engine { .. })
        ));
    }
    let live =
        Arc::new(Live::start_with(&[("paper", &EDIT)], Arc::new(Isolated), Run::Here).unwrap());
    let catalog = crate::engines::Editors::new(live, vec![], vec![]).unwrap();
    let listing = catalog.list(&[]);
    assert!(listing.engines.is_empty());
    assert_eq!(
        listing.admin["paper"],
        rchat_app_engines::Problem::MissingPackage
    );
}

#[test]
fn a_previous_schema_owns_its_prefix() {
    static NEVER: Hooks = Hooks(|_| panic!("ids must be checked before registration"));
    for id in ["notes_more", "notes_more_other"] {
        assert!(matches!(
            Live::start_set(
                &[(id, &NEVER)],
                Arc::new(Isolated),
                Run::Here,
                &[],
                &["notes"]
            ),
            Err(crate::StartError::Register { .. })
        ));
        assert!(matches!(
            Live::start_with(
                &[(id, &NEVER), ("notes", &NEVER)],
                Arc::new(Isolated),
                Run::Here
            ),
            Err(crate::StartError::Register { .. })
        ));
    }
    assert!(!crate::live::overlaps("note", "notes"));
    assert!(!crate::live::overlaps("note", "note"));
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
