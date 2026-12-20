use super::{
    contacts::{self, Change, Contact, Request, Row, State},
    conversations,
    dial::{self, Budget, Dialer, Held, OfferGate},
    hello::{self, Peer},
    pipe_ask, room_id,
};
use crate::proto::keys::{self, KeyPair};
use serde_json::{Value, json};

fn key(n: u8) -> KeyPair {
    KeyPair::from_seed([n; 32])
}

#[test]
fn requests_preserve_foreign_fields_and_cut_introductions_by_code_point() {
    let limits = contacts::Limits {
        intro_max: 2,
        intros_max: 1,
        certs_kept: 3,
        petname_max: 16,
    };
    let ik = key(1);
    let make = |intro: &str| Request {
        ik: ik.id(),
        certs: vec![keys::sign_cert(&ik, &key(2).pk, 5, "device").unwrap()],
        profile: keys::sign_profile(&ik, "Alice", 7, None).unwrap(),
        intro: intro.into(),
    };
    let (kind, mut c) = contacts::request(None, make("a\u{301}\u{202e}🌏x"), 2., &limits).unwrap();
    assert_eq!(kind, "new");
    assert_eq!(c.name, "Alice");
    assert_eq!(c.intros, ["á🌏"]);
    assert_eq!(c.certs.len(), 1);
    assert_eq!(
        contacts::request(Some(c.clone()), make("more"), 3., &limits).unwrap_err(),
        "limit"
    );
    c.extra.insert("future".into(), json!([{}]));
    let row: Contact = serde_json::from_value(json!(c)).unwrap();
    let buddy = row.apply(Change::Accept).unwrap();
    assert_eq!(buddy.state, State::Mutual);
    assert!(buddy.intros.is_empty());
    assert_eq!(json!(buddy)["future"], json!([{}]));
    assert_eq!(contacts::fold("Аlі\u{200b}cé"), "alice");
}

#[test]
fn a_device_move_is_distinct_from_a_fork_or_an_identity_reset() {
    let ik = key(1);
    let dk = key(2);
    let next = key(3);
    let r = keys::sign_revocation(&ik, &dk.id(), 2, Some(&next.id())).unwrap();
    let f = keys::sign_revocation(&ik, &dk.id(), 2, Some(&key(4).id())).unwrap();
    let previous = keys::sign_cert(&ik, &dk.pk, 1, "old").unwrap();
    let latest = keys::sign_cert(&ik, &next.pk, 3, "new").unwrap();
    let mut c = Contact::blank(ik.id(), 0., String::new());
    c.verified = true;
    c.devices(vec![previous, latest.clone()], vec![r.clone()], 4., 8);
    assert_eq!(c.certs, vec![latest]);
    assert!(c.verified);
    assert_eq!(c.notice.unwrap_or_default()["kind"], "moved");
    assert!(!hello::conflict(&next.id(), &c.revocations, &c.certs, &[]));
    assert!(hello::conflict(&next.id(), &c.revocations, &c.certs, &[f]));
    let mine = hello::check_yours(&json!({"revs":[r]}), &ik.id(), &dk.id(), &[], 1);
    assert_eq!(mine["moved"], r);
    assert_eq!(mine["conflict"], false);
}

#[test]
fn hello_reveals_only_the_fields_for_that_peer() {
    let fields = json!({"binding":"badge","profile":{},"certs":[1,2],"revs":[1,2],"yours":{},"rpref":"thread"});
    let mut peer = Peer {
        intro: Some("Hello".into()),
        ..Default::default()
    };
    let unseen = peer.hello(&fields, 1);
    assert_eq!(
        unseen,
        json!({"v":1,"t":"hello","rel":"none","certs":[1],"revs":[2],"profile":{}})
    );
    peer.state = Some(State::Incoming);
    let pending = peer.hello(&fields, 1);
    peer.ignored = true;
    assert_eq!(pending, peer.hello(&fields, 1));
    assert_eq!(pending["rel"], "pending");
    assert!(pending.get("binding").is_none());
    peer.state = Some(State::Outgoing);
    peer.ignored = false;
    assert_eq!(peer.hello(&fields, 1)["intro"], "Hello");
    assert_eq!(peer.hello(&fields, 1)["binding"], "badge");
    assert!(peer.profile(&fields).get("rpref").is_none());
    peer.state = Some(State::Mutual);
    assert_eq!(peer.profile(&fields)["rpref"], "thread");
    peer.member = true;
    peer.state = Some(State::Blocked);
    assert_eq!(peer.hello(&fields, 1), unseen);
    assert_eq!(peer.profile(&fields), json!({"t":"profile","profile":{}}));
    assert_eq!(
        peer.hello(&json!({"moved":3,"binding":"badge"}), 1),
        json!({"t":"hello","v":1,"rel":"none","moved":3})
    );
}

#[test]
fn hello_rejects_revoked_peers_and_ignores_foreign_signatures() {
    let ik = key(1);
    let dk = key(2);
    let cert = keys::sign_cert(&ik, &dk.pk, 1, "test").unwrap();
    let foreign = keys::sign_profile(&key(8), "Mallory", 5, None).unwrap();
    let read = |m: &Value| hello::read(m, &ik.id(), &dk.id(), cert.clone(), 2);
    let seen = read(&json!({"rel":"future","certs":[{}],"profile":foreign})).unwrap();
    assert_eq!(seen["rel"], "pending");
    assert_eq!(seen["asks"], false);
    assert_eq!(seen["certs"], json!([cert]));
    assert_eq!(seen["profile"], Value::Null);
    let rev = keys::sign_revocation(&ik, &dk.id(), 2, None).unwrap();
    assert!(read(&json!({"rel":"request","revs":[rev]})).is_none());
}

#[test]
fn slots_backoff_and_verification_are_scoped_to_the_current_attempt() {
    let mut d = Dialer::default();
    let first = d.begin("a").unwrap();
    assert!(d.begin("a").is_none());
    assert_eq!(d.slots(3, 4, 3, false), 0);
    assert_eq!(d.slots(3, 4, 3, true), 2);
    d.halt();
    let second = d.begin("a").unwrap();
    d.end("a", first, true, 0., &[5., 10.]);
    assert!(d.current("a", second));
    d.end("a", second, true, 0., &[5., 10.]);
    assert!(!d.available("a", 4., false));
    assert!(d.available("a", 4., true));
    assert!(d.available("a", 5., false));
    let third = d.begin("a").unwrap();
    d.end("a", third, true, 5., &[5., 10.]);
    assert!(!d.available("a", 14., false));
    d.ready("a");
    assert!(d.available("a", 6., false));
    for n in 0..5 {
        d.remember("a".into(), n.to_string())
    }
    assert!(!d.verified("b", "2"));
    assert!(!d.verified("a", "0"));
    assert!(d.verified("a", "1"));
    assert!(!d.verified("a", "4"));
    d.fallback("id".into(), 99.);
    assert_eq!(d.offered("id", 15., false), 1);
    assert_eq!(d.offered("id", 15., true), 2);
    assert_eq!(d.offered("id", 99., false), 2);
}

#[test]
fn kept_sessions_survive_eviction_and_both_sides_choose_the_same_initiator() {
    let budget = Budget {
        sessions: 3,
        member_sessions: 1,
    };
    let held = |contact, kept, last_useful| Held {
        contact,
        kept,
        last_useful,
    };
    let sessions = [
        held(true, false, 0.),
        held(false, true, 1.),
        held(false, false, 2.),
    ];
    assert_eq!(budget.victim(&sessions, &held(false, false, 3.)), Some(2));
    assert_eq!(budget.victim(&sessions, &held(true, false, 3.)), Some(0));
    assert_eq!(budget.victim(&sessions[..2], &held(false, false, 3.)), None);
    assert!(dial::probe_old("b", "a", true, "a", false));
    assert!(dial::probe_old("a", "b", false, "b", true));
    assert!(!dial::probe_old("a", "b", true, "b", true));
}

#[test]
fn offered_hosts_destination_and_timestamps_are_bound_to_the_device() {
    let dk = key(4);
    let from = keys::peer_id(&dk.pk);
    let relays = vec![String::from("example.test")];
    let body = json!({"from":from,"to":"b","relays":relays,"ts":3});
    let proof = json!({"dk":dk.id(),"ts":3,"sig":keys::sign_tagged(&dk.sk,keys::tag::OFFER,&body)});
    let candidate =
        |to: &str, hosts: &[String], now| hello::offer_device(&from, to, &proof, hosts, now, 2.);
    assert_eq!(candidate("b", &relays, 5.), Some(dk.id()));
    assert_eq!(candidate("c", &relays, 5.), None);
    assert_eq!(candidate("b", &[], 5.), None);
    assert_eq!(candidate("b", &relays, 6.), None);
    let mut gate = OfferGate::default();
    assert!(gate.check(10., 1));
    assert!(!gate.check(10., 1));
    assert!(gate.check(60010., 1));
    assert!(gate.hold("a".into(), 2, 1));
    assert!(!gate.hold("a".into(), 2, 1));
    gate.release("a");
    gate.release("a");
    assert!(gate.hold("a".into(), 2, 1));
}

#[test]
fn pinned_rooms_follow_device_order_and_never_show_ignored_contacts() {
    let me = key(9).id();
    let rows: Vec<Row> = (1..=4)
        .map(|n| Row {
            ik: key(n).id(),
            state: State::Mutual,
            ignored: n == 2,
            added: 0.,
            verified: false,
        })
        .collect();
    let ids: Vec<_> = rows.iter().map(|r| room_id(&r.ik, &me).unwrap()).collect();
    let pins = vec![ids[2].clone(), ids[1].clone(), ids[0].clone()];
    assert_eq!(
        conversations(&me, &rows, &pins).unwrap(),
        json!({"pinned":[2,0],"rows":[[3,ids[3]]]})
    );
    assert_eq!(
        pipe_ask(&json!({"n":1,"kind":"bulk","unexpected":56})),
        Some(json!({"n":1,"kind":"bulk"}))
    );
    assert!(pipe_ask(&json!({"n":-1})).is_none());
    assert!(pipe_ask(&json!({"n":9_007_199_254_740_992i64})).is_none());
}
