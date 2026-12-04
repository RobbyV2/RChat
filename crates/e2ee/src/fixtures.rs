//! State as devices and the delivery service made it before the profile's keys became hybrid,
//! for tests that it is refused.

use crate::client::{message, sent, tree_in};
use crate::codec::{Audience, Identity, Kind, RChatGroup};
use crate::profile::create_config;
use crate::store::Mem;
use openmls::prelude::tls_codec::Serialize as _;
use openmls::prelude::{
    BasicCredential, CredentialWithKey, GroupId, MlsGroup, MlsMessageBodyIn, ProposalStore,
    PublicGroup, SignatureScheme,
};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::{OpenMlsRustCrypto, RustCrypto};
use openmls_traits::OpenMlsProvider;

/// The service's saved view of DM group `gid`, made with bare Ed25519 keys for its one device
/// and for the service.
pub fn bare_group(gid: [u8; 16]) -> Vec<u8> {
    let provider = OpenMlsRustCrypto::default();
    let ds = SignatureKeyPair::new(SignatureScheme::ED25519).expect("key");
    let signer = SignatureKeyPair::new(SignatureScheme::ED25519).expect("key");
    let identity = Identity {
        kind: Kind::Device,
        username: "alice".into(),
        device_id: format!("{:032x}", 1),
    };
    let binding = RChatGroup {
        instance: "localhost".into(),
        audience: Audience::Dm,
        space_id: [9; 16],
        generation: 1,
        compliance: false,
        public: false,
        compliance_key: Vec::new(),
    };
    let credential = CredentialWithKey {
        credential: BasicCredential::new(identity.to_bytes()).into(),
        signature_key: signer.public().into(),
    };
    let config = create_config(ds.public(), &binding.encode()).expect("config");
    let mls = MlsGroup::new_with_group_id(
        &provider,
        &signer,
        &config,
        GroupId::from_slice(&gid),
        credential,
    )
    .expect("group");
    let info = mls
        .export_group_info(provider.crypto(), &signer, false)
        .expect("info");
    let MlsMessageBodyIn::GroupInfo(info) = message(&sent(&info).expect("sent"))
        .expect("message")
        .extract()
    else {
        panic!("a group info");
    };
    let tree = mls
        .export_ratchet_tree()
        .tls_serialize_detached()
        .expect("tree");
    let mem = Mem::default();
    PublicGroup::from_external(
        &RustCrypto::default(),
        mem.storage(),
        tree_in(&tree).expect("tree"),
        info,
        ProposalStore::new(),
    )
    .expect("public group");
    mem.blob(&gid)
}
