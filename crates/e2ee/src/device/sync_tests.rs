//! Three devices of two accounts and a delivery service whose commits are checked and merged
//! as the instance does: groups made, joined, read, rotated and joined again.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use super::api::Directory;
use super::core::{Core, Limits, SetUp, Setup};
use super::groups::{MemberLeaf, next_leaf_map};
use super::host::{Host, Sealing};
use super::policy::DirectoryTrust;
use super::sim::{Ds, Fresh, Mem, Server, SimHost, run};
use super::sync::{Event, GroupState, GroupStatus, Hooks, Me, Progress, Site, Sync};
use crate::codec::{self, Kind};

// KeyPackages are checked against the system's clock, so the instance's clock starts there.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}
const SPACE: &str = "abababababababababababababababab";
const GID: &str = "0123456789abcdef0123456789abcdef";

struct SimHooks {
    site: RefCell<Site>,
    fresh: Site,
    refreshed: Cell<u32>,
    trust: DirectoryTrust,
    events: RefCell<Vec<Event>>,
    waits: RefCell<Vec<u64>>,
}

impl Hooks for SimHooks {
    type Trust = DirectoryTrust;

    fn site(&self) -> Site {
        self.site.borrow().clone()
    }

    async fn refresh_site(&self) {
        self.refreshed.set(self.refreshed.get() + 1);
        *self.site.borrow_mut() = self.fresh.clone();
    }

    fn trust(&self) -> &DirectoryTrust {
        &self.trust
    }

    async fn saw_directory(&self, _: &str, _: &Directory) {}

    fn emit(&self, event: Event) {
        self.events.borrow_mut().push(event);
    }

    async fn wait(&self, ms: u64) {
        self.waits.borrow_mut().push(ms);
    }

    fn random(&self) -> f64 {
        0.5
    }
}

type Device = Sync<SimHost, SimHooks>;

struct World {
    alice: Rc<RefCell<Server>>,
    bob: Rc<RefCell<Server>>,
    now: u64,
}

fn site(ds_key: Option<String>) -> Site {
    Site {
        host: "chat.example.com".into(),
        ds_key,
        compliance_key: None,
        catchup_max_mib: 64,
        keypackages_per_device: 8,
        keypackage_days: 56,
    }
}

impl World {
    fn new() -> World {
        let now = now();
        let alice = Server::new("alice", now);
        let bob = Server::new("bob", now);
        let ds = alice.borrow().ds.clone();
        bob.borrow_mut().ds = ds.clone();
        ds.borrow_mut()
            .accounts
            .insert("alice".into(), alice.clone());
        ds.borrow_mut().accounts.insert("bob".into(), bob.clone());
        World { alice, bob, now }
    }

    fn ds(&self) -> Rc<RefCell<Ds>> {
        self.alice.borrow().ds.clone()
    }

    // A device of `server`'s account on storage `mem`, set up (the account's first device
    // makes its key), and its sync started.
    fn device_on(
        &self,
        server: &Rc<RefCell<Server>>,
        session: &str,
        seed: u64,
        mem: Rc<Mem>,
    ) -> Device {
        let host = SimHost::with_mem(server, session, seed, mem);
        let core = Rc::new(run(Core::start(host, true)).expect("starts"));
        let username = server.borrow().username.clone();
        let o = SetUp {
            username: &username,
            shared: false,
            label: "Test",
            limits: Limits {
                keypackages_per_device: 8,
                keypackage_days: 56,
            },
        };
        let setup = run(core.set_up(o, Some(&Fresh))).expect("sets up");
        assert!(matches!(setup, Setup::Registered { .. } | Setup::Bound));
        let info = core.device().unwrap().unwrap();
        let s = site(Some(self.ds().borrow().key()));
        let hooks = SimHooks {
            site: RefCell::new(s.clone()),
            fresh: s,
            refreshed: Cell::new(0),
            trust: DirectoryTrust,
            events: RefCell::new(Vec::new()),
            waits: RefCell::new(Vec::new()),
        };
        let me = Me {
            username,
            device: info.id,
            signature_pub: info.signature_pub,
        };
        let sync = Sync::new(core, hooks, me);
        run(sync.start()).expect("starts");
        sync
    }

    fn device(&self, server: &Rc<RefCell<Server>>, session: &str, seed: u64) -> Device {
        self.device_on(server, session, seed, Rc::new(Mem::default()))
    }

    fn plan(&self, gid: &str, users: &[&str]) {
        let users = users.iter().map(|u| (*u).to_owned()).collect();
        self.ds()
            .borrow_mut()
            .plans
            .insert(gid.into(), (SPACE.into(), "dm".into(), users));
    }

    // `creator` starts the DM group; `joiners` are added by the service and join by Welcome.
    fn dm(&self, creator: &Device, joiners: &[&Device]) {
        self.plan(GID, &["alice", "bob"]);
        let made =
            run(creator.on_create_request(GID, SPACE, "dm", false, false, &creator_id(creator)));
        assert_eq!(made, Ok(true));
        let refs: Vec<String> = joiners
            .iter()
            .map(|d| {
                self.ds()
                    .borrow_mut()
                    .propose_add(GID, &creator_id(d), self.now)
            })
            .collect();
        let epoch = creator.status(GID).unwrap().epoch;
        let ok = run(creator.on_commit_request(GID, epoch, &refs, "add", &creator_id(creator)));
        assert_eq!(ok, Ok(true));
        for d in joiners {
            run(d.on_welcome(&creator_id(d))).expect("joins");
        }
    }
}

fn creator_id(d: &Device) -> String {
    d.me().device.clone()
}

fn content_of(d: &Device, epoch: u64) -> Vec<u8> {
    let core = d.core();
    run(core.exports_of(Sealing::Own, GID))
        .unwrap()
        .into_iter()
        .find(|e| e.epoch == epoch)
        .map(|e| e.content.to_vec())
        .expect("the epoch's secret")
}

fn self_updates(d: &Device, n: usize) {
    for _ in 0..n {
        run(d.rotate_now(GID)).expect("rotates");
    }
}

#[test]
fn three_devices_make_join_and_read_one_group() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    let a2 = w.device(&w.alice, "a2", 3);
    w.dm(&a1, &[&b1, &a2]);
    let epoch = a1.status(GID).unwrap().epoch;
    assert_eq!(epoch, 1);
    for d in [&b1, &a2] {
        assert_eq!(
            d.status(GID),
            Some(GroupStatus {
                epoch,
                state: GroupState::Live
            })
        );
    }
    assert_eq!(run(a1.core().members(GID)).unwrap().len(), 3);
    assert_eq!(content_of(&a1, 1), content_of(&b1, 1));
    assert_eq!(content_of(&a1, 1), content_of(&a2, 1));
    assert_eq!(a1.group_of("d:7").as_deref(), Some(GID));
    // Bob renews his keys; the others read the commit from the log.
    self_updates(&b1, 1);
    let last = w.ds().borrow().next;
    for d in [&a1, &a2] {
        run(d.on_handshake(GID, last)).expect("reads");
        assert_eq!(d.status(GID).unwrap().epoch, 2);
    }
    assert_eq!(content_of(&a1, 2), content_of(&b1, 2));
    assert_eq!(content_of(&a2, 2), content_of(&b1, 2));
    // The account's own second device shows as unapproved to the first while pending.
    let held: Vec<_> = a1
        .hooks()
        .events
        .borrow()
        .iter()
        .filter_map(|e| match e {
            Event::Holds { holds, .. } => Some(holds.own_unapproved.len()),
            _ => None,
        })
        .collect();
    assert!(held.contains(&1));
}

#[test]
fn a_log_of_twenty_commits_is_read_in_order() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    self_updates(&b1, 20);
    let last = w.ds().borrow().next;
    run(a1.on_handshake(GID, last)).expect("reads");
    assert_eq!(a1.status(GID).unwrap().epoch, 21);
    assert_eq!(content_of(&a1, 21), content_of(&b1, 21));
    assert!(w.ds().borrow().externals.is_empty());
}

#[test]
fn a_conflict_is_read_and_tried_again_and_a_refusal_stops() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    w.ds().borrow_mut().refuse_commits.push(409);
    run(b1.rotate_now(GID)).unwrap();
    assert_eq!(b1.status(GID).unwrap().epoch, 2);
    assert_eq!(b1.hooks().waits.borrow().len(), 1);
    let wait = b1.hooks().waits.borrow()[0];
    assert!((125..=2_000).contains(&wait));
    w.ds().borrow_mut().refuse_commits.push(400);
    run(b1.rotate_now(GID)).unwrap();
    assert_eq!(b1.status(GID).unwrap().epoch, 2);
}

#[test]
fn a_commit_request_for_an_epoch_that_moved_on_is_left() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    self_updates(&b1, 1);
    let before = w.ds().borrow().commits.len();
    let ok = run(a1.on_commit_request(GID, 1, &[], "remove", &creator_id(&a1)));
    assert_eq!(ok, Ok(false));
    assert_eq!(w.ds().borrow().commits.len(), before);
    assert_eq!(a1.status(GID).unwrap().epoch, 2);
}

#[test]
fn storage_rolled_back_to_an_older_epoch_joins_again() {
    let w = World::new();
    let mem = Rc::new(Mem::default());
    let a1 = w.device_on(&w.alice, "a1", 1, mem.clone());
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let saved = mem.snapshot();
    self_updates(&b1, 3);
    let last = w.ds().borrow().next;
    run(a1.on_handshake(GID, last)).unwrap();
    assert_eq!(a1.status(GID).unwrap().epoch, 4);
    // The storage comes back from before those commits, having read the log further.
    mem.restore(saved);
    let read = w.ds().borrow().next;
    mem.edit(
        super::host::StoreName::Groups,
        &super::host::Key::text(GID),
        |g| {
            g["after"] = read.into();
        },
    );
    let again = w.device_on(&w.alice, "a1", 1, mem);
    assert_eq!(again.status(GID).unwrap().epoch, 1);
    self_updates(&b1, 1);
    let last = w.ds().borrow().next;
    run(again.on_handshake(GID, last)).unwrap();
    assert_eq!(w.ds().borrow().externals, [GID]);
    let now = again.status(GID).unwrap();
    assert_eq!(now.state, GroupState::Live);
    assert_eq!(now.epoch, 6);
    let last = w.ds().borrow().next;
    run(b1.on_handshake(GID, last)).unwrap();
    assert_eq!(content_of(&again, 6), content_of(&b1, 6));
    assert!(
        again
            .hooks()
            .events
            .borrow()
            .iter()
            .any(|e| matches!(e, Event::Gap { .. }))
    );
}

#[test]
fn a_pruned_log_joins_again_during_catch_up() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    self_updates(&b1, 2);
    w.ds().borrow_mut().prune(GID);
    self_updates(&b1, 1);
    run(a1.catch_up()).unwrap();
    assert_eq!(w.ds().borrow().externals, [GID]);
    assert_eq!(a1.status(GID).unwrap().state, GroupState::Live);
    let progress: Vec<Option<Progress>> = a1
        .hooks()
        .events
        .borrow()
        .iter()
        .filter_map(|e| match e {
            Event::Progress(p) => Some(*p),
            _ => None,
        })
        .collect();
    assert_eq!(
        progress,
        [
            Some(Progress { done: 0, total: 1 }),
            Some(Progress { done: 1, total: 1 }),
            None
        ]
    );
}

#[test]
fn a_commit_adding_someone_outside_the_dm_pauses_the_group() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let carol = Server::new("carol", w.now);
    carol.borrow_mut().ds = w.ds();
    let c1 = w.device(&carol, "c1", 4);
    // Bob's device commits the add directly, past its own checks.
    let r = w
        .ds()
        .borrow_mut()
        .propose_add(GID, &creator_id(&c1), w.now);
    run(b1.core().stage(
        GID,
        &codec::unb64u(&w.ds().borrow().groups[GID].log.last().unwrap().data).unwrap(),
    ))
    .unwrap();
    let made = run(b1.core().commit(GID, &[r], false)).unwrap();
    let id = w
        .ds()
        .borrow_mut()
        .take_commit(GID, 1, &made.commit, &made.group_info, None, w.now)
        .unwrap();
    run(a1.on_handshake(GID, id)).unwrap();
    assert_eq!(
        a1.status(GID),
        Some(GroupStatus {
            epoch: 1,
            state: GroupState::Paused
        })
    );
    assert!(a1.paused(GID));
    assert!(
        w.ds()
            .borrow()
            .problems
            .contains(&(GID.to_owned(), "policy".to_owned()))
    );
}

#[test]
fn a_create_request_keeps_the_group_or_drops_it_when_taken() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    w.plan(GID, &["alice", "bob"]);
    let me = creator_id(&a1);
    assert_eq!(
        run(a1.on_create_request(GID, SPACE, "dm", false, false, &me)),
        Ok(true)
    );
    assert_eq!(
        a1.status(GID),
        Some(GroupStatus {
            epoch: 0,
            state: GroupState::Live
        })
    );
    let other = "fedcba9876543210fedcba9876543210";
    w.plan(other, &["alice", "bob"]);
    w.ds().borrow_mut().refuse_create = Some(409);
    assert_eq!(
        run(a1.on_create_request(other, SPACE, "dm", false, false, &me)),
        Ok(false)
    );
    assert_eq!(a1.status(other), None);
    assert!(run(a1.core().members(other)).is_err());
    assert_eq!(
        run(a1.on_create_request(GID, SPACE, "dm", false, false, &"ff".repeat(16))),
        Ok(false)
    );
}

#[test]
fn a_held_delivery_key_of_another_suite_is_read_again_before_a_group_is_made() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    *a1.hooks().site.borrow_mut() = site(Some(codec::b64u(&[3; 32])));
    w.plan(GID, &["alice", "bob"]);
    let me = creator_id(&a1);
    assert_eq!(
        run(a1.on_create_request(GID, SPACE, "dm", false, false, &me)),
        Ok(true)
    );
    assert_eq!(a1.hooks().refreshed.get(), 1);
}

#[test]
fn key_packages_are_topped_up_below_half_the_stock_and_the_last_resort_at_two_weeks() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let me = creator_id(&a1);
    let count = |w: &World| w.ds().borrow().packages.get(&me).map_or(0, |l| l.len());
    assert_eq!(count(&w), 8);
    run(a1.top_up()).unwrap();
    assert_eq!(count(&w), 8);
    w.ds().borrow_mut().packages.insert(me.clone(), Vec::new());
    w.alice.borrow_mut().last_resort_at = Some(w.now - 15 * 86_400);
    run(a1.top_up()).unwrap();
    assert_eq!(count(&w), 9);
    run(a1.on_key_packages_low(&"b2".repeat(16), 0)).unwrap();
    assert_eq!(count(&w), 9);
}

#[test]
fn self_updates_fall_due_a_week_after_the_last_own_commit_within_the_next_hour() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    w.plan(GID, &["alice", "bob"]);
    let me = creator_id(&a1);
    run(a1.on_create_request(GID, SPACE, "dm", false, false, &me)).unwrap();
    assert_eq!(a1.self_update_due(GID), Some(w.now + 7 * 86_400 + 1_800));
}

#[test]
fn three_failed_decrypts_in_a_row_ask_to_join_again() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    w.plan(GID, &["alice", "bob"]);
    let me = creator_id(&a1);
    run(a1.on_create_request(GID, SPACE, "dm", false, false, &me)).unwrap();
    let fails = |n| (0..n).fold(false, |asked, _| a1.note_decrypt(GID, false) || asked);
    assert!(!fails(3));
    assert!(!a1.note_decrypt(GID, true));
    assert!(!fails(3));
    assert!(fails(1));
}

#[test]
fn a_restarted_device_reads_the_next_commit_from_what_it_kept() {
    let w = World::new();
    let mem = Rc::new(Mem::default());
    let a1 = w.device_on(&w.alice, "a1", 1, mem.clone());
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    drop(a1);
    let again = w.device_on(&w.alice, "a1", 1, mem);
    self_updates(&b1, 1);
    let last = w.ds().borrow().next;
    run(again.on_handshake(GID, last)).unwrap();
    assert_eq!(again.status(GID).unwrap().epoch, 2);
    assert_eq!(content_of(&again, 2), content_of(&b1, 2));
    assert!(w.ds().borrow().externals.is_empty());
    let kept = run(again.core().groups()).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].epoch, kept[0].own_at), (2, Some(w.now)));
}

#[test]
fn the_leaf_map_closes_an_interval_when_its_leaf_changes_hands() {
    let leaf = |index, device: &str, key: u8, kind| MemberLeaf {
        index,
        kind,
        username: "u".into(),
        device_id: device.into(),
        signature_pub: vec![key; 32],
    };
    let first = next_leaf_map(
        &[],
        &[leaf(0, "d0", 1, Kind::Device), leaf(1, "-", 2, Kind::Guest)],
        0,
    );
    let spans: Vec<_> = first
        .iter()
        .map(|i| (i.leaf, i.device.clone(), i.from, i.to))
        .collect();
    assert_eq!(spans, [(0, "d0".to_owned(), 0, None)]);
    let second = next_leaf_map(&first, &[leaf(0, "d1", 2, Kind::Device)], 3);
    let spans: Vec<_> = second
        .iter()
        .map(|i| (i.leaf, i.device.clone(), i.from, i.to))
        .collect();
    assert_eq!(
        spans,
        [
            (0, "d0".to_owned(), 0, Some(2)),
            (0, "d1".to_owned(), 3, None)
        ]
    );
}

#[test]
fn a_merge_keeps_both_epochs_with_their_times_and_the_device_clock_ends_window_keys() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let kept = run(a1.core().exports_of(Sealing::Own, GID)).unwrap();
    let spans: Vec<_> = kept.iter().map(|e| (e.epoch, e.end.is_some())).collect();
    assert_eq!(spans, [(0, true), (1, false)]);
    assert!(kept[0].call.is_empty());
    let windows = run(a1.core().ratchets(Sealing::Own, GID)).unwrap();
    assert!(windows.iter().any(|r| r.epoch == 1 && r.end.is_none()));
    let host = a1.core().host();
    host.device_ms.set(host.device_now_ms() + 90 * 86_400_000);
    assert_eq!(run(a1.core().sweep_windows()).unwrap(), 1);
    let left = run(a1.core().ratchets(Sealing::Own, GID)).unwrap();
    assert!(left.iter().all(|r| r.epoch == 1 && r.window > 0));
}

#[test]
fn a_welcome_that_fails_its_binding_leaves_a_kept_group_as_it_was() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let kept = run(a1.core().exports_of(Sealing::Own, GID)).unwrap().len();
    assert_eq!(kept, 2);
    // The service takes this device out and adds it back, serving a Welcome for the group it
    // still keeps, while the instance's facts say another host.
    let me = creator_id(&a1);
    let bob = creator_id(&b1);
    for remove in [true, false] {
        let r = match remove {
            true => w.ds().borrow_mut().propose_remove(GID, 0, w.now),
            false => w.ds().borrow_mut().propose_add(GID, &me, w.now),
        };
        let epoch = b1.status(GID).unwrap().epoch;
        let reason = if remove { "remove" } else { "add" };
        assert_eq!(
            run(b1.on_commit_request(GID, epoch, &[r], reason, &bob)),
            Ok(true)
        );
    }
    a1.hooks().site.borrow_mut().host = "other.example".into();
    run(a1.on_welcome(&me)).unwrap();
    assert!(
        w.ds()
            .borrow()
            .problems
            .contains(&(GID.to_owned(), "binding".to_owned()))
    );
    assert_eq!(
        run(a1.core().exports_of(Sealing::Own, GID)).unwrap().len(),
        kept
    );
    assert_eq!(run(a1.core().groups()).unwrap().len(), 1);
    assert_eq!(run(a1.core().position(GID)).unwrap().map(|p| p.0), Some(1));
}

fn inner(from: &Device, exp: u32, text: &str) -> Vec<u8> {
    format!(
        r#"{{"v":1,"k":"msg","id":"i1","ts":1,"from":{{"u":"{}","d":"{}"}},"exp":{exp},"fk":"{}","text":"{text}"}}"#,
        from.me().username,
        from.me().device,
        codec::b64u(&[7; 32])
    )
    .into_bytes()
}

fn fields_of(env: &str, scope: &str) -> super::content::Fields {
    let e = crate::envelope::Envelope::decode(&codec::unb64u(env).unwrap()).unwrap();
    super::content::Fields {
        group: codec::hex(&e.group_id),
        epoch: e.epoch,
        leaf: e.sender_leaf,
        timer: e.timer,
        window: e.window,
        row: 1,
        scope: scope.into(),
        thread_root: 0,
        target: 0,
    }
}

#[test]
fn content_sealed_by_one_device_opens_on_the_others() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    for exp in [0, 300] {
        let sealed = run(a1
            .core()
            .seal_content(GID, "d:7", &inner(&a1, exp, "hi"), 1, 0))
        .unwrap()
        .expect("seals");
        let f = fields_of(&sealed.env, "d:7");
        assert_eq!(f.timer, exp);
        let key = codec::unb64u(&a1.me().signature_pub).unwrap();
        let signer = super::content::Signer {
            public: &key,
            username: &a1.me().username,
            device: &a1.me().device,
        };
        let opened = run(b1
            .core()
            .open_content(&f, &sealed.env, &sealed.frank, &signer))
        .unwrap();
        let super::owner::OpenedContent::Opened(opened) = opened else {
            panic!("opens");
        };
        let super::content::Opened::Ok(s) = *opened else {
            panic!("opens: {opened:?}");
        };
        assert_eq!(s.head.exp, exp);
        let other = super::content::Fields {
            epoch: 9,
            ..f.clone()
        };
        assert_eq!(
            run(b1
                .core()
                .open_content(&other, &sealed.env, &sealed.frank, &signer))
            .unwrap(),
            super::owner::OpenedContent::MissingEpoch
        );
    }
    assert_eq!(
        run(a1
            .core()
            .seal_content(GID, "d:7", &inner(&a1, 7, "odd timer"), 1, 0))
        .unwrap(),
        None
    );
}

#[test]
fn a_key_backup_carries_epochs_and_trust_to_a_device_that_opens_its_header() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let phrase = [8u8; 32];
    let phrase_pub = codec::b64u(&super::core::kem_pub_of(&phrase));
    let (pubs_sig, header) = run(a1.core().seal_backup("alice", 1, &phrase_pub)).unwrap();
    assert!(!pubs_sig.is_empty());
    run(a1.core().keep_backup(1, &phrase_pub)).unwrap();
    let facts = run(a1.core().backup()).unwrap().expect("a backup");
    assert_eq!((facts.version, facts.items_version), (1, 1));
    let (items, upto) = run(a1.core().backup_items("alice"))
        .unwrap()
        .expect("items");
    assert!(items.iter().any(|i| i.kind == "epochs"));
    run(a1.core().backup_done(&upto)).unwrap();
    let (again, _) = run(a1.core().backup_items("alice"))
        .unwrap()
        .expect("items");
    assert!(again.is_empty());
    // A second device of the account opens the header with the phrase and restores.
    let a2 = w.device(&w.alice, "a2", 3);
    let opened = run(a2
        .core()
        .open_header("alice", 1, &codec::b64u(&phrase), &header))
    .unwrap();
    let (identity_pub, seq) = opened.expect("opens");
    assert_eq!(
        (identity_pub, seq),
        w.alice.borrow().account.clone().unwrap()
    );
    run(a2.core().keep_backup(1, &phrase_pub)).unwrap();
    let restored = run(a2.core().restore_items("alice", &items)).unwrap();
    assert_eq!(restored.failed, 0);
    assert!(restored.epochs >= 2);
    assert_eq!(content_of(&a2, 1), content_of(&a1, 1));
    assert_eq!(
        run(a2
            .core()
            .open_header("alice", 1, &codec::b64u(&[9; 32]), &header))
        .unwrap(),
        None
    );
}

#[test]
fn a_keys_file_moves_epochs_and_the_current_account_key() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let plain = run(a1.core().keys_payload(true)).unwrap();
    let a2 = w.device(&w.alice, "a2", 3);
    let (public, seq) = w.alice.borrow().account.clone().unwrap();
    let took = run(a2.core().take_keys(&plain, Some(&public), seq))
        .unwrap()
        .expect("takes");
    assert_eq!(took.identity, super::owner::KeysIdentity::Imported);
    assert!(took.epochs >= 2);
    assert_eq!(run(a2.core().identity()).unwrap().unwrap().public, public);
    let bobs = run(b1.core().take_keys(&plain, None, 0)).unwrap();
    assert_eq!(bobs, Err(super::owner::KeysRefused::OtherAccount));
    assert_eq!(
        run(a2.core().take_keys(b"not json", None, 0)).unwrap(),
        Err(super::owner::KeysRefused::Damaged)
    );
}

#[test]
fn call_keys_agree_between_the_devices_of_a_group() {
    let w = World::new();
    let a1 = w.device(&w.alice, "a1", 1);
    let b1 = w.device(&w.bob, "b1", 2);
    w.dm(&a1, &[&b1]);
    let state = run(a1.core().call_state(GID))
        .unwrap()
        .expect("in the group");
    assert_eq!(state.epoch, 1);
    assert_eq!(state.epochs[0].1.len(), 2);
    let ask = super::owner::CallKeyAsk {
        epoch: 1,
        mode_seq: 0,
        leaf: 1,
        source: 2,
        instance: vec![5; 4],
    };
    let past = super::owner::CallKeyAsk {
        epoch: 0,
        ..ask.clone()
    };
    let mine = run(a1
        .core()
        .call_keys(GID, "d:7", &[1; 16], &[ask.clone(), past.clone()]))
    .unwrap();
    let theirs = run(b1.core().call_keys(GID, "d:7", &[1; 16], &[ask])).unwrap();
    assert_eq!(mine[0], theirs[0]);
    assert!(mine[0].is_some());
    assert_eq!(mine[1], None);
}
