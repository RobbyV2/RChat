//! Devices and the delivery service's view working one group together.

use rchat_e2ee::Error;
use rchat_e2ee::client::{CommitOut, Device, Gid, Incoming};
use rchat_e2ee::codec::{Audience, Identity, Kind, RChatGroup};
use rchat_e2ee::ds::{
    DsSigner, Proposed, View, check_key_package, current_key_package, trim_welcome,
};
use std::time::{SystemTime, UNIX_EPOCH};

const GID: Gid = [7; 16];

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn identity(name: &str, n: usize) -> Identity {
    Identity {
        kind: Kind::Device,
        username: name.to_string(),
        device_id: format!("{n:032x}"),
    }
}

fn device(name: &str, n: usize) -> Device {
    Device::new(identity(name, n), None).unwrap()
}

fn binding() -> RChatGroup {
    RChatGroup {
        instance: "chat.example".into(),
        audience: Audience::Dm,
        space_id: [9; 16],
        generation: 1,
        compliance: false,
        public: false,
        compliance_key: Vec::new(),
    }
}

struct World {
    ds: DsSigner,
    view: View,
    alice: Device,
}

fn world() -> World {
    let ds = DsSigner::from_secret(&[5; 32]);
    let mut alice = device("alice", 1);
    let (info, tree) = alice.create_group(GID, &binding(), &ds.public()).unwrap();
    let (view, created) = View::from_created(&info, &tree).unwrap();
    assert_eq!(created.gid, GID);
    assert_eq!(created.ext, binding());
    assert_eq!(created.external_senders, vec![ds.public()]);
    assert_eq!(created.creator.identity, identity("alice", 1));
    assert_eq!(created.creator.signature_pub, alice.signature_pub());
    World { ds, view, alice }
}

// The delivery service takes a commit: it checks it and its group info, then merges it.
fn accept(view: &mut View, out: &CommitOut) {
    let checked = view.check_commit(&out.commit).unwrap();
    assert_eq!(checked.staged, out.staged);
    view.check_group_info(&out.group_info, &checked).unwrap();
    view.merge(checked).unwrap();
}

// The delivery service proposes to add `n` new devices; Alice reads the proposals.
fn propose_adds(w: &mut World, n: usize) -> (Vec<Device>, Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut devices = Vec::new();
    let mut refs = Vec::new();
    let mut packages = Vec::new();
    for i in 0..n {
        let mut bob = device("bob", 100 + i);
        let kp = bob.key_packages(1, false, now(), 56).unwrap().remove(0);
        let (
            Proposed {
                message: msg,
                r#ref: r,
            },
            kp_ref,
        ) = w.view.add_proposal(&kp, &w.ds).unwrap();
        assert_eq!(w.view.store_proposal(&msg).unwrap(), r);
        assert_eq!(
            w.alice.stage(&GID, &msg).unwrap(),
            Incoming::Proposal { r#ref: r.clone() }
        );
        devices.push(bob);
        refs.push(r);
        packages.push(kp_ref);
    }
    (devices, refs, packages)
}

// Alice commits the adds, the service accepts, and every new device joins from its Welcome.
fn add(w: &mut World, n: usize) -> Vec<Device> {
    let (mut devices, refs, packages) = propose_adds(w, n);
    let out = w.alice.commit_refs(&GID, &refs, false).unwrap();
    assert!(!out.staged.path);
    assert_eq!(out.staged.added.len(), n);
    accept(&mut w.view, &out);
    w.alice.confirm(&GID).unwrap();
    let parts = trim_welcome(out.welcome.as_ref().unwrap()).unwrap();
    assert_eq!(parts.len(), n);
    let tree = w.view.tree().unwrap();
    for (bob, package) in devices.iter_mut().zip(&packages) {
        let part = parts.iter().find(|p| &p.key_package == package).unwrap();
        let joined = bob.join_welcome(&part.welcome, &tree).unwrap();
        assert_eq!(joined.gid, GID);
        assert_eq!(joined.ext, binding());
        assert_eq!(joined.external_senders, vec![w.ds.public()]);
    }
    devices
}

fn agree(w: &World, others: &[Device]) {
    let leaves = w.view.leaves().unwrap();
    let exports = w.alice.exports(&GID).unwrap();
    assert_eq!(w.alice.epoch(&GID), Some(w.view.epoch()));
    assert_eq!(w.alice.members(&GID).unwrap(), leaves);
    for device in others {
        assert_eq!(device.epoch(&GID), Some(w.view.epoch()));
        assert_eq!(device.members(&GID).unwrap(), leaves);
        assert!(device.exports(&GID).unwrap() == exports);
    }
}

#[test]
fn ds_proposals_commit_and_merge() {
    for n in [1, 10, 49] {
        let mut w = world();
        let mut bobs = add(&mut w, n);
        assert_eq!(w.view.epoch(), 1);
        assert_eq!(w.view.leaves().unwrap().len(), n + 1);
        agree(&w, &bobs);

        let gone = bobs.remove(0);
        let leaf = gone.own_leaf(&GID).unwrap();
        let Proposed {
            message: msg,
            r#ref: r,
        } = w.view.remove_proposal(leaf, &w.ds).unwrap();
        w.view.store_proposal(&msg).unwrap();
        for device in bobs.iter_mut().chain([&mut w.alice]) {
            assert_eq!(
                device.stage(&GID, &msg).unwrap(),
                Incoming::Proposal { r#ref: r.clone() }
            );
        }
        let out = w.alice.commit_refs(&GID, &[r], false).unwrap();
        assert!(out.staged.path, "a removal needs a path");
        assert_eq!(out.staged.removed, vec![leaf]);
        assert!(out.staged.removes_by_value.is_empty());
        accept(&mut w.view, &out);
        w.alice.confirm(&GID).unwrap();
        for bob in &mut bobs {
            let Incoming::Commit(staged) = bob.stage(&GID, &out.commit).unwrap() else {
                panic!("not a commit");
            };
            assert_eq!(staged, out.staged);
            bob.merge(&GID).unwrap();
        }
        assert_eq!(w.view.epoch(), 2);
        assert_eq!(w.view.leaves().unwrap().len(), n);
        agree(&w, &bobs);
    }
}

#[test]
fn a_removed_device_leaves_the_group_at_the_merge() {
    let mut w = world();
    let mut bobs = add(&mut w, 2);
    let leaf = bobs[0].own_leaf(&GID).unwrap();
    let Proposed {
        message: msg,
        r#ref: r,
    } = w.view.remove_proposal(leaf, &w.ds).unwrap();
    w.alice.stage(&GID, &msg).unwrap();
    bobs[0].stage(&GID, &msg).unwrap();
    let out = w.alice.commit_refs(&GID, &[r], false).unwrap();
    bobs[0].stage(&GID, &out.commit).unwrap();
    assert!(matches!(bobs[0].merge(&GID), Err(Error::Removed)));
    assert_eq!(bobs[0].epoch(&GID), None);
}

#[test]
fn commit_refs_takes_only_the_given_refs() {
    let mut w = world();
    let (_, refs, _) = propose_adds(&mut w, 3);
    assert_eq!(w.alice.pending(&GID).len(), 3);
    let out = w.alice.commit_refs(&GID, &refs[..2], false).unwrap();
    assert_eq!(out.staged.added.len(), 2);
    assert_eq!(out.staged.refs.len(), 2);
    assert!(out.staged.refs.iter().all(|r| refs[..2].contains(r)));
    assert!(out.staged.by_value.is_empty());
    let checked = w.view.check_commit(&out.commit).unwrap();
    assert_eq!(checked.staged.added.len(), 2);

    w.alice.discard(&GID);
    assert!(matches!(
        w.alice.commit_refs(&GID, &[vec![1, 2, 3]], false),
        Err(Error::Mls)
    ));
}

#[test]
fn a_refused_commit_is_discarded_and_another_takes_its_place() {
    let mut w = world();
    let mut bobs = add(&mut w, 1);
    let first = w.alice.self_update(&GID, &[]).unwrap();
    assert!(first.staged.path);
    assert_eq!(first.staged.committer, w.alice.own_leaf(&GID));
    // Bob's commit reaches the service first.
    let second = bobs[0].self_update(&GID, &[]).unwrap();
    accept(&mut w.view, &second);
    bobs[0].confirm(&GID).unwrap();
    assert!(w.view.check_commit(&first.commit).is_err());
    w.alice.discard(&GID);
    w.alice.stage(&GID, &second.commit).unwrap();
    w.alice.merge(&GID).unwrap();
    agree(&w, &bobs);
}

#[test]
fn external_resync_removes_the_old_leaf() {
    let mut w = world();
    let mut bobs = add(&mut w, 2);
    let old_leaf = bobs[0].own_leaf(&GID).unwrap();
    let info = w.alice.self_update(&GID, &[]).unwrap();
    accept(&mut w.view, &info);
    w.alice.confirm(&GID).unwrap();
    bobs[1].stage(&GID, &info.commit).unwrap();
    bobs[1].merge(&GID).unwrap();

    // Bob's first device lost its state and joins again with a commit of its own.
    let secret = bobs[0].signer_secret();
    let mut again = Device::new(bobs[0].identity().clone(), Some(secret)).unwrap();
    let out = again
        .external_join(&info.group_info, &w.view.tree().unwrap())
        .unwrap();
    assert_eq!(again.epoch(&GID), None, "not joined before it is accepted");
    let checked = w.view.check_commit(&out.commit).unwrap();
    assert!(checked.external);
    assert_eq!(checked.staged.committer, None);
    assert_eq!(checked.staged.removes_by_value, vec![old_leaf]);
    assert!(
        checked
            .staged
            .by_value
            .contains(&"external_init".to_string())
    );
    w.view.check_group_info(&out.group_info, &checked).unwrap();
    w.view.merge(checked).unwrap();
    again.confirm(&GID).unwrap();
    for device in [&mut w.alice, &mut bobs[1]] {
        device.stage(&GID, &out.commit).unwrap();
        device.merge(&GID).unwrap();
    }
    assert_eq!(w.view.leaves().unwrap().len(), 3);
    agree(&w, &[again, bobs.remove(1)]);
}

#[test]
fn a_group_info_of_another_epoch_or_signer_is_refused() {
    let mut w = world();
    let mut bobs = add(&mut w, 1);
    let first = w.alice.self_update(&GID, &[]).unwrap();
    accept(&mut w.view, &first);
    w.alice.confirm(&GID).unwrap();
    bobs[0].stage(&GID, &first.commit).unwrap();
    bobs[0].merge(&GID).unwrap();

    let second = w.alice.self_update(&GID, &[]).unwrap();
    let checked = w.view.check_commit(&second.commit).unwrap();
    assert!(
        w.view
            .check_group_info(&first.group_info, &checked)
            .is_err()
    );
    assert!(w.view.check_group_info(&second.commit, &checked).is_err());
    w.view
        .check_group_info(&second.group_info, &checked)
        .unwrap();
}

#[test]
fn welcome_trims_per_recipient() {
    let mut w = world();
    let (mut devices, refs, packages) = propose_adds(&mut w, 10);
    let out = w.alice.commit_refs(&GID, &refs, false).unwrap();
    accept(&mut w.view, &out);
    let whole = out.welcome.unwrap();
    let parts = trim_welcome(&whole).unwrap();
    assert_eq!(parts.len(), 10);
    let tree = w.view.tree().unwrap();
    for (bob, package) in devices.iter_mut().zip(&packages) {
        let part = &parts
            .iter()
            .find(|p| &p.key_package == package)
            .unwrap()
            .welcome;
        assert!(
            part.len() < whole.len() / 2,
            "{} of {}",
            part.len(),
            whole.len()
        );
        assert!((6_800..=7_000).contains(&part.len()), "{}", part.len());
        // A part for another device does not open.
        let other = &parts
            .iter()
            .find(|p| &p.key_package != package)
            .unwrap()
            .welcome;
        assert!(bob.join_welcome(other, &tree).is_err());
        bob.join_welcome(part, &tree).unwrap();
    }
    assert!(trim_welcome(&out.commit).is_err());
    assert!(trim_welcome(&whole[..whole.len() - 1]).is_err());
}

#[test]
fn a_used_key_package_is_gone_and_the_last_resort_one_stays() {
    let mut w = world();
    let mut bob = device("bob", 2);
    let single = bob.key_packages(1, false, now(), 56).unwrap().remove(0);
    let last = bob.key_packages(1, true, now(), 56).unwrap().remove(0);
    assert!(!check_key_package(&single).unwrap().last_resort);
    assert!(check_key_package(&last).unwrap().last_resort);
    let stock = bob.export_packages();

    let (
        Proposed {
            message: msg,
            r#ref: r,
        },
        _,
    ) = w.view.add_proposal(&single, &w.ds).unwrap();
    w.view.store_proposal(&msg).unwrap();
    w.alice.stage(&GID, &msg).unwrap();
    let out = w.alice.commit_refs(&GID, &[r], false).unwrap();
    accept(&mut w.view, &out);
    let welcome = out.welcome.unwrap();
    let tree = w.view.tree().unwrap();
    bob.join_welcome(&welcome, &tree).unwrap();
    let left = bob.export_packages();
    assert!(left.len() < stock.len());

    // The same Welcome finds no KeyPackage a second time, on this device or a restored one.
    let mut restored = Device::new(identity("bob", 2), Some(bob.signer_secret())).unwrap();
    restored.import_packages(&left).unwrap();
    assert!(restored.join_welcome(&welcome, &tree).is_err());
    // With the stock from before the join it still opens: the secret was in that copy.
    restored.import_packages(&stock).unwrap();
    restored.join_welcome(&welcome, &tree).unwrap();
    assert!(!bob.export_group(&GID).unwrap().is_empty());
}

#[test]
fn exports_change_every_epoch() {
    let mut w = world();
    let first = w.alice.exports(&GID).unwrap();
    assert_eq!(first.epoch, 0);
    assert_ne!(first.content, first.ephemeral);
    assert_ne!(first.content, first.call);
    let bobs = add(&mut w, 1);
    let second = w.alice.exports(&GID).unwrap();
    assert_eq!(second.epoch, 1);
    assert_ne!(first.content, second.content);
    assert_ne!(first.ephemeral, second.ephemeral);
    assert_ne!(first.call, second.call);
    assert!(bobs[0].exports(&GID).unwrap() == second);
}

#[test]
fn max_past_epochs_is_zero() {
    let mut w = world();
    let mut bobs = add(&mut w, 1);
    let before = bobs[0].exports(&GID).unwrap();
    let out = w.alice.self_update(&GID, &[]).unwrap();
    accept(&mut w.view, &out);
    let confirmed = w.alice.confirm(&GID).unwrap();
    bobs[0].stage(&GID, &out.commit).unwrap();
    let merged = bobs[0].merge(&GID).unwrap();
    assert!(merged == confirmed);
    // Nothing of the epoch before is left to export: the device only has the new secrets.
    let after = bobs[0].exports(&GID).unwrap();
    assert_eq!(after.epoch, before.epoch + 1);
    assert_ne!(after.content, before.content);
    assert!(after == merged);
}

#[test]
fn group_blob_round_trips() {
    let mut w = world();
    let mut bobs = add(&mut w, 3);
    let (_, refs, _) = propose_adds(&mut w, 2);
    for bob in &mut bobs {
        for r in &refs {
            assert!(!bob.pending(&GID).contains(r));
        }
    }

    let blob = w.alice.export_group(&GID).unwrap();
    let mut alice = Device::new(identity("alice", 1), Some(w.alice.signer_secret())).unwrap();
    assert_eq!(alice.import_group(&blob).unwrap(), GID);
    assert_eq!(alice.epoch(&GID), w.alice.epoch(&GID));
    assert_eq!(alice.members(&GID).unwrap(), w.alice.members(&GID).unwrap());
    assert_eq!(alice.pending(&GID), w.alice.pending(&GID));
    assert_eq!(alice.pending(&GID).len(), 2);
    assert!(alice.exports(&GID).unwrap() == w.alice.exports(&GID).unwrap());
    assert_eq!(
        alice.binding(&GID).unwrap(),
        (binding(), vec![w.ds.public()])
    );

    let saved = w.view.save();
    let mut view = View::load(&saved).unwrap();
    assert_eq!(view.gid(), GID);
    assert_eq!(view.epoch(), w.view.epoch());
    assert_eq!(view.leaves().unwrap(), w.view.leaves().unwrap());
    assert_eq!(view.tree().unwrap(), w.view.tree().unwrap());
    let mut pending = view.pending().unwrap();
    pending.sort();
    let mut sorted = refs.clone();
    sorted.sort();
    assert_eq!(pending, sorted);

    // The restored device and the restored view carry on together.
    let out = alice.commit_refs(&GID, &refs, false).unwrap();
    accept(&mut view, &out);
    alice.confirm(&GID).unwrap();
    assert_eq!(view.leaves().unwrap().len(), 6);
    assert_eq!(alice.members(&GID).unwrap(), view.leaves().unwrap());

    for bad in [&blob[..blob.len() - 1], &blob[1..], &[][..], &[9][..]] {
        assert!(matches!(alice.import_group(bad), Err(Error::Stored)));
        assert!(matches!(View::load(bad), Err(Error::Stored)));
    }
}

#[test]
fn key_package_checks() {
    let mut bob = device("bob", 2);
    let kp = bob.key_packages(1, false, now(), 56).unwrap().remove(0);
    let info = check_key_package(&kp).unwrap();
    assert_eq!(info.identity, identity("bob", 2));
    assert_eq!(info.signature_pub, bob.signature_pub());
    assert_eq!(info.not_after - info.not_before, 57 * 86_400);
    assert!(!info.last_resort);
    assert_eq!(info.r#ref.len(), 48);
    assert!(current_key_package(&kp));
    let classical = foreign::classical();
    assert!(!current_key_package(&classical));
    assert!(check_key_package(&classical).is_err());
    let bare_key = foreign::bare_key();
    assert!(!current_key_package(&bare_key));
    assert!(check_key_package(&bare_key).is_err());
    assert!(!current_key_package(&kp[..kp.len() - 1]));

    assert!(matches!(
        bob.key_packages(1, false, now(), 90),
        Err(Error::Lifetime)
    ));
    let mut bent = kp.clone();
    let last = bent.len() - 1;
    bent[last] ^= 1;
    assert_eq!(check_key_package(&bent), Err(Error::KeyPackage));
    assert_eq!(
        check_key_package(&kp[..kp.len() - 1]),
        Err(Error::KeyPackage)
    );
    assert_eq!(check_key_package(&[]), Err(Error::KeyPackage));
    // A package of another suite, or of a leaf without the group binding among its
    // capabilities, is not one of ours.
    assert_eq!(
        check_key_package(&foreign::other_suite()),
        Err(Error::KeyPackage)
    );
    assert_eq!(
        check_key_package(&foreign::no_binding()),
        Err(Error::KeyPackage)
    );
    assert_eq!(
        check_key_package(&foreign::other_identity()),
        Err(Error::KeyPackage)
    );
}

// KeyPackages a device of this app never makes.
mod foreign {
    use openmls::prelude::tls_codec::Serialize as _;
    use openmls::prelude::{
        BasicCredential, Capabilities, Ciphersuite, CredentialType, CredentialWithKey,
        ExtensionType, KeyPackage, ProtocolVersion,
    };
    use openmls_basic_credential::SignatureKeyPair;
    use openmls_traits::signatures::Signer;
    use rchat_e2ee::profile::{Provider, RCHAT_EXT, SUITE, SignatureKeys, capabilities};

    fn made(
        suite: Ciphersuite,
        caps: Capabilities,
        identity: &[u8],
        signer: &impl Signer,
        public: &[u8],
    ) -> Vec<u8> {
        let credential = CredentialWithKey {
            credential: BasicCredential::new(identity.to_vec()).into(),
            signature_key: public.into(),
        };
        KeyPackage::builder()
            .leaf_node_capabilities(caps)
            .build(suite, &Provider::default(), signer, credential)
            .unwrap()
            .key_package()
            .tls_serialize_detached()
            .unwrap()
    }

    /// Signed by a bare key of the suite's own signature scheme.
    fn bare(suite: Ciphersuite, caps: Capabilities, identity: &[u8]) -> Vec<u8> {
        let signer = SignatureKeyPair::new(suite.signature_algorithm()).unwrap();
        made(suite, caps, identity, &signer, signer.public())
    }

    /// Signed by a key of the profile's own kind.
    fn build(suite: Ciphersuite, caps: Capabilities, identity: &[u8]) -> Vec<u8> {
        let signer = SignatureKeys::from_seed(&[3; 32]);
        made(suite, caps, identity, &signer, signer.public())
    }

    const NAME: &[u8] = b"rchat1|d|bob|00000000000000000000000000000002";

    pub fn other_suite() -> Vec<u8> {
        let suite = Ciphersuite::MLS_128_DHKEMX25519_CHACHA20POLY1305_SHA256_Ed25519;
        build(suite, Capabilities::default(), NAME)
    }

    /// A KeyPackage of the profile's suite whose leaf has a bare Ed25519 key, as a device made
    /// before the profile's keys became hybrid.
    pub fn bare_key() -> Vec<u8> {
        bare(SUITE, capabilities(), NAME)
    }

    /// A KeyPackage of the classical suite a device made before the profile's suite changed.
    pub fn classical() -> Vec<u8> {
        let suite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
        let caps = Capabilities::new(
            Some(&[ProtocolVersion::Mls10]),
            Some(&[suite]),
            Some(&[ExtensionType::Unknown(RCHAT_EXT), ExtensionType::LastResort]),
            Some(&[]),
            Some(&[CredentialType::Basic]),
        );
        bare(suite, caps, NAME)
    }

    pub fn no_binding() -> Vec<u8> {
        build(SUITE, Capabilities::default(), NAME)
    }

    pub fn other_identity() -> Vec<u8> {
        build(SUITE, capabilities(), b"someone")
    }
}

#[test]
fn a_view_starts_again_from_a_group_info_and_its_tree() {
    let mut w = world();
    let (_, refs, _) = propose_adds(&mut w, 2);
    let out = w.alice.commit_refs(&GID, &refs, false).unwrap();
    accept(&mut w.view, &out);
    w.alice.confirm(&GID).unwrap();
    let again = View::from_group_info(&out.group_info, &w.view.tree().unwrap()).unwrap();
    assert_eq!(again.gid(), GID);
    assert_eq!(again.epoch(), w.view.epoch());
    assert_eq!(again.leaves().unwrap(), w.view.leaves().unwrap());
    let other = w.alice.self_update(&GID, &[]).unwrap();
    assert!(again.check_commit(&other.commit).is_ok());
    assert!(View::from_group_info(&out.commit, &w.view.tree().unwrap()).is_err());
}
