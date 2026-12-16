//! `assets/e2ee/*.json`: what the browser's device code makes of fixed inputs, the storage it
//! writes and the approval bundle it seals. The device core here must agree with all of it.

use std::rc::Rc;

use rchat_crypto::kem::DecapsulationKey;
use serde::Deserialize;
use serde_json::{Value, json};

use super::api::{Device, Directory};
use super::approve::{ApproveQr, Bundle, keys_hash};
use super::core::{
    Alarm, AlarmKind, Core, HeldKey, certified, device_fingerprint, own_key_alarm,
    unapproved_alarms,
};
use super::host::{Key, Part, Sealing, StoreName};
use super::policy::{PolicyCtx, PolicyLeaf, TrustView, Verdict, check_leaves};
use super::records::{
    AskRow, BackupRow, DeviceRow, IdentityRow, Marks, StoredExport, UploadedRow, meta,
};
use super::sim::{Mem, Server, SimHost, run};
use super::trust::TrustRecord;
use crate::codec::{self, Kind, RChatGroup};
use crate::profile::{KEY_SUITE, SignatureKeys};

const DEVICE: &str = include_str!("../../../../assets/e2ee/device.json");
const POLICY: &str = include_str!("../../../../assets/e2ee/policy.json");
const KEPT: &str = include_str!("../../../../assets/e2ee/kept.json");

fn json(text: &str) -> Value {
    serde_json::from_str(text).expect("vectors")
}

fn of<T: serde::de::DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).expect("shape")
}

#[test]
fn keys_hashes_qrs_and_fingerprints_are_the_browsers() {
    let v = json(DEVICE);
    assert_eq!(v["v"], 1);
    for c in v["keys_hash"].as_array().unwrap() {
        let made = keys_hash(
            c["signature_pub"].as_str().unwrap(),
            c["history_pub"].as_str().unwrap(),
        );
        assert_eq!(made.as_deref(), c["hash"].as_str());
    }
    let qrs = v["qr"].as_array().unwrap();
    assert!(qrs.iter().any(|q| q["parsed"].is_null()));
    for q in qrs {
        let parsed = ApproveQr::parse(q["text"].as_str().unwrap());
        let want = (!q["parsed"].is_null()).then(|| ApproveQr {
            username: of(&q["parsed"]["username"]),
            device_id: of(&q["parsed"]["device_id"]),
            keys: of(&q["parsed"]["keys"]),
            code: of(&q["parsed"]["code"]),
        });
        assert_eq!(parsed, want, "{}", q["text"]);
        if let Some(p) = parsed {
            assert_eq!(p.text(), q["text"].as_str().unwrap().trim());
        }
    }
    for c in v["fingerprint"].as_array().unwrap() {
        assert_eq!(
            device_fingerprint(c["signature_pub"].as_str().unwrap()),
            c["fingerprint"].as_str().unwrap()
        );
    }
}

fn alarm_of(v: &Value) -> Option<Alarm> {
    if v.is_null() {
        return None;
    }
    Some(Alarm {
        kind: match v["kind"].as_str().unwrap() {
            "own_unapproved" => AlarmKind::OwnUnapproved,
            _ => AlarmKind::OwnKeyReplaced,
        },
        label: v["label"].as_str().map(str::to_owned),
        at: v["at"].as_u64().unwrap(),
        device: v["device"].as_str().map(str::to_owned),
    })
}

#[test]
fn certificates_and_alarms_are_the_browsers() {
    let v = json(DEVICE);
    for c in v["certified"].as_array().unwrap() {
        let device: Device = of(&c["device"]);
        let made = certified(
            c["username"].as_str().unwrap(),
            &device,
            c["aek"].as_str().unwrap(),
        );
        assert_eq!(made, c["certified"].as_bool().unwrap());
    }
    let cases = v["own_key_alarm"].as_array().unwrap();
    assert!(cases.iter().any(|c| c["alarm"].is_null()));
    assert!(cases.iter().any(|c| !c["alarm"].is_null()));
    for c in cases {
        let held = (!c["held"].is_null()).then(|| HeldKey {
            public: of(&c["held"]["pub"]),
            seq: of(&c["held"]["seq"]),
        });
        let dir: Directory = of(&c["dir"]);
        let made = own_key_alarm("alice", held.as_ref(), of(&c["highest"]), &dir);
        assert_eq!(made, alarm_of(&c["alarm"]), "{}", c["name"]);
    }
    let u = &v["unapproved"];
    let own: Vec<Device> = of(&u["own"]);
    let leaves: Vec<String> = of(&u["leaves"]);
    let want: Vec<Option<Alarm>> = u["alarms"]
        .as_array()
        .unwrap()
        .iter()
        .map(alarm_of)
        .collect();
    let made: Vec<Option<Alarm>> = unapproved_alarms(&leaves, &own)
        .into_iter()
        .map(Some)
        .collect();
    assert_eq!(made, want);
}

#[derive(Deserialize)]
struct TrustData {
    aek: std::collections::HashMap<String, String>,
    acked: Vec<String>,
    approved_only: Vec<String>,
}

impl TrustView for TrustData {
    fn aek(&self, username: &str) -> Option<String> {
        self.aek.get(username).cloned()
    }

    fn acked(&self, device: &str) -> bool {
        self.acked.iter().any(|d| d == device)
    }

    fn approved_only(&self, username: &str) -> bool {
        self.approved_only.iter().any(|u| u == username)
    }
}

#[test]
fn the_leaf_policy_reaches_the_browsers_verdicts() {
    let v = json(POLICY);
    let cases = v["cases"].as_array().unwrap();
    assert!(cases.len() >= 20);
    for c in cases {
        let name = c["name"].as_str().unwrap();
        let set = &v["directories"][c["directories"].as_str().unwrap()];
        let group = RChatGroup::decode(&codec::unhex(c["group"].as_str().unwrap()).unwrap())
            .expect("group");
        let dm: Option<Vec<String>> = of(&c["dm"]);
        let trust: TrustData = of(&c["trust"]);
        let leaves: Vec<PolicyLeaf> = c["leaves"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| PolicyLeaf {
                leaf: of(&l["leaf"]),
                kind: match l["kind"].as_str().unwrap() {
                    "d" => Kind::Device,
                    "g" => Kind::Guest,
                    _ => Kind::Compliance,
                },
                username: of(&l["username"]),
                device: of(&l["device"]),
                signature_pub: of(&l["signature_pub"]),
                changed_key: of(&l["changed_key"]),
            })
            .collect();
        let ctx = PolicyCtx {
            group: &group,
            dm_participants: dm.as_deref(),
            server_public_now: of(&c["server_public_now"]),
            trust: &trust,
            self_username: c["self"].as_str().unwrap(),
            self_device: c["self_device"].as_str().unwrap(),
            self_key: c["self_key"].as_str().unwrap(),
        };
        let made = run(check_leaves(&leaves, &ctx, |username: String| {
            let found = set.get(&username).map(of::<Directory>);
            async move { found }
        }));
        let want = &c["verdict"];
        let got = match made {
            Verdict::Ok(holds) => json!({
                "ok": true,
                "dm_unapproved": holds.dm_unapproved,
                "own_unapproved": holds.own_unapproved.iter().map(|l| &l.device).collect::<Vec<_>>(),
                "server_unapproved": holds.server_unapproved,
            }),
            Verdict::Stop(rule) => json!({ "ok": false, "rule": rule as u8 }),
        };
        assert_eq!(&got, want, "{name}");
    }
}

// A stored value of the file as the memory store keeps it: bytes as arrays of numbers.
fn decoded(v: &Value) -> Value {
    match v {
        Value::Array(items) => Value::Array(items.iter().map(decoded).collect()),
        Value::Object(o) => match (o.len(), o.get("$bytes").and_then(Value::as_str)) {
            (1, Some(b)) => json!(codec::unb64u(b).expect("bytes")),
            _ => Value::Object(o.iter().map(|(k, v)| (k.clone(), decoded(v))).collect()),
        },
        other => other.clone(),
    }
}

fn key_of(v: &Value) -> Key {
    match v {
        Value::String(s) => Key::text(s.as_str()),
        Value::Array(parts) => Key::Parts(
            parts
                .iter()
                .map(|p| match p {
                    Value::String(s) => Part::Text(s.clone()),
                    n => Part::Num(n.as_u64().expect("a whole number")),
                })
                .collect(),
        ),
        other => panic!("not a key: {other}"),
    }
}

fn store_of(name: &str) -> StoreName {
    StoreName::ALL
        .into_iter()
        .find(|s| s.name() == name)
        .expect("a store")
}

fn restored(kept: &Value, records: &Value) -> Rc<Mem> {
    let mem = Rc::new(Mem::default());
    for (name, rows) in records.as_object().unwrap() {
        for row in rows.as_array().unwrap() {
            mem.put(
                store_of(name),
                Some(key_of(&row["key"])),
                decoded(&row["value"]),
            )
            .unwrap();
        }
    }
    let key = |f: &str| -> [u8; 32] {
        codec::unb64u(kept[f].as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    };
    *mem.keys.borrow_mut() = Some((key("wrap"), key("hmac")));
    mem
}

// Every stored record reads as its type and writes back as it was stored.
fn same_layout<T: serde::de::DeserializeOwned + serde::Serialize>(stored: &Value) {
    let value = decoded(stored);
    let read: T = serde_json::from_value(value.clone()).expect("reads");
    assert_eq!(serde_json::to_value(&read).unwrap(), value);
}

#[test]
fn the_browsers_storage_reads_and_writes_back_as_it_was() {
    let kept = json(KEPT);
    let records = &kept["own"]["records"];
    for row in records["meta"].as_array().unwrap() {
        match row["key"].as_str().unwrap() {
            meta::DEVICE => same_layout::<DeviceRow>(&row["value"]),
            meta::IDENTITY => same_layout::<IdentityRow>(&row["value"]),
            meta::MARKS => same_layout::<Marks>(&row["value"]),
            meta::BACKUP => same_layout::<BackupRow>(&row["value"]),
            meta::UPLOADED => same_layout::<UploadedRow>(&row["value"]),
            meta::ASK => same_layout::<AskRow>(&row["value"]),
            other => panic!("a record this build does not know: {other}"),
        }
    }
    for row in records["exports"].as_array().unwrap() {
        same_layout::<StoredExport>(&row["value"]);
    }
    for row in records["trust"].as_array().unwrap() {
        same_layout::<TrustRecord>(&row["value"]);
    }
    for row in records["groups"].as_array().unwrap() {
        same_layout::<super::groups::StoredGroup>(&row["value"]);
    }
    for row in records["windows"].as_array().unwrap() {
        same_layout::<super::windows::StoredWindow>(&row["value"]);
    }
    let server = Server::new("alice", 1_800_000_000);
    let mem = restored(&kept, records);
    let c = run(Core::start(SimHost::with_mem(&server, "s1", 1, mem), true)).unwrap();
    let own = &kept["own"];
    let device = c.device().unwrap().expect("device");
    assert_eq!(device.id, own["device"]["id"].as_str().unwrap());
    assert_eq!(
        device.signature_pub,
        own["device"]["signaturePub"].as_str().unwrap()
    );
    assert_eq!(
        run(c.identity()).unwrap().unwrap().public,
        own["identity_pub"].as_str().unwrap()
    );
    assert_eq!(run(c.ask()).unwrap(), own["ask"]["code"].as_str().unwrap());
    let trust = run(c.trust()).unwrap();
    assert_eq!(trust.len(), 1);
    assert_eq!(trust[0].username, "bob");
    let epochs: Vec<(u64, Option<i64>)> = run(c.read_exports(Sealing::Own, &"ab".repeat(16)))
        .unwrap()
        .iter()
        .map(|(e, _)| (e.epoch, e.end))
        .collect();
    assert_eq!(epochs, [(3, Some(20)), (4, None)]);
    let group = "cd".repeat(16);
    let metas = run(c.groups()).unwrap();
    assert_eq!(metas.len(), 1);
    let m = &metas[0];
    assert_eq!(
        (m.gid.as_str(), m.epoch, m.after, m.at, m.own_at),
        (group.as_str(), 1, 7, 200, None)
    );
    assert_eq!(run(c.members(&group)).unwrap().len(), 2);
    assert_eq!(run(c.position(&group)).unwrap().map(|p| p.0), Some(1));
    let spans: Vec<(u64, i64, Option<i64>)> = run(c.exports_of(Sealing::Own, &group))
        .unwrap()
        .iter()
        .map(|e| (e.epoch, e.start, e.end))
        .collect();
    assert_eq!(spans, [(0, 100, Some(200)), (1, 200, None)]);
    assert!(
        !run(c.read_windows(Sealing::Own, &group))
            .unwrap()
            .is_empty()
    );
    let kept: super::groups::StoredGroup = run(super::host::Store::get(
        &c.host().mem,
        StoreName::Groups,
        &Key::text(group.as_str()),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(kept.seen.len(), 1);
    assert_eq!(kept.leaf_map.len(), 2);
    let row = c.device().unwrap().unwrap();
    let held = run(async {
        let stored: DeviceRow =
            super::host::Store::get(&c.host().mem, StoreName::Meta, &Key::text(meta::DEVICE))
                .await
                .unwrap()
                .unwrap();
        c.items_keys(&stored, Sealing::Own).await
    })
    .unwrap()
    .expect("a backup");
    assert_eq!(held.0.version, 3);
    assert_eq!(held.1.len(), 1);
    assert_eq!(&held.1[0].1[..], &[0x2c; 32]);
    assert_eq!(row.username, "alice");
    let signed = run(c.sign(b"hello")).unwrap();
    assert!(crate::profile::verify(
        &codec::unb64u(&device.signature_pub).unwrap(),
        b"hello",
        &signed
    ));
    assert_eq!(
        run(c.key_packages(1, false, 1_800_000_000, 56))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn the_browsers_shared_computer_device_opens_with_its_share() {
    let kept = json(KEPT);
    let shared = &kept["shared"];
    let server = Server::new("alice", 1_800_000_000);
    let mem = restored(&kept, &shared["records"]);
    let c = run(Core::start(SimHost::with_mem(&server, "s1", 1, mem), true)).unwrap();
    assert_eq!(
        c.device().unwrap().unwrap().id,
        shared["device"]["id"].as_str().unwrap()
    );
    assert_eq!(run(c.ask()), Err(super::core::Fail::Locked));
    assert!(!run(c.unlock(&codec::b64u(&[1; 32]))).unwrap());
    assert!(run(c.unlock(shared["share"].as_str().unwrap())).unwrap());
    assert_eq!(run(c.ask()).unwrap().len(), 22);
}

#[test]
fn the_browsers_approval_bundle_opens_here() {
    let kept = json(KEPT);
    let b = &kept["bundle"];
    let pending = &b["pending"];
    let seed: [u8; 32] = codec::unb64u(b["history_seed"].as_str().unwrap())
        .unwrap()
        .try_into()
        .unwrap();
    let key = DecapsulationKey::from_seed(KEY_SUITE, &seed);
    let info = crate::hpke::approve_info(
        b["username"].as_str().unwrap(),
        pending["deviceId"].as_str().unwrap(),
        &codec::unb64u(pending["signaturePub"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    let sealed = codec::unb64u(b["secrets"].as_str().unwrap()).unwrap();
    let plain = rchat_crypto::hpke::open(&key, &info, &[], &sealed).expect("opens");
    let bundle = Bundle::read(&plain).expect("a bundle");
    assert_eq!(bundle.code, pending["code"].as_str().unwrap());
    let sk: [u8; 32] = codec::unb64u(&bundle.identity_sk)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(
        codec::b64u(SignatureKeys::from_seed(&sk).public()),
        kept["own"]["identity_pub"].as_str().unwrap()
    );
    let runs: Vec<(String, u64, u64)> = bundle
        .runs()
        .iter()
        .map(|r| (r.group.clone(), r.from, r.to))
        .collect();
    assert_eq!(runs, [("cd".repeat(16), 0, 1), ("ab".repeat(16), 3, 4)]);
    let trust = super::trust::records(bundle.trust.as_deref().unwrap());
    assert_eq!(trust.len(), 1);
    let cert: super::api::Cert = of(&b["cert"]);
    let msg = codec::cert_bytes(
        Kind::Device,
        "alice",
        pending["deviceId"].as_str().unwrap(),
        &codec::unb64u(pending["signaturePub"].as_str().unwrap()).unwrap(),
        &codec::unb64u(pending["historyPub"].as_str().unwrap()).unwrap(),
        cert.issued_at,
        cert.identity_seq,
    )
    .unwrap();
    assert!(crate::profile::verify(
        SignatureKeys::from_seed(&sk).public(),
        &msg,
        &codec::unb64u(&cert.sig).unwrap()
    ));
}

fn kind_of(v: &Value) -> Kind {
    match v.as_str().unwrap() {
        "d" => Kind::Device,
        "g" => Kind::Guest,
        _ => Kind::Compliance,
    }
}

fn member_of(v: &Value) -> super::groups::MemberLeaf {
    super::groups::MemberLeaf {
        index: of(&v["index"]),
        kind: kind_of(&v["kind"]),
        username: of(&v["username"]),
        device_id: of(&v["device_id"]),
        signature_pub: codec::unhex(v["signature_pub"].as_str().unwrap()).unwrap(),
    }
}

fn identity_of(v: &Value) -> crate::codec::Identity {
    crate::codec::Identity {
        kind: kind_of(&v["kind"]),
        username: of(&v["username"]),
        device_id: of(&v["device_id"]),
    }
}

#[test]
fn the_leaf_map_and_the_changed_leaves_are_the_browsers() {
    let v = json(DEVICE);
    for c in v["leaf_map"].as_array().unwrap() {
        let prev: Vec<super::groups::LeafInterval> = of(&c["prev"]);
        let leaves: Vec<_> = c["leaves"]
            .as_array()
            .unwrap()
            .iter()
            .map(member_of)
            .collect();
        let next = super::groups::next_leaf_map(&prev, &leaves, of(&c["epoch"]));
        assert_eq!(serde_json::to_value(&next).unwrap(), c["next"]);
    }
    for c in v["changed_leaves"].as_array().unwrap() {
        let s = &c["staged"];
        let staged = crate::client::Staged {
            epoch: of(&s["epoch"]),
            added: s["added"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| crate::client::Holder {
                    identity: identity_of(h),
                    signature_pub: codec::unhex(h["signature_pub"].as_str().unwrap()).unwrap(),
                })
                .collect(),
            updated: s["updated"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| crate::client::Leaf {
                    index: of(&l["index"]),
                    identity: identity_of(l),
                    signature_pub: codec::unhex(l["signature_pub"].as_str().unwrap()).unwrap(),
                })
                .collect(),
            removed: of(&s["removed"]),
            committer: of(&s["committer"]),
            path: of(&s["path"]),
            by_value: of(&s["by_value"]),
            refs: Vec::new(),
            removes_by_value: of(&s["removes_by_value"]),
        };
        let before: Vec<_> = c["before"]
            .as_array()
            .unwrap()
            .iter()
            .map(member_of)
            .collect();
        let made: Vec<Value> = super::sync::changed_leaves(&staged, &before)
            .iter()
            .map(|l| {
                let mut out = json!({
                    "leaf": l.leaf,
                    "kind": match l.kind { Kind::Device => "d", Kind::Guest => "g", Kind::Compliance => "c" },
                    "username": l.username,
                    "device": l.device,
                    "signaturePub": l.signature_pub,
                });
                if l.changed_key || c["leaves"].as_array().unwrap().iter().any(|w| w["device"] == l.device.as_str() && !w["changedKey"].is_null()) {
                    out["changedKey"] = json!(l.changed_key);
                }
                out
            })
            .collect();
        assert_eq!(Value::Array(made), c["leaves"]);
    }
}

#[test]
fn call_keys_are_the_browsers() {
    let v = json(DEVICE);
    let cases = v["call_keys"].as_array().unwrap();
    assert_eq!(cases.len(), 2);
    for c in cases {
        let hex_of = |k: &str| codec::unhex(c[k].as_str().unwrap()).unwrap();
        let secret = super::owner::call_secret(
            &hex_of("root"),
            c["scope"].as_str().unwrap(),
            &hex_of("call_id"),
            of(&c["mode_seq"]),
        )
        .unwrap();
        assert_eq!(codec::hex(&secret[..]), c["secret"].as_str().unwrap());
        let key = super::owner::frame_key(
            &secret,
            of(&c["leaf"]),
            of(&c["source"]),
            &hex_of("instance"),
        )
        .unwrap();
        assert_eq!(codec::hex(&key[..]), c["key"].as_str().unwrap());
    }
}
