use rchat_crypto::{Suite, kem::DecapsulationKey};
use rchat_mesh::body::{self, Message, Prepared, Target};
use rchat_mesh::forward::{Forwarder, Outcome};
use rchat_mesh::frame::{EPOCH_UNIX, split};
use rchat_mesh::ids::IdsPosts;
use rchat_mesh::instance::{Content, Index, Instance, Limits, Uplink, WriteError};
use rchat_mesh::keys::{DeviceKey, KeyId, Reader, Scope, room_mesh_topic, route_of};
use rchat_mesh::offgrid::{Label, OffGrid, Receipt, Received};
use rchat_mesh::roots::Roster;
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store, frame_hash};
use std::collections::HashMap;

const MINUTE: u32 = 250_000;
const DAY: u32 = MINUTE / 1440;

fn scope() -> Scope {
    Scope::parse("c:12").unwrap()
}

fn route() -> [u8; 4] {
    route_of("8770f3c1-instance")
}

fn exchange() -> (DeviceKey, DeviceKey) {
    let instance = DecapsulationKey::from_seed(Suite::H1, &[42; 32]);
    let (app, request) = DeviceKey::pair(instance.encapsulation_key()).unwrap();
    assert_eq!(request.len(), 1121);
    let server = DeviceKey::accept(&instance, &request).unwrap();
    (app, server)
}

fn message(s: &str) -> Message {
    Message::Text {
        reply: None,
        text: s.to_owned(),
    }
}

#[derive(Default)]
struct Memory {
    next: HashMap<KeyId, u64>,
    last: Option<u64>,
    failed: bool,
}

impl Store for Memory {
    fn reserve(
        &mut self,
        key: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        let advance = update(self.next.get(&key).copied(), self.last)?;
        if self.failed {
            return Err(Refused::Persistence);
        }
        let (next, sent_at) = advance.fields();
        self.next.insert(key, next);
        self.last = Some(sent_at);
        Ok(advance)
    }
}

fn packet(reader: &Reader, device: Option<&DeviceKey>, n: u32, m: u32, msg: Message) -> Vec<u8> {
    let mut store = Memory::default();
    store.next.insert(reader.id(), u64::from(n));
    let node = Node::connected(true, Some(false), 30).unwrap();
    let tx = Send {
        node: &node,
        reader,
        authority: device.map_or(Authority::Room, Authority::Hosted),
        highest_accepted: None,
        now_unix: EPOCH_UNIX + u64::from(m) * 60,
    };
    tx.seal(&Prepared::new(&msg, device.is_none()).unwrap(), &mut store)
        .unwrap()
}

#[test]
fn scopes_and_pairing_reject_bad_inputs() {
    assert!(Scope::parse("").is_none());
    assert!(Scope::parse(&"s".repeat(65536)).is_none());
    let classical = DecapsulationKey::from_seed(Suite::C1, &[4; 32]);
    assert!(DeviceKey::pair(classical.encapsulation_key()).is_err());
    assert!(Node::connected(false, Some(false), 30).is_err());
    assert!(Node::connected(true, None, 30).is_err());
    assert!(Node::connected(true, Some(true), 30).is_err());
    assert!(Node::connected(true, Some(false), 1).is_err());
    let mut roster = Roster::new(scope(), route());
    assert!(roster.pair(1, 1, exchange().1, |_, _, _| None).is_err());
    assert!(roster.refresh(1, DAY, 7, |_, _, _| Some(true)).is_err());
}

#[test]
fn counters_only_advance_on_a_committed_write_and_never_wrap() {
    let reader = Reader::room(&[1; 32], &[2; 32], &scope(), DAY);
    let node = Node::connected(true, Some(false), 120).unwrap();
    let mut tx = Send {
        node: &node,
        reader: &reader,
        authority: Authority::Room,
        highest_accepted: Some(100),
        now_unix: EPOCH_UNIX + u64::from(MINUTE) * 60,
    };
    let mut store = Memory::default();
    store.next.insert(reader.id(), 4);
    let prepared = Prepared::new(&message("Cafe\u{301}\u{0}"), true).unwrap();
    store.failed = true;
    assert_eq!(tx.seal(&prepared, &mut store), Err(Refused::Persistence));
    store.failed = false;
    let bytes = tx.seal(&prepared, &mut store).unwrap();
    assert_eq!(split(&bytes).unwrap().head.counter, 101);
    assert!(reader.open(&bytes) == Some(message("Café")));
    assert_eq!(tx.seal(&prepared, &mut store), Err(Refused::Wait(120)));
    tx.now_unix += 120;
    tx.highest_accepted = Some(u32::MAX);
    assert_eq!(tx.seal(&prepared, &mut store), Err(Refused::Exhausted));
}

#[test]
fn only_compact_valid_reference_shapes_are_accepted() {
    assert_eq!(body::decode_target(&[2, 0x80, 0]), None);
    let mut overflow = vec![2];
    overflow.extend([0xff; 9]);
    overflow.push(2);
    assert_eq!(body::decode_target(&overflow), None);
    for flags in [3, 8, 12, 16, 255] {
        assert!(body::decode(&[flags, 1, 2, 3, 4, 5, 6, 7, 8]).is_none());
    }
    assert!(
        Prepared::new(
            &Message::React {
                target: Target::Id(1),
                emoji: "word".into()
            },
            false
        )
        .is_err()
    );
    assert!(Prepared::new(&Message::Delete(Target::Event([1; 8])), false).is_err());
    assert!(Prepared::new(&Message::Delete(Target::Id(1)), true).is_err());
    assert!(Prepared::new(&Message::Ack(vec![1; 41]), false).is_err());
    assert_eq!(
        Prepared::new(&message("hi"), false).unwrap().remaining(),
        174
    );
}

#[test]
fn paired_device_wrap_is_bound_to_scope_pairing_and_day() {
    let (device, server) = exchange();
    let mut roster = Roster::new(scope(), route());
    let pairing = roster.pair(1, 10, server, |_, _, _| Some(true)).unwrap();
    let mut roots = roster.refresh(10, DAY, 7, |_, _, _| Some(true)).unwrap();
    assert_eq!(roots.len(), 8);
    let first = &mut roots[0];
    assert!(first.open(&device, &scope(), &pairing).is_some());
    assert!(first.open(&device, &scope(), &[99; 16]).is_none());
    assert!(
        first
            .open(&device, &Scope::parse("c:13").unwrap(), &pairing)
            .is_none()
    );
    first.day += 1;
    assert!(first.open(&device, &scope(), &pairing).is_none());
}

#[test]
fn unpairing_then_leaving_replaces_only_exposed_roots() {
    let mut roster = Roster::new(scope(), route());
    let (alice, server) = exchange();
    let id = roster.pair(1, 10, server, |_, _, _| Some(true)).unwrap();
    let (other, server) = exchange();
    let other_id = roster.pair(2, 20, server, |_, _, _| Some(true)).unwrap();
    let old = roster.refresh(10, DAY, 7, |_, _, _| Some(true)).unwrap()[0]
        .open(&alice, &scope(), &id)
        .unwrap();
    assert!(!roster.remove_account(90, DAY).unwrap());
    roster.refresh(20, DAY, 7, |_, _, _| Some(true)).unwrap();
    roster.unpair_self(20);
    assert!(roster.remove_account(2, DAY).unwrap());
    let fresh = roster.refresh(10, DAY, 7, |_, _, _| Some(true)).unwrap()[0]
        .open(&alice, &scope(), &id)
        .unwrap();
    assert!(fresh.row > old.row);
    let mut inst = Instance::new(&roster, Limits::default());
    let index = Index::hosted(&roster);
    let mut send = |key, person: &DeviceKey, pairing: &[u8; 16]| {
        let root: &rchat_mesh::roots::Root = key;
        let reader = root.reader(route(), &scope(), pairing, DAY).unwrap();
        let bytes = packet(&reader, Some(person), 4, MINUTE, message("hello"));
        inst.uplink(&index, &bytes, MINUTE, |_| Ok(()))
    };
    assert_eq!(send(&old, &other, &other_id), Uplink::NotOurs);
    assert_eq!(send(&old, &alice, &id), Uplink::Accepted);
    assert_eq!(send(&fresh, &alice, &id), Uplink::Accepted);
}

#[test]
fn a_forgery_or_failed_delivery_never_takes_the_counter() {
    let (app, server) = exchange();
    let mut roster = Roster::new(scope(), route());
    let id = roster.pair(1, 10, server, |_, _, _| Some(true)).unwrap();
    let roots = roster.refresh(10, DAY, 0, |_, _, _| Some(true)).unwrap();
    let root = roots[0].open(&app, &scope(), &id).unwrap();
    let key = root.reader(route(), &scope(), &id, DAY).unwrap();
    let bytes = packet(&key, Some(&app), 9, MINUTE, message("private"));
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() ^= 1;
    let mut inst = Instance::new(&roster, Limits::default());
    let index = Index::hosted(&roster);
    assert_eq!(
        inst.uplink(&index, &bad, MINUTE, |_| unreachable!()),
        Uplink::Forged
    );
    assert_eq!(
        inst.uplink(&index, &bytes, MINUTE, |_| Err(WriteError::Retry)),
        Uplink::Later
    );
    assert_eq!(
        inst.uplink(&index, &bytes, MINUTE, |_| Err(WriteError::Forbidden)),
        Uplink::NotOurs
    );
    assert_eq!(
        inst.uplink(&index, &bytes, MINUTE, |d| {
            assert_eq!((d.account, d.device), (1, 10));
            assert!(matches!(d.content, Content::Opened(ref m) if m == &message("private")));
            Ok(())
        }),
        Uplink::Accepted
    );
    assert_eq!(
        inst.uplink(&index, &bytes, MINUTE, |_| unreachable!()),
        Uplink::Duplicate
    );
    let obsolete = root.reader(route(), &scope(), &id, DAY + 1).unwrap();
    let late = packet(&obsolete, Some(&app), 10, MINUTE + 1440, message("offline"));
    assert_eq!(
        inst.uplink(&index, &late, MINUTE + 1440, |_| Ok(())),
        Uplink::Accepted
    );
}

#[test]
fn an_epoch_index_never_needs_the_message_key() {
    let (app, server) = exchange();
    let mut roster = Roster::encrypted(scope(), route());
    roster.pair(1, 10, server, |_, _, _| Some(true)).unwrap();
    let key = Reader::e2e(route(), &[4; 32], &[5; 32], &scope(), b"leaf", DAY).unwrap();
    let mut posts = IdsPosts::default();
    posts.post(1, 10, [5; 32], DAY);
    let mut index = Index::encrypted(&roster);
    index.add_epoch(7, DAY, &posts, |_| Some(b"leaf".to_vec()));
    let mut inst = Instance::new(
        &roster,
        Limits {
            slow_minutes: 2,
            ..Limits::default()
        },
    );
    let frame = |n, m| packet(&key, Some(&app), n, m, message("hello"));
    let first = frame(2, MINUTE);
    assert_eq!(
        inst.uplink(&index, &first, MINUTE - 11, |_| unreachable!()),
        Uplink::Future
    );
    assert_eq!(
        inst.uplink(&index, &first, MINUTE + 31 * 1440, |_| unreachable!()),
        Uplink::Stale
    );
    assert_eq!(
        inst.uplink(&index, &first, MINUTE, |d| {
            assert!(matches!(d.content, Content::Encrypted(b) if b == first.as_slice()));
            Ok(())
        }),
        Uplink::Accepted
    );
    assert_eq!(
        inst.uplink(
            &index,
            &frame(1, MINUTE - 1),
            MINUTE + 30,
            |_| unreachable!()
        ),
        Uplink::SlowMode
    );
    assert_eq!(
        inst.uplink(&index, &frame(0, MINUTE - 2), MINUTE + 30, |_| Ok(())),
        Uplink::Accepted
    );
}

#[test]
fn offline_conflicting_bytes_are_resolved_by_receipt_and_deletes_are_final() {
    let key = Reader::hosted(route(), &[1; 32], &scope(), &[1; 16], DAY);
    let (app, _) = exchange();
    let (forger, _) = exchange();
    let real = packet(&key, Some(&app), 1, MINUTE, message("hello"));
    let fake = packet(&key, Some(&forger), 1, MINUTE, message("other"));
    let limits = Limits::default();
    let mut store = OffGrid::default();
    for bytes in [&fake, &real] {
        assert_eq!(
            store.receive(bytes, [&key], MINUTE, limits),
            Received::Shown
        );
    }
    assert_eq!(
        store.receive(&real, [&key], MINUTE, limits),
        Received::Duplicate
    );
    assert_eq!(store.view().len(), 2);
    let proof = Receipt {
        key: key.id(),
        counter: 1,
        minute: MINUTE,
        hash: frame_hash(&real),
    };
    store.confirm(proof).unwrap();
    assert_eq!(store.withdrawn(), 1);
    assert_eq!(store.view()[0].1, Label::Confirmed);
    let delete = packet(
        &key,
        Some(&app),
        2,
        MINUTE + 1,
        Message::Delete(Target::Mesh(key.address().sender, 1)),
    );
    store.receive(&delete, [&key], MINUTE + 1, limits);
    assert_eq!(store.view()[0].1, Label::UnconfirmedDelete);
    store.upload_result(frame_hash(&delete), Uplink::Later, MINUTE + 1);
    assert!(store.pending(route(), MINUTE + 60, limits).is_empty());
    assert_eq!(store.pending(route(), MINUTE + 61, limits).len(), 1);
    store
        .confirm(Receipt {
            key: key.id(),
            counter: 2,
            minute: MINUTE + 1,
            hash: frame_hash(&delete),
        })
        .unwrap();
    assert!(store.view().is_empty());
    let mut late = OffGrid::default();
    late.confirm(proof).unwrap();
    late.settle(key.id(), 2, &[1], MINUTE + 5).unwrap();
    late.settle(key.id(), 0, &[], MINUTE + 7).unwrap();
    assert_eq!(
        late.receive(&real, [&key], MINUTE + 7, limits),
        Received::Settled
    );
    assert_eq!(
        late.receive(&delete, [&key], MINUTE + 7, limits),
        Received::Settled
    );
}

#[test]
fn relays_need_a_listener_and_only_successful_publication_counts_as_delivery() {
    let key = Reader::room(&[1; 32], &[2; 32], &scope(), DAY);
    let a = key.address();
    let bytes = packet(&key, None, 42, MINUTE, message("room"));
    let mut corrupt = bytes.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    assert!(key.open(&corrupt).is_none());
    let limits = Limits::default();
    let mut f = Forwarder::new(1);
    assert_eq!(
        f.forward(1, &bytes, MINUTE, limits, |_, _| unreachable!()),
        Outcome::NoListener
    );
    f.listen(a.route, a.day, true);
    assert_eq!(
        f.forward(1, &bytes, MINUTE, limits, |_, _| false),
        Outcome::Retry
    );
    assert_eq!(
        f.forward(1, &bytes, MINUTE, limits, |_, _| unreachable!()),
        Outcome::OverCap
    );
    assert_eq!(
        f.forward(2, &bytes, MINUTE, limits, |topic, wire| {
            topic == room_mesh_topic(a.route, a.day) && wire == bytes.as_slice()
        }),
        Outcome::Published
    );
    assert_eq!(
        f.forward(1, &bytes, MINUTE + 1, limits, |_, _| unreachable!()),
        Outcome::Duplicate
    );
}

#[test]
fn access_refresh_denial_retires_the_device_and_its_held_day_roots() {
    let mut roster = Roster::new(scope(), route());
    let (app, server) = exchange();
    let pairing = roster.pair(1, 10, server, |_, _, _| Some(false)).unwrap();
    let old = roster.refresh(10, DAY, 1, |_, _, _| Some(false)).unwrap();
    let root = old[0].open(&app, &scope(), &pairing).unwrap();
    let key = root.reader(route(), &scope(), &pairing, DAY).unwrap();
    let bytes = packet(&key, Some(&app), 1, MINUTE, message("read only"));
    let mut inst = Instance::new(&roster, Limits::default());
    assert_eq!(
        inst.uplink(&Index::hosted(&roster), &bytes, MINUTE, |_| unreachable!()),
        Uplink::NotOurs
    );
    assert!(roster.refresh(10, DAY, 1, |_, _, _| None).is_err());
    assert!(roster.refresh(10, DAY, 1, |_, _, _| Some(true)).is_err());
    roster
        .pair(2, 20, exchange().1, |_, _, _| Some(true))
        .unwrap();
    let fresh = roster.refresh(20, DAY, 1, |_, _, _| Some(true)).unwrap();
    assert!(fresh[0].row > old[0].row);
}

#[test]
fn traffic_uses_both_adjacent_minutes_and_held_allowance_is_shared() {
    let mut roster = Roster::new(scope(), route());
    let mut devices = Vec::new();
    for device in [1, 2] {
        let (app, server) = exchange();
        let pairing = roster
            .pair(1, device, server, |_, _, _| Some(true))
            .unwrap();
        let roots = roster
            .refresh(device, DAY, 1, |_, _, _| Some(true))
            .unwrap();
        let root = roots[0].open(&app, &scope(), &pairing).unwrap();
        devices.push((app, root.reader(route(), &scope(), &pairing, DAY).unwrap()));
    }
    let mut inst = Instance::new(
        &roster,
        Limits {
            rate_secs: 120,
            held_per_hour: 10,
            ..Limits::default()
        },
    );
    let index = Index::hosted(&roster);
    let mut send = |i: usize, counter, claimed, now| {
        let (device, key) = &devices[i];
        let bytes = packet(key, Some(device), counter, claimed, message("batch"));
        inst.uplink(&index, &bytes, now, |_| Ok(()))
    };
    assert_eq!(send(0, 1, MINUTE + 1, MINUTE + 1), Uplink::Accepted);
    assert_eq!(send(0, 2, MINUTE, MINUTE + 1), Uplink::Accepted);
    assert_eq!(send(0, 3, MINUTE, MINUTE + 1), Uplink::OverBurst);
    for n in 0..10 {
        assert_eq!(
            send(n as usize % 2, n + 10, MINUTE + n, MINUTE + 100),
            Uplink::Accepted
        );
    }
    assert_eq!(send(1, 70, MINUTE + 12, MINUTE + 100), Uplink::Later);
    assert_eq!(send(1, 70, MINUTE + 12, MINUTE + 160), Uplink::Accepted);
}

#[test]
fn only_a_committed_copy_from_the_paired_node_updates_downlink_routes() {
    use rchat_mesh::gateway::{Directory, Gateway, Ingress, Record, Refused as BatchError};

    let (app, server) = exchange();
    let mut roster = Roster::new(scope(), route());
    let pairing = roster.pair(1, 10, server, |_, _, _| Some(true)).unwrap();
    let wrapped = roster.refresh(10, DAY, 0, |_, _, _| Some(true)).unwrap();
    let root = wrapped[0].open(&app, &scope(), &pairing).unwrap();
    let reader = root.reader(route(), &scope(), &pairing, DAY).unwrap();
    let make = |n| packet(&reader, Some(&app), n, MINUTE, message("hello"));
    let mut instance = Instance::new(&roster, Limits::default());
    let index = Index::hosted(&roster);
    let mut routes = Directory::default();
    routes.bind(10, 42);
    let now = EPOCH_UNIX + u64::from(MINUTE) * 60;
    let gateways = [Gateway([1; 16]), Gateway([2; 16]), Gateway([3; 16])];
    let [a, b, c] = gateways;
    let first = make(1);
    let record = Record {
        node: 42,
        received_at: now,
        frame: &first,
    };
    assert!(matches!(
        Ingress::default().admit(a, &[record], now),
        Err(BatchError::Disabled)
    ));
    let mut ingress = Ingress::enabled(8).unwrap();
    assert!(matches!(
        ingress.admit(a, &[record; 17], now),
        Err(BatchError::Size)
    ));
    assert!(matches!(
        ingress.admit(a, &[record; 9], now),
        Err(BatchError::Limited)
    ));
    let failed = ingress.admit(a, &[record], now).unwrap().deliver(
        &mut instance,
        &index,
        &mut routes,
        |_| Err(WriteError::Retry),
    );
    assert_eq!(failed, [Uplink::Later]);
    assert!(routes.targets(10, now, 6, |_| true).is_empty());
    for (gateway, node, n, delay, expected) in [
        (a, 42, 1, 0, Uplink::Accepted),
        (b, 42, 1, 1, Uplink::Duplicate),
        (c, 43, 2, 2, Uplink::Accepted),
        (b, 42, 3, 3, Uplink::Accepted),
        (a, 42, 4, 4, Uplink::Accepted),
        (c, 42, 5, 5, Uplink::Accepted),
    ] {
        let frame = make(n);
        let row = Record {
            node,
            received_at: u64::MAX,
            frame: &frame,
        };
        let results = ingress
            .admit(gateway, &[row], now + delay)
            .unwrap()
            .deliver(&mut instance, &index, &mut routes, |_| Ok(()));
        assert_eq!(results, [expected]);
        if delay <= 2 {
            assert!(routes.targets(10, now + delay, 6, |_| true) == vec![a]);
        }
    }
    assert!(routes.targets(10, now + 5, 6, |_| true) == vec![c, a]);
    assert!(routes.targets(10, now + 5, 6, |gateway| gateway != c) == vec![a]);
    assert!(
        routes
            .targets(10, now + 5 + 6 * 3600, 6, |_| true)
            .is_empty()
    );
    routes.revoke(10);
    assert!(routes.targets(10, now + 6, 6, |_| true).is_empty());
}

#[test]
fn persisted_root_and_device_work_with_the_live_transport() {
    let (device, server) = exchange();
    let pair = [7; 16];
    let mut wrapped =
        rchat_mesh::roots::wrap_stored(&server, &scope(), &pair, DAY, 41, &[3; 32]).unwrap();
    let root = wrapped.open(&device, &scope(), &pair).unwrap();
    let reader = root.reader(route(), &scope(), &pair, DAY).unwrap();
    let bytes = packet(&reader, Some(&device), 0, MINUTE, message("offline"));
    assert!(server.check_uplink(&bytes, DAY));
    assert!(!server.check_uplink(&bytes, DAY + 1));
    wrapped.row += 1;
    assert!(wrapped.open(&device, &scope(), &pair).is_none());
}
