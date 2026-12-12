use prost::Message;
use rchat_fed::call::{Origin, Ports};
use rchat_fed::health::{Event, Gate, Op, Why};
use rchat_fed::ids::letter_id;
use rchat_fed::levels::Service;
use rchat_fed::outbox::{
    Dispatch, Error, Evidence, Final, Forward, Lease, Note, Notice, Outbound, Pacer, Queued,
    Request, Wait,
};
use rchat_fed::outcomes::{Answer, Code, Job, Refusal};
use rchat_fed::pb::{
    ForwardRequest, ForwardResponse, NoticeKind, NoticeRequest, PingDetail, ReportReason,
};
use rchat_fed::policy::{Mode, Policy, Scope};
use rchat_fed::registry::{Fleet, MemoryWarmth};

use crate::envelope::a;
use crate::support::{T0, hello, ours, said};

const HOST: &str = "b.example:8443";
const SUBJECT: &str = "bob@b.example:8443";

fn host() -> Origin {
    Origin::accept("https://b.example:8443", &Ports::Any).unwrap()
}

struct Test {
    fleet: Fleet,
    policy: Policy,
    pacer: Pacer,
}

impl Test {
    fn new() -> Self {
        let mut policy = Policy::default();
        for scope in [Scope::All, Scope::JoinElsewhere, Scope::AcceptMembers] {
            policy.set_mode(scope, Mode::Any);
        }
        let mut test = Self {
            policy,
            fleet: Fleet::new(ours()),
            pacer: Pacer::default(),
        };
        test.refresh(0);
        test
    }

    fn refresh(&mut self, t: i64) {
        let mut info = hello();
        info.budgets.insert(Service::Servers, 1200);
        info.budgets.insert(Service::Reports, 120);
        self.fleet.step(HOST, &said(info, T0 + t), T0 + t);
    }

    fn out(&mut self) -> Outbound<'_, MemoryWarmth> {
        Outbound {
            fleet: &mut self.fleet,
            ports: &Ports::Any,
            policy: &self.policy,
            pacer: &mut self.pacer,
        }
    }

    fn send(&mut self, item: &mut Queued, t: i64) -> Dispatch {
        match item.lease(&mut self.out(), &a(), T0 + t).unwrap() {
            Lease::Send(send) => send,
            Lease::Wait(why) => panic!("unexpected wait {why:?}"),
        }
    }

    fn wait(&mut self, item: &mut Queued, t: i64) -> Wait {
        match item.lease(&mut self.out(), &a(), T0 + t).unwrap() {
            Lease::Send(_) => panic!("unexpected send"),
            Lease::Wait(why) => why,
        }
    }
}

fn leave() -> Queued {
    Queued::new(
        Request::leave(host(), "garden@home".into(), "ana".into(), false).unwrap(),
        T0,
        7,
    )
    .unwrap()
}

fn report() -> Queued {
    let id = letter_id(b"reported");
    let earlier = letter_id(b"earlier");
    let other = letter_id(b"unrelated");
    let local = "ana@a.example";
    let row = Evidence {
        letter: "l",
        id: &id,
        author: SUBJECT,
        order: 5,
    };
    let context = [
        Evidence {
            letter: "l",
            id: &other,
            author: local,
            order: 1,
        },
        Evidence {
            letter: "l",
            id: &other,
            author: SUBJECT,
            order: 6,
        },
        Evidence {
            letter: "o",
            id: &other,
            author: SUBJECT,
            order: 2,
        },
        Evidence {
            letter: "l",
            id: &earlier,
            author: SUBJECT,
            order: 2,
        },
    ];
    let make = |scope| {
        Request::letter_report(
            host(),
            ReportReason::Spam,
            &row,
            &context,
            scope,
            Note::default(),
        )
    };
    assert!(make(Forward::default()).unwrap().is_none());
    let request = make(Forward::WithEarlier).unwrap().unwrap();
    assert_ne!(
        request.reference(),
        make(Forward::Reported).unwrap().unwrap().reference()
    );
    Queued::new(request, T0, 7).unwrap()
}

fn error(code: Code, refusal: Option<Refusal>) -> Result<&'static [u8], Answer> {
    Err(Answer {
        code,
        refusal,
        now: None,
        their_now: None,
        retry_after: Some(20),
        until: None,
    })
}

#[test]
fn a_forward_is_opt_in_and_stays_byte_identical_across_retries() {
    let mut t = Test::new();
    let mut row = report();
    let first = t.send(&mut row, 0);
    let decoded = ForwardRequest::decode(first.body()).unwrap();
    assert_eq!(
        decoded.message_ids,
        [letter_id(b"reported"), letter_id(b"earlier")]
    );
    assert_eq!(decoded.note, "");
    assert_eq!(decoded.subject, SUBJECT);
    assert_eq!(decoded.r#ref.len(), 16);
    assert!(!first.body().windows(13).any(|w| w == b"ana@a.example"));
    assert_eq!(t.wait(&mut row, 29), Wait::Until(T0 + 30));
    let retry = t.send(&mut row, 30);
    assert_eq!(retry.body(), first.body());
    assert_ne!(retry.authorization(), first.authorization());
    assert_eq!(
        row.settle(&mut t.out(), T0 + 30, first, Ok(&[])),
        Err(Error::Stale)
    );
    // A protobuf default response decodes, but is not a receipt.
    assert_eq!(
        row.settle(&mut t.out(), T0 + 30, retry, Ok(&[])),
        Ok(Job::Retry)
    );
    assert_eq!(row.finished(), None);
    let last = t.send(&mut row, 40);
    let received = ForwardResponse { received: true }.encode_to_vec();
    assert_eq!(
        row.settle(&mut t.out(), T0 + 40, last, Ok(&received)),
        Ok(Job::Done)
    );
    assert_eq!(t.wait(&mut row, 41), Wait::Finished(Final::Delivered));
    assert!(!row.removable(T0 + 7 * 86_400));
    assert!(row.removable(T0 + 40 + 7 * 86_400));
}

#[test]
fn pausing_and_reopening_does_not_consume_attempts() {
    let mut t = Test::new();
    let mut row = leave();
    t.policy.set_mode(Scope::All, Mode::Off);
    assert!(matches!(
        t.wait(&mut row, 0),
        Wait::Gate(Gate::No {
            why: Why::Blocked,
            ..
        })
    ));
    t.policy.set_mode(Scope::All, Mode::Any);
    t.fleet.step(HOST, &Event::Op(Op::Block), T0 + 1);
    assert!(matches!(t.wait(&mut row, 1), Wait::Gate(_)));
    t.fleet.step(HOST, &Event::Op(Op::Unblock), T0 + 2);
    t.refresh(3);
    let mut out = t.out();
    let ports = Ports::Only([443].into());
    out.ports = &ports;
    assert!(matches!(
        row.lease(&mut out, &a(), T0 + 3),
        Ok(Lease::Wait(Wait::Gate(_)))
    ));
    assert_eq!(row.attempts(), 0);
    let send = t.send(&mut row, 4);
    assert_eq!(send.deadline(), T0 + 34);
    assert_eq!(row.attempts(), 1);
    assert_eq!(
        row.settle(&mut t.out(), T0 + 5, send, Ok(&[])),
        Ok(Job::Done)
    );
}

#[test]
fn two_slots_per_destination_and_service_specific_or_global_holds() {
    for (code, reason, global) in [
        (Code::ResourceExhausted, None, false),
        (Code::Unavailable, Some(Refusal::Busy), true),
    ] {
        let mut t = Test::new();
        let mut first = leave();
        let mut second = leave();
        let mut third = leave();
        let mut other = report();
        let send = t.send(&mut first, 0);
        let _active = t.send(&mut second, 0);
        assert_eq!(t.wait(&mut third, 0), Wait::Capacity);
        first
            .settle(&mut t.out(), T0, send, error(code, reason))
            .unwrap();
        assert!(matches!(
            t.wait(&mut third, 19),
            Wait::Gate(Gate::No { why: Why::Held, .. })
        ));
        if global {
            assert!(matches!(
                t.wait(&mut other, 19),
                Wait::Gate(Gate::No { why: Why::Held, .. })
            ));
        } else {
            let send = t.send(&mut other, 19);
            other
                .settle(
                    &mut t.out(),
                    T0 + 19,
                    send,
                    error(Code::InvalidArgument, None),
                )
                .unwrap();
        }
        let _resume = t.send(&mut first, 20);
        assert_eq!(third.attempts(), 0);
    }
}

#[test]
fn unimplemented_only_becomes_terminal_after_a_fresh_hello() {
    let mut t = Test::new();
    let mut row = leave();
    let send = t.send(&mut row, 0);
    let answer = || error(Code::Unimplemented, None);
    assert_eq!(
        row.settle(&mut t.out(), T0, send, answer()),
        Ok(Job::HelloThenRetry)
    );
    assert_eq!(t.wait(&mut row, 1), Wait::Refresh { stamp: false });
    t.refresh(2);
    let next = t.send(&mut row, 3);
    assert_eq!(
        row.settle(&mut t.out(), T0 + 4, next, answer()),
        Ok(Job::Fail)
    );
    assert_eq!(row.finished(), Some(Final::Unsupported));
}

#[test]
fn ping_has_ids_only_and_expires_even_on_an_identity_hold() {
    let mut t = Test::new();
    let request = Request::notice(
        host(),
        "garden".into(),
        "bob".into(),
        Notice::Ping {
            channel: 33,
            message: 200,
        },
    )
    .unwrap();
    let mut row = Queued::new(request, T0, 7).unwrap();
    let send = t.send(&mut row, 0);
    let wire = NoticeRequest::decode(send.body()).unwrap();
    assert_eq!(wire.kind, NoticeKind::Ping as i32);
    let ping = PingDetail::decode(wire.detail.as_slice()).unwrap();
    assert_eq!((ping.channel, ping.message), (33, 200));
    row.settle(
        &mut t.out(),
        T0,
        send,
        error(Code::PermissionDenied, Some(Refusal::Identity)),
    )
    .unwrap();
    assert_eq!(t.wait(&mut row, 3600), Wait::Identity);
    assert_eq!(t.wait(&mut row, 7 * 86400), Wait::Finished(Final::Expired));
}

#[test]
fn a_requested_hello_observes_a_later_host_hold() {
    let mut t = Test::new();
    let mut job = leave();
    let send = t.send(&mut job, 0);
    let answer = error(Code::Unimplemented, None);
    assert_eq!(
        job.settle(&mut t.out(), T0, send, answer),
        Ok(Job::HelloThenRetry)
    );
    t.fleet
        .step(HOST, &Event::OutBusy { until: T0 + 30 }, T0 + 1);
    assert_eq!(
        t.wait(&mut job, 29),
        Wait::Gate(Gate::No {
            why: Why::Held,
            until: Some(T0 + 30),
        })
    );
    assert_eq!(t.wait(&mut job, 30), Wait::Refresh { stamp: false });
    assert_eq!(job.attempts(), 1);
}
