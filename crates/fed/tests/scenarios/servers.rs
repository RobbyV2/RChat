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
    fleet.step("a.example", &said(signed(&kid, &[&kid], &[&kid]), T0), T0);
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
