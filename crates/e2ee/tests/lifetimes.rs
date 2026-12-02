use std::thread::sleep;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use openmls::messages::group_info::VerifiableGroupInfo;
use openmls::prelude::{
    BasicCredential, CredentialType, CredentialWithKey, ExtensionType, GroupId, KeyPackage,
    LeafNodeParameters, Lifetime, MIXED_PLAINTEXT_WIRE_FORMAT_POLICY, MlsGroup, MlsMessageBodyIn,
    MlsMessageIn, MlsMessageOut, OpenMlsProvider, ProcessedMessageContent, ProtocolMessage,
    RatchetTreeIn, StagedWelcome, Welcome,
};
use openmls_basic_credential::SignatureKeyPair;
use rchat_e2ee::Error;
use rchat_e2ee::profile::{
    self, KEYPACKAGE_DAYS_MAX, Provider, RCHAT_EXT, SUITE, capabilities, create_config,
    join_config, lifetime,
};
use tls_codec::Deserialize;

const DS: [u8; 32] = [7; 32];
const BINDING: &[u8] = b"binding";

struct Device {
    provider: Provider,
    signer: SignatureKeyPair,
    credential: CredentialWithKey,
}

fn device(name: &str, id: u8) -> Device {
    let provider = Provider::default();
    let signer = SignatureKeyPair::new(SUITE.signature_algorithm()).unwrap();
    signer.store(provider.storage()).unwrap();
    let identity = format!("rchat1|d|{name}|{}", format!("{id:02x}").repeat(16));
    let credential = CredentialWithKey {
        credential: BasicCredential::new(identity.into_bytes()).into(),
        signature_key: signer.to_public_vec().into(),
    };
    Device {
        provider,
        signer,
        credential,
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

// The library reads the system clock when it checks a lifetime, so these tests wait for it.
fn wait_past(at: u64) {
    while now() <= at {
        sleep(Duration::from_millis(50));
    }
}

fn key_package(d: &Device, life: Lifetime) -> KeyPackage {
    KeyPackage::builder()
        .key_package_lifetime(life)
        .leaf_node_capabilities(capabilities())
        .build(SUITE, &d.provider, &d.signer, d.credential.clone())
        .unwrap()
        .key_package()
        .clone()
}

fn long_lived(d: &Device) -> KeyPackage {
    key_package(d, lifetime(now(), 56).unwrap())
}

fn group(d: &Device, id: &[u8]) -> MlsGroup {
    MlsGroup::new_with_group_id(
        &d.provider,
        &d.signer,
        &create_config(&DS, BINDING).unwrap(),
        GroupId::from_slice(id),
        d.credential.clone(),
    )
    .unwrap()
}

fn received(out: &MlsMessageOut) -> MlsMessageBodyIn {
    MlsMessageIn::tls_deserialize_exact(out.to_bytes().unwrap())
        .unwrap()
        .extract()
}

fn welcome(out: &MlsMessageOut) -> Welcome {
    match received(out) {
        MlsMessageBodyIn::Welcome(w) => w,
        _ => panic!("not a Welcome"),
    }
}

fn commit(out: &MlsMessageOut) -> ProtocolMessage {
    match received(out) {
        MlsMessageBodyIn::PublicMessage(m) => m.into(),
        _ => panic!("not a public message"),
    }
}

fn group_info(g: &MlsGroup, d: &Device) -> VerifiableGroupInfo {
    let out = g
        .export_group_info(d.provider.crypto(), &d.signer, false)
        .unwrap();
    match received(&out) {
        MlsMessageBodyIn::GroupInfo(info) => info,
        _ => panic!("not a GroupInfo"),
    }
}

fn tree(g: &MlsGroup) -> RatchetTreeIn {
    g.export_ratchet_tree().into()
}

fn add(g: &mut MlsGroup, by: &Device, packages: &[KeyPackage]) -> (MlsMessageOut, MlsMessageOut) {
    let (commit, welcome, _) = g.add_members(&by.provider, &by.signer, packages).unwrap();
    g.merge_pending_commit(&by.provider).unwrap();
    (commit, welcome)
}

fn join_by_welcome(d: &Device, w: Welcome, tree: RatchetTreeIn, skip: bool) -> Result<(), String> {
    let builder = StagedWelcome::build_from_welcome(&d.provider, &join_config(), w)
        .map_err(|e| format!("{e:?}"))?
        .with_ratchet_tree(tree);
    let builder = if skip {
        builder.skip_lifetime_validation()
    } else {
        builder
    };
    let staged = builder.build().map_err(|e| format!("{e:?}"))?;
    staged
        .into_group(&d.provider)
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

fn join_by_commit(
    d: &Device,
    info: VerifiableGroupInfo,
    tree: RatchetTreeIn,
    skip: bool,
) -> Result<(), String> {
    let builder = MlsGroup::external_commit_builder()
        .with_ratchet_tree(tree)
        .with_config(join_config());
    let builder = if skip {
        builder.skip_lifetime_validation()
    } else {
        builder
    };
    builder
        .build_group(&d.provider, info, d.credential.clone())
        .map_err(|e| format!("{e:?}"))?
        .leaf_node_parameters(
            LeafNodeParameters::builder()
                .with_capabilities(capabilities())
                .build(),
        )
        .load_psks(d.provider.storage())
        .map_err(|e| format!("{e:?}"))?
        .build(d.provider.rand(), d.provider.crypto(), &d.signer, |_| true)
        .map_err(|e| format!("{e:?}"))?
        .finalize(&d.provider)
        .map(|_| ())
        .map_err(|e| format!("{e:?}"))
}

fn process(g: &mut MlsGroup, d: &Device, out: &MlsMessageOut) -> Result<(), String> {
    let processed = g
        .process_message(&d.provider, commit(out))
        .map_err(|e| format!("{e:?}"))?;
    match processed.into_content() {
        ProcessedMessageContent::StagedCommitMessage(staged) => g
            .merge_staged_commit(&d.provider, *staged)
            .map_err(|e| format!("{e:?}")),
        _ => panic!("not a commit"),
    }
}

#[test]
fn joins_work_after_passive_leaves_expire() {
    let alice = device("alice", 1);
    let passive = device("bob", 2);
    let mut g = group(&alice, b"g");
    let start = now();
    let short = Lifetime::init(start - 3600, start + 2);
    add(&mut g, &alice, &[key_package(&passive, short)]);
    wait_past(start + 2);

    let strict = device("carol", 3);
    let lenient = device("dave", 4);
    let (_, w) = add(&mut g, &alice, &[long_lived(&strict), long_lived(&lenient)]);
    let refused = join_by_welcome(&strict, welcome(&w), tree(&g), false).unwrap_err();
    assert!(refused.contains("Lifetime"), "{refused}");
    join_by_welcome(&lenient, welcome(&w), tree(&g), true).unwrap();

    let refused =
        join_by_commit(&device("erin", 5), group_info(&g, &alice), tree(&g), false).unwrap_err();
    assert!(refused.contains("Lifetime"), "{refused}");
    join_by_commit(&device("frank", 6), group_info(&g, &alice), tree(&g), true).unwrap();
}

#[test]
fn walk_past_consumed_keypackage_expiry() {
    // Seconds stand for days: the log is kept for 2, and a KeyPackage is consumed only with at
    // least 7 more than that left.
    const RETENTION: u64 = 2;
    let alice = device("alice", 1);
    let walker = device("bob", 2);
    let mut expired = group(&alice, b"expired");
    let mut kept = group(&alice, b"kept");
    let join = |g: &mut MlsGroup| {
        let (_, w) = add(g, &alice, &[long_lived(&walker)]);
        let staged =
            StagedWelcome::build_from_welcome(&walker.provider, &join_config(), welcome(&w))
                .unwrap()
                .with_ratchet_tree(tree(g))
                .build()
                .unwrap();
        staged.into_group(&walker.provider).unwrap()
    };
    let mut walks_expired = join(&mut expired);
    let mut walks_kept = join(&mut kept);
    let start = now();
    let short = Lifetime::init(start - 3600, start + RETENTION);
    let (lost, _) = add(
        &mut expired,
        &alice,
        &[key_package(&device("carol", 3), short)],
    );
    let floor = Lifetime::init(start - 3600, start + RETENTION + 7);
    let logged: Vec<MlsMessageOut> = (4..7)
        .map(|id| {
            add(
                &mut kept,
                &alice,
                &[key_package(&device("dave", id), floor)],
            )
            .0
        })
        .collect();
    wait_past(start + RETENTION);

    let refused = process(&mut walks_expired, &walker, &lost).unwrap_err();
    assert!(refused.contains("Lifetime"), "{refused}");

    // Every commit logged inside the window still walks at its end.
    for commit in &logged {
        process(&mut walks_kept, &walker, commit).unwrap();
    }
}

#[test]
fn profile_is_the_spec_profile() {
    let config = create_config(&DS, BINDING).unwrap();
    assert_eq!(
        config.wire_format_policy(),
        MIXED_PLAINTEXT_WIRE_FORMAT_POLICY
    );
    assert!(!config.use_ratchet_tree_extension());
    assert_eq!(config.max_past_epochs(), Some(0));
    assert_eq!(config.padding_size(), 0);
    assert_eq!(config.ciphersuite(), SUITE);
    let join = join_config();
    assert_eq!(
        join.wire_format_policy(),
        MIXED_PLAINTEXT_WIRE_FORMAT_POLICY
    );
    assert_eq!(join.padding_size(), 0);
    assert_eq!(config.join_config().padding_size(), join.padding_size());

    let caps = capabilities();
    assert_eq!(caps.ciphersuites(), &[SUITE.into()]);
    assert_eq!(
        caps.extensions(),
        &[ExtensionType::Unknown(RCHAT_EXT), ExtensionType::LastResort]
    );
    assert_eq!(caps.credentials(), &[CredentialType::Basic]);
    assert!(caps.proposals().is_empty());

    let extensions = config.group_context_extensions();
    let required = extensions.required_capabilities().unwrap();
    assert_eq!(
        required.extension_types(),
        &[ExtensionType::Unknown(RCHAT_EXT)]
    );
    assert!(required.proposal_types().is_empty());
    assert_eq!(required.credential_types(), &[CredentialType::Basic]);
    let senders = extensions.external_senders().unwrap();
    assert_eq!(senders, &vec![profile::ds_sender(&DS)]);
    assert_eq!(extensions.unknown(RCHAT_EXT).unwrap().0, BINDING);
}

#[test]
fn lifetime_is_backdated_and_capped() {
    let t = 1_800_000_000;
    let l = lifetime(t, 56).unwrap();
    assert_eq!(l.not_before(), t - 86_400);
    assert_eq!(l.not_after(), t + 56 * 86_400);
    assert!(
        lifetime(t, KEYPACKAGE_DAYS_MAX)
            .unwrap()
            .has_acceptable_range()
    );
    assert_eq!(lifetime(t, 84), Err(Error::Lifetime));
    assert_eq!(lifetime(t, 0), Err(Error::Lifetime));
    assert_eq!(lifetime(100, 1), Err(Error::Lifetime));
}
