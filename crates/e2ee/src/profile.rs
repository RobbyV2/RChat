//! The MLS profile: one ciphersuite, one group configuration, and the lifetimes of KeyPackages.
//!
//! The ciphersuite exchanges keys with X-Wing (X25519 and ML-KEM-768) and encrypts with
//! AES-256-GCM, so messages recorded today stay private against a quantum computer. Every
//! signature key is a hybrid key (Ed25519 and ML-DSA-65, both must verify), carried under the
//! ciphersuite's signature scheme.

use openmls::prelude::{
    BasicCredential, Capabilities, Ciphersuite, CredentialType, Extension, ExtensionType,
    Extensions, ExternalSender, Lifetime, MIXED_PLAINTEXT_WIRE_FORMAT_POLICY, MlsGroupCreateConfig,
    MlsGroupJoinConfig, ProtocolVersion, RequiredCapabilitiesExtension, SenderRatchetConfiguration,
    UnknownExtension,
};

use crate::Error;
use openmls::prelude::SignatureScheme;
use openmls_traits::signatures::{Signer, SignerError};
use rchat_crypto::Suite;
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};

pub const SUITE: Ciphersuite = Ciphersuite::MLS_128_MLKEM768X25519_AES256GCM_SHA384_Ed25519;
/// The private extension type that binds a group to its space.
pub const RCHAT_EXT: u16 = 0xF2A0;
/// The library caps a leaf lifetime range at 84 days plus an hour; a day of it is the backdating.
pub const KEYPACKAGE_DAYS_MAX: u32 = 83;
/// How far before its making a KeyPackage starts to count, for devices whose clock is behind.
pub const KEYPACKAGE_BACKDATE_SECS: u64 = 86_400;
/// The identity of the delivery service as a group's external sender.
pub const DS_IDENTITY: &[u8] = b"rchat-ds";

pub type Provider = openmls_rust_crypto::OpenMlsRustCrypto;

/// What every leaf says it supports.
pub fn capabilities() -> Capabilities {
    Capabilities::new(
        Some(&[ProtocolVersion::Mls10]),
        Some(&[SUITE]),
        Some(&[ExtensionType::Unknown(RCHAT_EXT), ExtensionType::LastResort]),
        Some(&[]),
        Some(&[CredentialType::Basic]),
    )
}

/// The delivery service as a group names it.
pub fn ds_sender(ds_pub: &[u8]) -> ExternalSender {
    ExternalSender::new(
        ds_pub.to_vec().into(),
        BasicCredential::new(DS_IDENTITY.to_vec()).into(),
    )
}

/// The configuration of a new group: the delivery service as its one external sender, the
/// required capabilities, and the group's binding (`rchat_group`, already encoded).
pub fn create_config(ds_pub: &[u8], rchat_group: &[u8]) -> Result<MlsGroupCreateConfig, Error> {
    let extensions = Extensions::from_vec(vec![
        Extension::ExternalSenders(vec![ds_sender(ds_pub)]),
        Extension::RequiredCapabilities(RequiredCapabilitiesExtension::new(
            &[ExtensionType::Unknown(RCHAT_EXT)],
            &[],
            &[CredentialType::Basic],
        )),
        Extension::Unknown(RCHAT_EXT, UnknownExtension(rchat_group.to_vec())),
    ])
    .map_err(|_| Error::Extensions)?;
    Ok(MlsGroupCreateConfig::builder()
        .ciphersuite(SUITE)
        .capabilities(capabilities())
        .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(false)
        .max_past_epochs(0)
        .padding_size(0)
        .sender_ratchet_configuration(SenderRatchetConfiguration::default())
        .with_group_context_extensions(extensions)
        .build())
}

/// The configuration of a group joined by Welcome or by external commit.
pub fn join_config() -> MlsGroupJoinConfig {
    MlsGroupJoinConfig::builder()
        .wire_format_policy(MIXED_PLAINTEXT_WIRE_FORMAT_POLICY)
        .use_ratchet_tree_extension(false)
        .max_past_epochs(0)
        .padding_size(0)
        .sender_ratchet_configuration(SenderRatchetConfiguration::default())
        .build()
}

/// The lifetime of a KeyPackage made at `now` (seconds) to last `days`.
pub fn lifetime(now: u64, days: u32) -> Result<Lifetime, Error> {
    if !(1..=KEYPACKAGE_DAYS_MAX).contains(&days) {
        return Err(Error::Lifetime);
    }
    let not_before = now
        .checked_sub(KEYPACKAGE_BACKDATE_SECS)
        .ok_or(Error::Lifetime)?;
    let not_after = now
        .checked_add(u64::from(days) * 86_400)
        .ok_or(Error::Lifetime)?;
    Ok(Lifetime::init(not_before, not_after))
}

/// The suite of every signature key in a group.
pub const KEY_SUITE: Suite = Suite::H1;

/// A signature key of the profile: the hybrid key of a 32-byte seed.
pub struct SignatureKeys {
    key: SigningKey,
    public: Vec<u8>,
}

impl SignatureKeys {
    pub fn from_seed(seed: &[u8; 32]) -> SignatureKeys {
        let key = SigningKey::from_seed(KEY_SUITE, seed);
        let public = key.verifying_key().encode();
        SignatureKeys { key, public }
    }

    /// The public key with its suite id.
    pub fn public(&self) -> &[u8] {
        &self.public
    }

    /// Signs `msg`; the signature starts with its suite id. Callers put their own label in
    /// `msg`.
    pub fn sign_bytes(&self, msg: &[u8]) -> Vec<u8> {
        self.key.sign(msg).encode()
    }
}

impl Signer for SignatureKeys {
    fn sign(&self, payload: &[u8]) -> Result<Vec<u8>, SignerError> {
        Ok(self.sign_bytes(payload))
    }

    fn signature_scheme(&self) -> SignatureScheme {
        SignatureScheme::ED25519
    }
}

/// A signature key of the profile's suite, as a credential or a record carries it.
pub fn key_of(bytes: &[u8]) -> Result<VerifyingKey, Error> {
    match VerifyingKey::decode(bytes) {
        Ok(key) if key.suite() == KEY_SUITE => Ok(key),
        _ => Err(Error::Identity),
    }
}

/// Whether bytes have the shape of a signature key of the profile's suite: its id and its
/// length. Keys read out of a group already verified its signatures.
pub fn key_shaped(bytes: &[u8]) -> bool {
    bytes.first() == Some(&KEY_SUITE.id()) && bytes.len() == 1 + KEY_SUITE.info().verifying_key_len
}

/// Whether `sig` is a signature of the profile's suite over `msg` under `public`.
pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let Ok(key) = key_of(public) else {
        return false;
    };
    Signature::decode(sig).is_ok_and(|sig| key.verify(msg, &sig).is_ok())
}
