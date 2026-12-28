use prost::Message;
use rchat_fed::call::{Call, Origin, Ports, sign_call, verify_call};
use rchat_fed::health::{Dir, Event, Op, Why};
use rchat_fed::pb::{JoinRequest, Person, join_request::How};
use rchat_fed::policy::{Incoming, Mode, Policy, Rule, Scope};
use rchat_fed::registry::Fleet;
use rchat_fed::servers::{
    Credential, JOIN, Join, JoinFacts, Membership, PUSH, Refusal, Status, calls_per_minute,
};

use crate::envelope::{Ctx, a};
use crate::support::{T0, ours, said, signed};

fn origin(host: &str) -> Origin {
    Origin::accept(&format!("https://{host}"), &Ports::Any).unwrap()
}

fn open() -> Policy {
    let mut policy = Policy::default();
    for scope in [Scope::All, Scope::AcceptMembers, Scope::JoinElsewhere] {
        policy.set_mode(scope, Mode::Any);
    }
    policy
}

fn known() -> Fleet {
    let mut fleet = Fleet::new(ours());
    let kid = a().kid;
    let mut hello = signed(&kid, &[&kid], &[&kid]);
    hello.budgets.insert(Service::Servers, 1200);
    fleet.step("a.example", &said(hello, T0), T0);
    fleet
}

async fn incoming<'a>(
    fleet: &mut Fleet,
    policy: &Policy,
    method: &str,
    body: &'a [u8],
) -> Result<Incoming<'a>, Why> {
    let mut ctx = Ctx::new();
    let signed = sign_call(
        &a(),
        &Call {
            aud: &ctx.aud,
            method,
            body,
            now: T0,
            jti: [23; 16],
            stamp: &[],
        },
    );
    let verified = verify_call(Some(&signed.authorization), method, body, &mut ctx)
        .await
        .unwrap();
    policy.incoming(fleet, verified, T0)
}

#[test]
fn host_rules_keep_ports_and_member_and_holder_roles_separate() {
    let peer = origin("x.school.example:8443");
    let mut policy = Policy::default();
    assert!(!policy.permits(&peer, JOIN, Dir::In));
    policy.set_mode(Scope::All, Mode::Any);
    policy.set_mode(Scope::AcceptMembers, Mode::Listed);
    policy.set_host(&peer, Scope::AcceptMembers, Rule::Allow);
    assert!(policy.permits(&peer, JOIN, Dir::In));
    assert!(policy.permits(&peer, PUSH, Dir::Out));
    assert!(!policy.permits(&peer, JOIN, Dir::Out));
    assert!(!policy.permits(&peer, PUSH, Dir::In));
    assert!(!policy.permits(&origin("x.school.example"), JOIN, Dir::In));
    assert!(!policy.set_domain("example", Scope::All, Rule::Block));
    assert!(!policy.set_domain("x.school.example", Scope::All, Rule::Block));
    assert!(policy.set_domain("school.example", Scope::All, Rule::BlockIn));
    assert!(!policy.permits(&peer, JOIN, Dir::In));
    assert!(policy.permits(&peer, PUSH, Dir::Out));
    assert!(policy.set_domain("school.example", Scope::All, Rule::Block));
    assert!(!policy.permits(&peer, PUSH, Dir::Out));
    assert!(!policy.permits(&peer, "/rchat.fed.v1.ServersService/Unknown", Dir::Out));
}

fn request() -> JoinRequest {
    JoinRequest {
        username: "ana".into(),
        server: "garden@home".into(),
        person: Some(Person {
            username: "ana".into(),
            ..Default::default()
        }),
        how: Some(How::Code("secret".into())),
        document: false,
    }
}

async fn read(request: &JoinRequest) -> Result<Join, Refusal> {
    let bytes = request.encode_to_vec();
    Join::read(incoming(&mut known(), &open(), JOIN, &bytes).await.unwrap())
}

#[tokio::test]
async fn authenticate_before_using_the_username_or_the_join_secret() {
    let mut fleet = known();
    let body = request().encode_to_vec();
    fleet.step("a.example", &Event::Op(Op::BlockIn), T0);
    assert_eq!(
        incoming(&mut fleet, &open(), JOIN, &body).await.err(),
        Some(Why::Blocked)
    );
    let mut fleet = known();
    fleet.step("a.example", &Event::Op(Op::Distrust(a().kid)), T0);
    assert_eq!(
        incoming(&mut fleet, &open(), JOIN, &body).await.err(),
        Some(Why::Identity)
    );
    let mut other = request();
    other.username = "ana@b.example".into();
    assert!(matches!(read(&other).await, Err(Refusal::Malformed(_))));
    let mut other = request();
    other.person.as_mut().unwrap().username = "admin".into();
    assert!(matches!(read(&other).await, Err(Refusal::Malformed(_))));
    let mut other = request();
    other.how = None;
    assert!(matches!(read(&other).await, Err(Refusal::Unrecognized)));
    for invalid in [
        How::Open(false),
        How::Code(String::new()),
        How::Password(Vec::new()),
    ] {
        other.how = Some(invalid);
        assert!(matches!(read(&other).await, Err(Refusal::Hidden)));
    }
    other.how = Some(How::Open(true));
    assert!(read(&other).await.is_ok());
    let join = read(&request()).await.unwrap();
    assert_eq!(join.caller().qualified(), "ana@a.example");
    let rules = Membership {
        mode: Mode::Any,
        ..Default::default()
    };
    let admitted = join
        .admit(facts(&rules), |who, server, credential| {
            who.username() == "ana"
                && server == "garden@home"
                && matches!(credential, Credential::Code("secret"))
        })
        .unwrap();
    assert_eq!(admitted.caller().host(), &origin("a.example"));
    assert_eq!(admitted.person().username, "ana");
}

fn facts(rules: &Membership) -> JoinFacts<'_> {
    JoinFacts {
        server: "garden@home",
        qualified: "ana@a.example",
        rules,
        site_cap: 1,
        remote_members: 0,
        status: Status::New,
    }
}

#[tokio::test]
async fn join_rules_apply_under_the_membership_lock() {
    let req = request();
    let yes = |_: &_, _: &str, _: Credential<'_>| true;
    let mut rules = Membership::default();
    assert_eq!(
        read(&req)
            .await
            .unwrap()
            .admit(facts(&rules), |_, _, _| false)
            .err(),
        Some(Refusal::Hidden)
    );
    assert_eq!(
        read(&req).await.unwrap().admit(facts(&rules), yes).err(),
        Some(Refusal::Closed)
    );
    rules.mode = Mode::Listed;
    assert_eq!(
        read(&req).await.unwrap().admit(facts(&rules), yes).err(),
        Some(Refusal::ListsOnly)
    );
    rules.allow.insert(origin("a.example"));
    rules.banned.insert(origin("a.example"));
    assert_eq!(
        read(&req).await.unwrap().admit(facts(&rules), yes).err(),
        Some(Refusal::HostBanned)
    );
    rules.banned.clear();
    rules.end_to_end = true;
    assert_eq!(
        read(&req).await.unwrap().admit(facts(&rules), yes).err(),
        Some(Refusal::Encrypted)
    );
    rules.end_to_end = false;
    for (status, refusal) in [
        (Status::MemberBanned, Refusal::Banned),
        (Status::LocalName, Refusal::NameTaken),
        (Status::New, Refusal::MemberCap),
    ] {
        let row = JoinFacts {
            status,
            remote_members: 1,
            ..facts(&rules)
        };
        assert_eq!(
            read(&req).await.unwrap().admit(row, yes).err(),
            Some(refusal)
        );
    }
    let row = JoinFacts {
        status: Status::Member,
        remote_members: 1,
        ..facts(&rules)
    };
    assert!(read(&req).await.unwrap().admit(row, yes).is_ok());
}

#[test]
fn per_member_budgets_saturate_at_the_ceiling() {
    assert_eq!(calls_per_minute(1200, 30, 120_000, 15), 1650);
    assert_eq!(calls_per_minute(1200, 30, 120_000, usize::MAX), 120_000);
}

use rchat_fed::levels::Service;
use rchat_fed::outbox::{Outbound, Pacer};
use rchat_fed::outcomes::{Answer, Code, Job, Refusal as Reply};
use rchat_fed::pb::{Frame, Item, PushRequest, PushResponse, RealtimeRequest};
use rchat_fed::servers::REALTIME;
use rchat_fed::servers::stream::{
    Batch, Delivery, Error, FrameAction, FrameError, Inbox, Limits, Stream,
};

const START: i64 = T0 * 1000;
const MSG: &[u8] = br#"{"type":"message","id":42}"#;

fn stream() -> Stream {
    Stream::new(origin("a.example"), [5; 16], 7, Limits::default()).unwrap()
}

fn sender() -> rchat_fed::call::Signer {
    rchat_fed::call::Signer {
        origin: "https://b.example".to_owned(),
        ..a()
    }
}

fn begin(
    s: &mut Stream,
    fleet: &mut Outbound<'_, rchat_fed::registry::MemoryWarmth>,
    ms: i64,
) -> Option<Batch> {
    s.begin(START + ms, fleet, &sender(), |_, _, _| true)
        .unwrap()
}

async fn frame(
    stream: &mut Stream,
    who: &str,
    id: u8,
    action: FrameAction,
) -> Result<FrameAction, FrameError> {
    let wire = RealtimeRequest {
        frames: vec![Frame {
            conn: vec![id; 8],
            username: who.into(),
            msg: br#"{"type":"subscribe"}"#.to_vec(),
        }],
    }
    .encode_to_vec();
    let incoming = incoming(&mut known(), &open(), REALTIME, &wire)
        .await
        .unwrap();
    stream
        .realtime(incoming, START, |_, _, _, _| action)
        .unwrap()
        .pop()
        .unwrap()
        .map(|f| f.action)
}

fn start_stream(s: &mut Stream, fleet: &mut Outbound<'_, rchat_fed::registry::MemoryWarmth>) {
    let reset = begin(s, fleet, 0).unwrap();
    assert!(PushRequest::decode(reset.body()).unwrap().resync);
    assert_eq!(s.finish(START, fleet, reset, Ok(&[])), Ok(Job::Done));
}

#[tokio::test]
async fn filters_coalesce_only_live_authorized_sockets() {
    let mut fleet = Outbound {
        fleet: &mut known(),
        policy: &open(),
        ports: &Ports::Any,
        pacer: &mut Pacer::default(),
    };
    let mut stream = stream();
    start_stream(&mut stream, &mut fleet);
    assert_eq!(
        frame(&mut stream, "ana", 1, FrameAction::Keep).await,
        Err(FrameError::UnknownConn)
    );
    for id in 1..=5 {
        frame(&mut stream, "ana", id, FrameAction::Subscribe)
            .await
            .unwrap();
    }
    assert_eq!(
        frame(&mut stream, "ana", 6, FrameAction::Subscribe).await,
        Err(FrameError::Full)
    );
    assert_eq!(
        frame(&mut stream, "bob", 1, FrameAction::Subscribe).await,
        Err(FrameError::UnknownConn)
    );
    frame(&mut stream, "bob", 6, FrameAction::Subscribe)
        .await
        .unwrap();
    assert_eq!(stream.members(START), 2);
    stream
        .publish(MSG, START, |caller, _, _| caller.username() == "ana")
        .unwrap();
    assert!(begin(&mut stream, &mut fleet, 24).is_none());
    let batch = begin(&mut stream, &mut fleet, 25).unwrap();
    assert!(begin(&mut stream, &mut fleet, 26).is_none());
    let request = PushRequest::decode(batch.body()).unwrap();
    assert_eq!(request.items.len(), 1);
    assert_eq!(request.items[0].to.len(), 5);
    assert!(!request.items[0].to.contains(&vec![6; 8]));
    let ack = PushResponse {
        acked: 1,
        unknown_epoch: false,
    }
    .encode_to_vec();
    stream
        .finish(START + 26, &mut fleet, batch, Ok(&ack))
        .unwrap();
    assert_eq!(stream.pending(), 0);
    assert_eq!(stream.members(START + 60_000), 0);
}

#[tokio::test]
async fn reconnect_cannot_collect_a_previous_accounts_event() {
    let mut s = stream();
    let mut fleet = Outbound {
        fleet: &mut known(),
        policy: &open(),
        ports: &Ports::Any,
        pacer: &mut Pacer::default(),
    };
    start_stream(&mut s, &mut fleet);
    frame(&mut s, "ana", 1, FrameAction::Subscribe)
        .await
        .unwrap();
    s.publish(MSG, START, |_, _, _| true).unwrap();
    frame(&mut s, "ana", 1, FrameAction::Close).await.unwrap();
    frame(&mut s, "bob", 1, FrameAction::Subscribe)
        .await
        .unwrap();
    let batch = begin(&mut s, &mut fleet, 25).unwrap();
    let request = PushRequest::decode(batch.body()).unwrap();
    assert!(request.resync && request.items.is_empty());
    assert_eq!(request.epoch, 8);
}

#[tokio::test]
async fn retries_cannot_ack_later_events_or_cross_a_busy_hold() {
    let mut s = stream();
    let mut fleet = Outbound {
        fleet: &mut known(),
        policy: &open(),
        ports: &Ports::Any,
        pacer: &mut Pacer::default(),
    };
    start_stream(&mut s, &mut fleet);
    frame(&mut s, "ana", 1, FrameAction::Subscribe)
        .await
        .unwrap();
    s.publish(MSG, START, |_, _, _| true).unwrap();
    let first = begin(&mut s, &mut fleet, 25).unwrap();
    let retry = begin(&mut s, &mut fleet, 30_025).unwrap();
    assert_eq!(first.body(), retry.body());
    assert_ne!(first.authorization(), retry.authorization());
    assert_eq!(first.deadline(), START + 30_025);
    let late = PushResponse {
        acked: 1,
        unknown_epoch: false,
    }
    .encode_to_vec();
    assert_eq!(
        s.finish(START + 30_026, &mut fleet, first, Ok(&late)),
        Err(Error::Stale)
    );
    let busy = Answer {
        code: Code::Unavailable,
        refusal: Some(Reply::Busy),
        retry_after: Some(5),
        until: None,
        now: Some(0),
        their_now: None,
    };
    assert_eq!(
        s.finish(START + 30_026, &mut fleet, retry, Err(busy)),
        Ok(Job::Retry)
    );
    assert!(matches!(
        s.begin(START + 34_999, &mut fleet, &sender(), |_, _, _| true),
        Err(Error::Wait(_))
    ));
    let retry = begin(&mut s, &mut fleet, 35_000).unwrap();
    s.publish(MSG, START + 35_001, |_, _, _| true).unwrap();
    let forged = PushResponse {
        acked: 2,
        unknown_epoch: false,
    }
    .encode_to_vec();
    assert_eq!(
        s.finish(START + 35_002, &mut fleet, retry, Ok(&forged)),
        Err(Error::Malformed)
    );
    assert_eq!(s.pending(), 2);
    let reset = begin(&mut s, &mut fleet, 120_001).unwrap();
    assert!(PushRequest::decode(reset.body()).unwrap().resync);
    assert_eq!(s.pending(), 0);
}

fn push(epoch: u64, sequence: &[u64], resync: bool) -> Vec<u8> {
    PushRequest {
        stream: vec![1; 16],
        epoch,
        resync,
        items: sequence
            .iter()
            .map(|seq| Item {
                event: MSG.to_vec(),
                seq: *seq,
                to: vec![vec![2; 8]],
            })
            .collect(),
    }
    .encode_to_vec()
}

#[tokio::test]
async fn receive_claims_only_after_enqueue_and_resyncs_on_a_gap() {
    let mut inbox = Inbox::new(origin("a.example"));
    let mut fleet = known();
    let policy = open();
    let mut seen = Vec::new();
    for (epoch, ids, resync, expected) in [
        (1, &[][..], true, Some(0)),
        (1, &[1, 2], false, Some(2)),
        (1, &[1, 2], false, Some(2)),
        (1, &[2, 3], false, Some(3)),
        (1, &[4, 6], false, None),
        (1, &[5], false, None),
        (2, &[1], false, None),
        (2, &[], true, Some(0)),
        (2, &[], true, Some(0)),
        (1, &[], true, None),
        (1, &[4], false, None),
    ] {
        let wire = push(epoch, ids, resync);
        let input = incoming(&mut fleet, &policy, PUSH, &wire).await.unwrap();
        let reply = inbox
            .receive(input, |host, delivery| {
                assert_eq!(host.authority(), "a.example");
                match delivery {
                    Delivery::Resync => seen.push(0),
                    Delivery::Items(items) => seen.extend(items.iter().map(|i| i.seq)),
                }
                true
            })
            .unwrap();
        assert_eq!((!reply.unknown_epoch).then_some(reply.acked), expected);
    }
    assert_eq!(seen, [0, 1, 2, 3, 0]);
    let wire = push(2, &[1], false);
    let input = incoming(&mut fleet, &policy, PUSH, &wire).await.unwrap();
    assert_eq!(
        inbox.receive(input, |_, _| false).err(),
        Some(Error::Unavailable)
    );
    let input = incoming(&mut fleet, &policy, PUSH, &wire).await.unwrap();
    let reply = inbox
        .receive(input, |_, delivery| matches!(delivery, Delivery::Items(_)))
        .unwrap();
    assert_eq!(reply.acked, 1);
}

#[tokio::test]
async fn a_push_binds_the_paced_attempt_to_its_body_and_the_opposite_origin() {
    let mut s = stream();
    let mut fleet = Outbound {
        fleet: &mut known(),
        policy: &open(),
        ports: &Ports::Any,
        pacer: &mut Pacer::default(),
    };
    assert!(matches!(
        s.begin(START, &mut fleet, &a(), |_, _, _| true),
        Err(Error::Malformed)
    ));
    let batch = begin(&mut s, &mut fleet, 0).unwrap();
    let mut ctx = Ctx::new();
    ctx.aud = "https://a.example".to_owned();
    // The envelope fixture indexes cached keys by issuer. Encode a push in
    // the reverse direction with the same sender key for the verifier.
    let mut reverse = Stream::new(origin("b.example"), [5; 16], 7, Limits::default()).unwrap();
    let mut info = crate::support::hello();
    info.budgets.insert(Service::Servers, 1200);
    fleet.fleet.step("b.example", &said(info, T0), T0);
    let signed = reverse
        .begin(START, &mut fleet, &a(), |_, _, _| true)
        .unwrap()
        .unwrap();
    assert_eq!(batch.body(), signed.body());
    assert!(
        verify_call(Some(signed.authorization()), PUSH, signed.body(), &mut ctx)
            .await
            .is_err()
    );
    let mut ctx = Ctx::new();
    assert!(
        verify_call(Some(signed.authorization()), PUSH, MSG, &mut ctx)
            .await
            .is_err()
    );
    assert!(
        verify_call(Some(signed.authorization()), PUSH, signed.body(), &mut ctx)
            .await
            .is_ok()
    );
}
