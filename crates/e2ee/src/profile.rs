//! The MLS profile: one ciphersuite, one group configuration, and the lifetimes of KeyPackages.
//!
//! The ciphersuite exchanges keys with X-Wing (X25519 and ML-KEM-768) and encrypts with
//! AES-256-GCM, so messages recorded today stay private against a quantum computer.

use openmls::prelude::{
    BasicCredential, Capabilities, Ciphersuite, CredentialType, Extension, ExtensionType,
    Extensions, ExternalSender, Lifetime, MIXED_PLAINTEXT_WIRE_FORMAT_POLICY, MlsGroupCreateConfig,
    MlsGroupJoinConfig, ProtocolVersion, RequiredCapabilitiesExtension, SenderRatchetConfiguration,
    UnknownExtension,
};

use crate::Error;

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
pub fn ds_sender(ds_pub: &[u8; 32]) -> ExternalSender {
    ExternalSender::new(
        ds_pub.to_vec().into(),
        BasicCredential::new(DS_IDENTITY.to_vec()).into(),
    )
}

/// The configuration of a new group: the delivery service as its one external sender, the
/// required capabilities, and the group's binding (`rchat_group`, already encoded).
pub fn create_config(ds_pub: &[u8; 32], rchat_group: &[u8]) -> Result<MlsGroupCreateConfig, Error> {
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

/// A device's MLS signature key pair.
pub type SignatureKeys = openmls_basic_credential::SignatureKeyPair;
