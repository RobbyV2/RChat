use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use super::api::{self, Device, Directory, ReAuth, RotationRecord};
use super::approve::{ApproveQr, keys_hash};
use super::core::{
    Alarm, AlarmKind, Approved, Core, HeldKey, Limits, Received, RevokeReason, Revoked, SetUp,
    Setup, certified, device_fingerprint, own_key_alarm, rotate_now_shown, unapproved_alarms,
};
use super::host::{Key, Part, Sealing, StoreName};
use super::records::{DeviceRow, One, StoredExport, device_aad, group_aad, meta};
use super::sim::{Fresh, Mem, Refusing, Server, SimHost, run};
use crate::codec;
use crate::profile::SignatureKeys;

const NOW: u64 = 1_800_000_000;
const LIMITS: Limits = Limits {
    keypackages_per_device: 4,
    keypackage_days: 56,
};

fn alice(shared: bool) -> SetUp<'static> {
    SetUp {
        username: "alice",
        shared,
        label: "Firefox on Linux",
        limits: LIMITS,
    }
}

fn core(server: &Rc<RefCell<Server>>, session: &str, seed: u64) -> Core<SimHost> {
    run(Core::start(SimHost::new(server, session, seed), true)).expect("starts")
}

fn set_up(c: &Core<SimHost>, reauth: bool) -> Setup {
    let out = match reauth {
        true => run(c.set_up(alice(false), Some(&Fresh))),
        false => run(c.set_up::<Fresh>(alice(false), None)),
    };
    out.expect("sets up")
}

fn account(server: &Rc<RefCell<Server>>) -> (String, u32) {
    server.borrow().account.clone().expect("an account key")
}

#[test]
fn the_first_device_makes_the_account_key_and_a_second_waits() {
    let ds = Server::new("alice", NOW);
    let one = core(&ds, "s1", 1);
    assert_eq!(set_up(&one, false), Setup::First { renewed: false });
    assert!(ds.borrow().calls.is_empty());
    assert_eq!(
        set_up(&one, true),
        Setup::Registered {
            active: true,
            renewed: false
        }
    );
    let held = run(one.identity()).unwrap().expect("held");
    assert_eq!(held.public, account(&ds).0);
    let two = core(&ds, "s2", 2);
    assert_eq!(
        set_up(&two, true),
        Setup::Registered {
            active: false,
            renewed: false
        }
    );
    assert_eq!(run(two.identity()).unwrap(), None);
    assert_eq!(set_up(&two, false), Setup::Bound);
    let marks = run(one.marks()).unwrap().expect("marks");
    assert_eq!(marks.identity_seq, 1);
}

#[test]
fn a_first_device_cut_short_after_its_key_was_set_registers_as_it_is() {
    let ds = Server::new("alice", NOW);
    let host = SimHost::new(&ds, "s1", 1);
    host.net.fail_register.set(1);
    let c = run(Core::start(host, true)).unwrap();
    let cut = run(c.set_up(alice(false), Some(&Fresh)));
    assert_eq!(cut, Err(super::core::Fail::Refused(502)));
    let made = c.device().unwrap().expect("made");
    assert_eq!(run(c.identity()).unwrap().unwrap().public, account(&ds).0);
    assert_eq!(
        set_up(&c, false),
        Setup::Registered {
            active: true,
            renewed: false
        }
    );
    assert_eq!(c.device().unwrap().unwrap().id, made.id);
    let states: Vec<(String, String)> = ds
        .borrow()
        .devices
        .iter()
        .map(|d| (d.id.clone(), d.state.clone()))
        .collect();
    assert_eq!(states, [(made.id, "active".to_owned())]);
}

#[test]
fn a_key_set_meanwhile_makes_the_device_register_pending() {
    let ds = Server::new("alice", NOW);
    set_up(&core(&ds, "s1", 1), true);
    let mut host = SimHost::new(&ds, "s2", 2);
    host.net.hide_account = true;
    let two = run(Core::start(host, true)).unwrap();
    assert_eq!(
        set_up(&two, true),
        Setup::Registered {
            active: false,
            renewed: false
        }
    );
    assert_eq!(run(two.identity()).unwrap(), None);
}

#[test]
fn keys_kept_from_an_earlier_session_bind_the_next_one() {
    let ds = Server::new("alice", NOW);
    let mem = Rc::new(Mem::default());
    let first = run(Core::start(
        SimHost::with_mem(&ds, "s1", 1, mem.clone()),
        true,
    ))
    .unwrap();
    set_up(&first, true);
    let id = first.device().unwrap().unwrap().id;
    let again = run(Core::start(SimHost::with_mem(&ds, "s2", 1, mem), true)).unwrap();
    assert_eq!(set_up(&again, false), Setup::Bound);
    assert_eq!(again.device().unwrap().unwrap().id, id);
    assert_eq!(ds.borrow().devices.len(), 1);
    assert_eq!(ds.borrow().sessions["s2"], id);
}

#[test]
fn a_shared_computer_opens_only_with_its_session() {
    let ds = Server::new("alice", NOW);
    set_up(&core(&ds, "s1", 1), true);
    let mem = Rc::new(Mem::default());
    let c = run(Core::start(
        SimHost::with_mem(&ds, "s2", 2, mem.clone()),
        true,
    ))
    .unwrap();
    assert_eq!(
        run(c.set_up::<Fresh>(alice(true), None)).unwrap(),
        Setup::Registered {
            active: false,
            renewed: false
        }
    );
    assert!(c.device().unwrap().unwrap().shared);
    let code = run(c.ask()).unwrap();
    let back = run(Core::start(
        SimHost::with_mem(&ds, "s2", 2, mem.clone()),
        true,
    ))
    .unwrap();
    assert_eq!(run(back.ask()), Err(super::core::Fail::Locked));
    assert_eq!(
        run(back.set_up::<Fresh>(alice(true), None)).unwrap(),
        Setup::Bound
    );
    assert_eq!(run(back.ask()).unwrap(), code);
    let gone = run(Core::start(
        SimHost::with_mem(&ds, "s3", 2, mem.clone()),
        false,
    ))
    .unwrap();
    assert_eq!(gone.device().unwrap(), None);
    assert_eq!(mem.len(StoreName::Meta), 0);
}

const GID: &str = "abababababababababababababababab";
const OLD_ID: &str = "0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e0e";

fn bare(n: u8) -> String {
    codec::b64u(&[n; 32])
}

// Storage holding a device of the older suite and one epoch it read.
fn older_storage(seed: u64) -> (Rc<Mem>, SimHost, Rc<RefCell<Server>>) {
    let ds = Server::new("alice", NOW);
    let mem = Rc::new(Mem::default());
    let host = SimHost::with_mem(&ds, "s1", seed, mem.clone());
    run(super::host::Vault::ready(&host.vault)).unwrap();
    let seal = |aad: Vec<u8>, plain: &[u8]| host.vault.seal_now(Sealing::Own, &aad, plain);
    let row = DeviceRow {
        v: One,
        id: OLD_ID.into(),
        username: "alice".into(),
        signature_pub: bare(5),
        history_pub: bare(6),
        shared: false,
        secret: seal(device_aad("secret", OLD_ID), &[7; 32]),
        history: seal(device_aad("history", OLD_ID), &[8; 32]),
        packages: seal(device_aad("packages", OLD_ID), &[]),
    };
    mem.put(
        StoreName::Meta,
        Some(Key::text(meta::DEVICE)),
        serde_json::to_value(&row).unwrap(),
    )
    .unwrap();
    let export = StoredExport {
        gid: GID.into(),
        epoch: 3,
        content: seal(group_aad("content", GID, 3), &[9; 32]),
        ephemeral: seal(group_aad("ephemeral", GID, 3), &[]),
        call: seal(group_aad("call", GID, 3), &[]),
        start: 1,
        end: None,
    };
    mem.put(
        StoreName::Exports,
        None,
        serde_json::to_value(&export).unwrap(),
    )
    .unwrap();
    (mem, host, ds)
}

fn old_device() -> Device {
    Device {
        chat_list: None,
        id: OLD_ID.into(),
        username: "alice".into(),
        kind: "device".into(),
        state: "active".into(),
        label: Some("Old".into()),
        created_at: 1,
        approved_at: Some(1),
        revoked_at: None,
        revoked_reason: None,
        signature_pub: bare(5),
        history_pub: bare(6),
        cert: Some(api::Cert {
            v: None,
            app: None,
            issued_at: 1,
            identity_seq: 1,
            sig: codec::b64u(&[0; 64]),
        }),
    }
}

fn older_account(ds: &Rc<RefCell<Server>>) {
    let mut s = ds.borrow_mut();
    s.account = Some((bare(4), 1));
    s.devices.push(old_device());
    s.sessions.insert("s1".into(), OLD_ID.into());
}

fn kept_epochs(c: &Core<SimHost>) -> Vec<u64> {
    run(c.read_exports(Sealing::Own, GID))
        .unwrap()
        .iter()
        .map(|(e, _)| e.epoch)
        .collect()
}

#[test]
fn an_older_device_makes_the_new_account_key_once_confirmed_and_keeps_its_epochs() {
    let (_, host, ds) = older_storage(1);
    older_account(&ds);
    let c = run(Core::start(host, true)).unwrap();
    assert!(c.older().unwrap());
    assert_eq!(set_up(&c, false), Setup::First { renewed: true });
    assert!(ds.borrow().calls.is_empty());
    assert_eq!(
        set_up(&c, true),
        Setup::Registered {
            active: true,
            renewed: true
        }
    );
    assert_eq!(ds.borrow().calls, ["putIdentity", "registerDevice"]);
    assert!(!c.older().unwrap());
    let s = ds.borrow();
    assert_eq!(
        s.devices.iter().find(|d| d.id == OLD_ID).unwrap().state,
        "revoked"
    );
    let (key, _) = s.account.clone().unwrap();
    assert_eq!(codec::unb64u(&key).unwrap()[0], 2);
    let last = s.rotations.last().unwrap();
    assert_eq!(
        (last.old_pub.clone(), last.sig.clone()),
        (Some(bare(4)), None)
    );
    drop(s);
    assert_eq!(run(c.identity()).unwrap().unwrap().public, key);
    assert_eq!(kept_epochs(&c), [3]);
}

#[test]
fn a_reenrollment_cut_short_resumes_the_new_device_and_keeps_its_epochs() {
    let (_, host, ds) = older_storage(1);
    older_account(&ds);
    let c = run(Core::start(host, true)).unwrap();
    assert!(run(c.set_up(alice(false), Some(&Refusing))).is_err());
    let made = c.device().unwrap().unwrap();
    assert_ne!(made.id, OLD_ID);
    assert!(!c.older().unwrap());
    assert_eq!(set_up(&c, false), Setup::First { renewed: true });
    assert_eq!(
        set_up(&c, true),
        Setup::Registered {
            active: true,
            renewed: true
        }
    );
    assert_eq!(c.device().unwrap().unwrap().id, made.id);
    assert_eq!(
        ds.borrow()
            .devices
            .iter()
            .find(|d| d.id == OLD_ID)
            .unwrap()
            .state,
        "revoked"
    );
    assert_eq!(kept_epochs(&c), [3]);
}

#[test]
fn an_older_device_under_a_hybrid_account_key_waits_for_approval() {
    let (_, host, ds) = older_storage(2);
    set_up(&core(&ds, "s0", 1), true);
    let mut host = host;
    host.net.session = "s2".into();
    let c = run(Core::start(host, true)).unwrap();
    assert_eq!(
        set_up(&c, false),
        Setup::Registered {
            active: false,
            renewed: true
        }
    );
    assert_ne!(c.device().unwrap().unwrap().id, OLD_ID);
    assert_eq!(run(c.identity()).unwrap(), None);
    assert_eq!(kept_epochs(&c), [3]);
}

struct Pair {
    ds: Rc<RefCell<Server>>,
    e: Core<SimHost>,
    d: Core<SimHost>,
    q: ApproveQr,
}

fn pair() -> Pair {
    let ds = Server::new("alice", NOW);
    let e = core(&ds, "s1", 1);
    set_up(&e, true);
    let d = core(&ds, "s2", 2);
    set_up(&d, false);
    let dev = d.device().unwrap().unwrap();
    let code = run(d.ask()).unwrap();
    let q = ApproveQr {
        username: "alice".into(),
        device_id: dev.id.clone(),
        keys: keys_hash(&dev.signature_pub, &dev.history_pub).unwrap(),
        code,
    };
    Pair { ds, e, d, q }
}

#[test]
fn approval_takes_only_a_pending_device_of_the_account_with_its_keys() {
    let Pair { e, q, .. } = pair();
    let text = q.text();
    assert!(text.len() < 200);
    assert_eq!(ApproveQr::parse(&text), Some(q.clone()));
    assert_eq!(run(e.approve_by_qr("bob", &q)).unwrap(), Approved::Mismatch);
    let other_keys = ApproveQr {
        keys: format!("{}{}", q.code, &q.code[..21]),
        ..q.clone()
    };
    assert_eq!(
        run(e.approve_by_qr("alice", &other_keys)).unwrap(),
        Approved::Mismatch
    );
    let stale = ApproveQr {
        device_id: "cd".repeat(16),
        ..q.clone()
    };
    assert_eq!(
        run(e.approve_by_qr("alice", &stale)).unwrap(),
        Approved::NotPending
    );
    assert_eq!(
        run(e.approve_by_qr("alice", &q)).unwrap(),
        Approved::Approved
    );
    assert_eq!(
        run(e.approve_by_qr("alice", &q)).unwrap(),
        Approved::NotPending
    );
}

#[test]
fn the_bundle_opens_only_with_the_scanned_code() {
    let Pair { ds, e, d, q } = pair();
    let trusted = super::trust::observe(
        "bob",
        None,
        &super::trust::Seen {
            aek: "k".repeat(2600),
            identity_seq: 1,
            account_at: 0,
            approved_only: false,
            cause: None,
        },
        5,
    )
    .0;
    run(e.put_trust(&trusted)).unwrap();
    let other = ApproveQr {
        code: codec::b64u(&[3; 16]),
        ..q.clone()
    };
    assert_eq!(
        run(e.approve_by_qr("alice", &other)).unwrap(),
        Approved::Approved
    );
    assert_eq!(
        run(d.receive_approval("alice", &q.device_id)).unwrap(),
        Received::BadCode
    );
    assert_eq!(run(d.identity()).unwrap(), None);
    for dev in ds.borrow_mut().devices.iter_mut() {
        if dev.id == q.device_id {
            dev.state = "pending".into();
        }
    }
    assert_eq!(
        run(e.approve_by_qr("alice", &q)).unwrap(),
        Approved::Approved
    );
    assert_eq!(
        run(d.receive_approval("alice", &q.device_id)).unwrap(),
        Received::Installed
    );
    assert_eq!(run(d.identity()).unwrap().unwrap().public, account(&ds).0);
    assert_eq!(run(d.trust()).unwrap(), [trusted]);
    assert_eq!(run(d.ask()).unwrap().len(), 22);
}

#[test]
fn an_approval_without_a_backup_carries_the_newest_epochs() {
    let Pair { e, d, q, .. } = pair();
    let export = StoredExport {
        gid: GID.into(),
        epoch: 4,
        content: e
            .host()
            .vault
            .seal_now(Sealing::Own, &group_aad("content", GID, 4), &[5; 32]),
        ephemeral: e
            .host()
            .vault
            .seal_now(Sealing::Own, &group_aad("ephemeral", GID, 4), &[]),
        call: e
            .host()
            .vault
            .seal_now(Sealing::Own, &group_aad("call", GID, 4), &[]),
        start: 10,
        end: Some(20),
    };
    e.host()
        .mem
        .put(
            StoreName::Exports,
            None,
            serde_json::to_value(&export).unwrap(),
        )
        .unwrap();
    assert_eq!(
        run(e.approve_by_qr("alice", &q)).unwrap(),
        Approved::Approved
    );
    assert_eq!(
        run(d.receive_approval("alice", &q.device_id)).unwrap(),
        Received::Installed
    );
    let kept = run(d.read_exports(Sealing::Own, GID)).unwrap();
    assert_eq!(kept.len(), 1);
    assert_eq!((kept[0].0.epoch, kept[0].0.end), (4, Some(20)));
    assert_eq!(&kept[0].1[..], &[5; 32]);
    let key = Key::Parts(vec![Part::Text(GID.into()), Part::Num(4)]);
    assert!(d.host().mem.raw(StoreName::Exports, &key).is_some());
}

fn hybrid(n: u8) -> SignatureKeys {
    SignatureKeys::from_seed(&[n; 32])
}

fn device(id: &str, state: &str) -> Device {
    Device {
        chat_list: None,
        id: id.into(),
        username: "alice".into(),
        kind: "device".into(),
        state: state.into(),
        label: Some("Phone".into()),
        created_at: 1_700_000_000,
        approved_at: None,
        revoked_at: None,
        revoked_reason: None,
        signature_pub: String::new(),
        history_pub: String::new(),
        cert: None,
    }
}

fn directory(public: Option<String>, seq: Option<u32>) -> Directory {
    Directory {
        identity_pub: public,
        identity_seq: seq,
        account: None,
        devices: Vec::new(),
        rotations: Vec::new(),
    }
}

#[test]
fn the_own_key_alarm_needs_a_verifiable_rotation_to_stay_silent() {
    let (k1, k2) = (hybrid(1), hybrid(2));
    let (p1, p2) = (codec::b64u(k1.public()), codec::b64u(k2.public()));
    let held = HeldKey {
        public: p1.clone(),
        seq: 1,
    };
    let mut by = device(&"cd".repeat(16), "active");
    by.approved_at = Some(1);
    by.label = Some("Laptop".into());
    by.cert = Some(api::Cert {
        v: None,
        app: None,
        issued_at: 1,
        identity_seq: 1,
        sig: String::new(),
    });
    let same = directory(Some(p1.clone()), Some(1));
    assert_eq!(own_key_alarm("alice", Some(&held), 1, &same), None);
    let msg = codec::rotate_bytes("alice", k1.public(), k2.public(), 2).unwrap();
    let sig = codec::b64u(&k1.sign_bytes(&msg));
    let signed = RotationRecord {
        seq: 2,
        old_pub: Some(p1.clone()),
        new_pub: p2.clone(),
        sig: Some(sig.clone()),
        device_id: Some(by.id.clone()),
        at: 1_750_000_000,
    };
    let rotated = Directory {
        devices: vec![by.clone()],
        rotations: vec![signed.clone()],
        ..directory(Some(p2), Some(2))
    };
    assert_eq!(own_key_alarm("alice", Some(&held), 1, &rotated), None);
    let unsigned = Directory {
        rotations: vec![RotationRecord {
            sig: None,
            ..signed.clone()
        }],
        ..rotated.clone()
    };
    assert_eq!(
        own_key_alarm("alice", Some(&held), 1, &unsigned),
        Some(Alarm {
            kind: AlarmKind::OwnKeyReplaced,
            at: signed.at,
            device: Some(by.id.clone()),
            label: Some("Laptop".into()),
        })
    );
    let mut flipped = codec::unb64u(&sig).unwrap();
    flipped[0] ^= 1;
    let forged = Directory {
        rotations: vec![RotationRecord {
            sig: Some(codec::b64u(&flipped)),
            ..signed
        }],
        ..rotated.clone()
    };
    let replaced =
        |d: &Directory, highest| own_key_alarm("alice", Some(&held), highest, d).map(|a| a.kind);
    assert_eq!(replaced(&forged, 1), Some(AlarmKind::OwnKeyReplaced));
    let stranger = Directory {
        devices: Vec::new(),
        ..rotated.clone()
    };
    assert_eq!(replaced(&stranger, 1), Some(AlarmKind::OwnKeyReplaced));
    assert_eq!(replaced(&same, 3), Some(AlarmKind::OwnKeyReplaced));
    assert_eq!(own_key_alarm("alice", None, 0, &rotated), None);
}

#[test]
fn unapproved_alarms_name_pending_devices_of_the_account_once() {
    let pending = device(&"ab".repeat(16), "pending");
    let leaves = vec![pending.id.clone(), pending.id.clone()];
    assert_eq!(
        unapproved_alarms(&leaves, std::slice::from_ref(&pending)),
        [Alarm {
            kind: AlarmKind::OwnUnapproved,
            at: pending.created_at,
            device: Some(pending.id.clone()),
            label: Some("Phone".into()),
        }]
    );
    let active = Device {
        state: "active".into(),
        ..pending
    };
    assert!(unapproved_alarms(&leaves, &[active]).is_empty());
}

#[test]
fn revoking_signs_the_record_when_the_key_is_held_else_asks_to_confirm() {
    let ds = Server::new("alice", NOW);
    let e = core(&ds, "s1", 1);
    set_up(&e, true);
    let d = core(&ds, "s2", 2);
    set_up(&d, false);
    let third = core(&ds, "s3", 3);
    set_up(&third, false);
    let (two, three) = {
        let s = ds.borrow();
        (s.devices[1].id.clone(), s.devices[2].id.clone())
    };
    assert_eq!(
        run(e.revoke_other(&two, RevokeReason::Lost, None)).unwrap(),
        Revoked::Revoked
    );
    assert_eq!(
        run(d.revoke_other(&three, RevokeReason::Retired, None)).unwrap(),
        Revoked::NeedsReauth
    );
    let password = ReAuth(json!({ "password": "pw" }));
    assert_eq!(
        run(d.revoke_other(&three, RevokeReason::Retired, Some(password))).unwrap(),
        Revoked::Revoked
    );
    let calls: Vec<String> = ds
        .borrow()
        .calls
        .iter()
        .filter(|c| c.starts_with("revoke"))
        .cloned()
        .collect();
    assert_eq!(calls, ["revoke:record", "revoke:reauth"]);
}

#[test]
fn a_new_key_certifies_the_remaining_devices_again_and_skips_revoked_ones() {
    let Pair { ds, e, d: _two, q } = pair();
    assert_eq!(
        run(e.approve_by_qr("alice", &q)).unwrap(),
        Approved::Approved
    );
    let gone = core(&ds, "s3", 3);
    set_up(&gone, false);
    let pending = core(&ds, "s4", 4);
    set_up(&pending, false);
    let gone_id = ds.borrow().devices[2].id.clone();
    run(e.revoke_other(&gone_id, RevokeReason::Lost, None)).unwrap();
    let listed = Device {
        id: "ee".repeat(16),
        signature_pub: codec::b64u(hybrid(61).public()),
        cert: Some(api::Cert {
            v: None,
            app: None,
            issued_at: 1,
            identity_seq: 1,
            sig: codec::b64u(&[0; 64]),
        }),
        ..ds.borrow().devices[1].clone()
    };
    ds.borrow_mut().devices.push(listed);
    let old_pub = account(&ds).0;
    let seq = run(e.make_new_key("alice", ReAuth(json!({ "fresh_session": true })))).unwrap();
    assert_eq!(seq, 2);
    let (now_pub, _) = account(&ds);
    assert_ne!(now_pub, old_pub);
    assert_eq!(run(e.identity()).unwrap().unwrap().public, now_pub);
    let s = ds.borrow();
    let [one, second, revoked, waiting, listed] = &s.devices[..] else {
        panic!("five devices");
    };
    assert!(!certified("alice", listed, &now_pub));
    assert!(certified("alice", one, &now_pub));
    assert!(certified("alice", second, &now_pub));
    assert!(revoked.cert.is_none());
    assert!(waiting.cert.is_none());
    assert!(s.rotations[0].sig.is_some());
    let dir = Directory {
        identity_pub: Some(now_pub.clone()),
        identity_seq: Some(2),
        account: None,
        devices: s.devices.clone(),
        rotations: s.rotations.clone(),
    };
    let was = HeldKey {
        public: old_pub,
        seq: 1,
    };
    assert_eq!(own_key_alarm("alice", Some(&was), 1, &dir), None);
}

#[test]
fn rotate_now_is_hidden_for_large_groups_without_key_updates() {
    assert!(rotate_now_shown(2, 50, 0));
    assert!(rotate_now_shown(50, 50, 0));
    assert!(!rotate_now_shown(51, 50, 0));
    assert!(rotate_now_shown(51, 50, 1));
}

#[test]
fn a_fingerprint_is_four_groups_of_four_hex_digits() {
    let key = codec::b64u(hybrid(1).public());
    let print = device_fingerprint(&key);
    assert_eq!(print.len(), 39);
    assert_eq!(print.split(' ').count(), 8);
    assert_eq!(device_fingerprint("not base64url!"), "");
}

fn bob_dir(seeds: &[u8]) -> Directory {
    let keys: Vec<SignatureKeys> = seeds
        .iter()
        .map(|n| SignatureKeys::from_seed(&[*n; 32]))
        .collect();
    let seq = keys.len() as u32;
    let last = &keys[keys.len() - 1];
    let rotations = match keys.len() {
        1 => vec![],
        n => {
            let old = &keys[n - 2];
            let msg = codec::rotate_bytes("bob", old.public(), last.public(), seq).unwrap();
            vec![RotationRecord {
                seq,
                old_pub: Some(codec::b64u(old.public())),
                new_pub: codec::b64u(last.public()),
                sig: Some(codec::b64u(&old.sign_bytes(&msg))),
                device_id: None,
                at: 5,
            }]
        }
    };
    Directory {
        identity_pub: Some(codec::b64u(last.public())),
        identity_seq: Some(seq),
        account: None,
        devices: vec![],
        rotations,
    }
}

#[test]
fn the_trust_book_writes_through_and_serves_the_leaf_policy() {
    use super::core::TrustEdit;
    use super::policy::TrustView;
    use super::trust::Observed;
    let ds = Server::new("alice", NOW);
    let mem = Rc::new(Mem::default());
    let c = run(Core::start(
        SimHost::with_mem(&ds, "s1", 1, mem.clone()),
        true,
    ))
    .unwrap();
    set_up(&c, true);
    let k1 = codec::b64u(SignatureKeys::from_seed(&[1; 32]).public());
    let k2 = codec::b64u(SignatureKeys::from_seed(&[2; 32]).public());
    let (event, made) = run(c.see_trust("bob", &bob_dir(&[1]))).unwrap();
    assert_eq!(event, Observed::None);
    assert_eq!(made.map(|r| r.first_aek), Some(k1.clone()));
    assert_eq!(c.aek("bob"), Some(k1.clone()));
    let verified = run(c.edit_trust("bob", TrustEdit::Verify(k1.clone()))).unwrap();
    assert_eq!(verified.and_then(|r| r.verified_aek), Some(k1.clone()));
    run(c.edit_trust("bob", TrustEdit::Ack("d1".into()))).unwrap();
    assert!(c.acked("d1"));
    assert_eq!(
        run(c.edit_trust("carol", TrustEdit::Ack("d1".into()))).unwrap(),
        None
    );
    let (event, _) = run(c.see_trust("bob", &bob_dir(&[1, 2]))).unwrap();
    assert_eq!(event, Observed::KeyChanged);
    let (event, kept) = run(c.see_trust("bob", &bob_dir(&[1]))).unwrap();
    assert_eq!((event, kept), (Observed::RefusedLower, None));
    assert_eq!(c.aek("bob"), Some(k2.clone()));
    let again = run(Core::start(SimHost::with_mem(&ds, "s1", 1, mem), true)).unwrap();
    assert_eq!(again.aek("bob"), None);
    let stored = run(again.trust()).unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].first_aek, k2);
    assert_eq!(stored[0].verified_aek.as_deref(), Some(k1.as_str()));
    assert_eq!(stored[0].acked_devices, ["d1"]);
    assert_eq!(again.aek("bob"), Some(k2));
}
