//! Where one group's MLS state lives: a store of its own, kept and restored as one blob.

use crate::Error;
use crate::profile::{SUITE, verify};
use openmls::prelude::{Ciphersuite, SignatureScheme};
use openmls_memory_storage::MemoryStorage;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::OpenMlsProvider;
use openmls_traits::crypto::OpenMlsCrypto;
use openmls_traits::types::{
    AeadType, CryptoError, ExporterSecret, HashType, HpkeCiphertext, HpkeConfig, HpkeKeyPair,
    KemOutput,
};
use std::collections::BTreeMap;
use tls_codec::SecretVLBytes;

const BLOB_VERSION: u8 = 1;

/// The library's crypto for the profile's ciphersuite alone, with its signatures checked as the
/// profile's hybrid keys. Signing goes through the device's own signer, never through here.
#[derive(Default)]
pub(crate) struct Crypto(RustCrypto);

impl Crypto {
    pub(crate) fn rand(&self) -> &RustCrypto {
        &self.0
    }
}

impl OpenMlsCrypto for Crypto {
    fn supports(&self, suite: Ciphersuite) -> Result<(), CryptoError> {
        match suite == SUITE {
            true => Ok(()),
            false => Err(CryptoError::UnsupportedCiphersuite),
        }
    }

    fn supported_ciphersuites(&self) -> Vec<Ciphersuite> {
        vec![SUITE]
    }

    fn hkdf_extract(
        &self,
        hash: HashType,
        salt: &[u8],
        ikm: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        self.0.hkdf_extract(hash, salt, ikm)
    }

    fn hmac(
        &self,
        hash: HashType,
        key: &[u8],
        message: &[u8],
    ) -> Result<SecretVLBytes, CryptoError> {
        self.0.hmac(hash, key, message)
    }

    fn hkdf_expand(
        &self,
        hash: HashType,
        prk: &[u8],
        info: &[u8],
        len: usize,
    ) -> Result<SecretVLBytes, CryptoError> {
        self.0.hkdf_expand(hash, prk, info, len)
    }

    fn hash(&self, hash: HashType, data: &[u8]) -> Result<Vec<u8>, CryptoError> {
        self.0.hash(hash, data)
    }

    fn aead_encrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        data: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.0.aead_encrypt(alg, key, data, nonce, aad)
    }

    fn aead_decrypt(
        &self,
        alg: AeadType,
        key: &[u8],
        ct: &[u8],
        nonce: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.0.aead_decrypt(alg, key, ct, nonce, aad)
    }

    fn signature_key_gen(&self, _: SignatureScheme) -> Result<(Vec<u8>, Vec<u8>), CryptoError> {
        Err(CryptoError::UnsupportedSignatureScheme)
    }

    fn verify_signature(
        &self,
        alg: SignatureScheme,
        data: &[u8],
        pk: &[u8],
        signature: &[u8],
    ) -> Result<(), CryptoError> {
        match alg == SignatureScheme::ED25519 && verify(pk, data, signature) {
            true => Ok(()),
            false => Err(CryptoError::InvalidSignature),
        }
    }

    fn sign(&self, _: SignatureScheme, _: &[u8], _: &[u8]) -> Result<Vec<u8>, CryptoError> {
        Err(CryptoError::UnsupportedSignatureScheme)
    }

    fn hpke_seal(
        &self,
        config: HpkeConfig,
        pk_r: &[u8],
        info: &[u8],
        aad: &[u8],
        ptxt: &[u8],
    ) -> Result<HpkeCiphertext, CryptoError> {
        self.0.hpke_seal(config, pk_r, info, aad, ptxt)
    }

    fn hpke_open(
        &self,
        config: HpkeConfig,
        input: &HpkeCiphertext,
        sk_r: &[u8],
        info: &[u8],
        aad: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        self.0.hpke_open(config, input, sk_r, info, aad)
    }

    fn hpke_setup_sender_and_export(
        &self,
        config: HpkeConfig,
        pk_r: &[u8],
        info: &[u8],
        exporter_context: &[u8],
        exporter_length: usize,
    ) -> Result<(KemOutput, ExporterSecret), CryptoError> {
        self.0
            .hpke_setup_sender_and_export(config, pk_r, info, exporter_context, exporter_length)
    }

    fn hpke_setup_receiver_and_export(
        &self,
        config: HpkeConfig,
        enc: &[u8],
        sk_r: &[u8],
        info: &[u8],
        exporter_context: &[u8],
        exporter_length: usize,
    ) -> Result<ExporterSecret, CryptoError> {
        self.0.hpke_setup_receiver_and_export(
            config,
            enc,
            sk_r,
            info,
            exporter_context,
            exporter_length,
        )
    }

    fn derive_hpke_keypair(
        &self,
        config: HpkeConfig,
        ikm: &[u8],
    ) -> Result<HpkeKeyPair, CryptoError> {
        self.0.derive_hpke_keypair(config, ikm)
    }
}

/// The crypto and the storage MLS runs over, for one group or for a device's KeyPackages.
#[derive(Default)]
pub(crate) struct Mem {
    crypto: Crypto,
    storage: MemoryStorage,
}

impl OpenMlsProvider for Mem {
    type CryptoProvider = Crypto;
    type RandProvider = RustCrypto;
    type StorageProvider = MemoryStorage;

    fn storage(&self) -> &MemoryStorage {
        &self.storage
    }

    fn crypto(&self) -> &Crypto {
        &self.crypto
    }

    fn rand(&self) -> &RustCrypto {
        self.crypto.rand()
    }
}

pub(crate) type Entries = BTreeMap<Vec<u8>, Vec<u8>>;

impl Mem {
    pub(crate) fn with(entries: Entries) -> Mem {
        let mem = Mem::default();
        if let Ok(mut values) = mem.storage.values.write() {
            values.extend(entries);
        }
        mem
    }

    pub(crate) fn entries(&self) -> Entries {
        self.storage
            .values
            .read()
            .map(|values| values.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default()
    }

    pub(crate) fn remove(&self, key: &[u8]) {
        if let Ok(mut values) = self.storage.values.write() {
            values.remove(key);
        }
    }

    /// Everything stored, behind `tag` (a group id, or nothing for a device's KeyPackages).
    pub(crate) fn blob(&self, tag: &[u8]) -> Vec<u8> {
        let entries = self.entries();
        let mut out = vec![BLOB_VERSION];
        let mut field = |x: &[u8]| {
            out.extend_from_slice(&(x.len() as u32).to_be_bytes());
            out.extend_from_slice(x);
        };
        field(tag);
        for (key, value) in &entries {
            field(key);
            field(value);
        }
        out
    }

    /// Reads a blob back into its tag and a store.
    pub(crate) fn from_blob(blob: &[u8]) -> Result<(Vec<u8>, Mem), Error> {
        let (version, mut rest) = blob.split_first().ok_or(Error::Stored)?;
        if *version != BLOB_VERSION {
            return Err(Error::Stored);
        }
        let mut field = || {
            let (len, tail) = rest.split_first_chunk::<4>().ok_or(Error::Stored)?;
            let len = u32::from_be_bytes(*len) as usize;
            if tail.len() < len {
                return Err(Error::Stored);
            }
            let (x, tail) = tail.split_at(len);
            rest = tail;
            Ok(x.to_vec())
        };
        let tag = field()?;
        let mut entries = Entries::new();
        while let Ok(key) = field() {
            entries.insert(key, field()?);
        }
        if !rest.is_empty() {
            return Err(Error::Stored);
        }
        Ok((tag, Mem::with(entries)))
    }
}
