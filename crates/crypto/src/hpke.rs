//! Sealing to a public key: RFC 9180 base mode, one message per encapsulation.
//!
//! `h1` seals with X-Wing, HKDF-SHA512 and AES-256-GCM. Sealed bytes are the suite id, the
//! encapsulated key and the ciphertext. `c1` has no such role.

use crate::aead::{self, Aead};
use crate::codec::{split, tagged};
use crate::hash::Hash;
use crate::kem::{DecapsulationKey, EncapsulationKey, SharedSecret};
use crate::suite::KemAlg;
use crate::{Error, Suite, kdf};
use zeroize::Zeroize;

const VERSION: &[u8] = b"HPKE-v1";
const MODE_BASE: u8 = 0;

struct Ids {
    kem: u16,
    kdf: u16,
    aead: u16,
    hash: Hash,
    cipher: Aead,
}

fn ids(suite: Suite) -> Result<Ids, Error> {
    let info = suite.info();
    if !info.hpke {
        return Err(Error::Unsupported);
    }
    let kem = match info.kem {
        KemAlg::X25519 => 0x0020,
        KemAlg::XWing => 0x647a,
    };
    let kdf = match info.kdf {
        Hash::Sha256 => 0x0001,
        Hash::Sha384 => 0x0002,
        Hash::Sha512 => 0x0003,
    };
    let aead = match info.aead {
        Aead::Aes256Gcm => 0x0002,
        Aead::XChaCha20Poly1305 => return Err(Error::Unsupported),
    };
    Ok(Ids {
        kem,
        kdf,
        aead,
        hash: info.kdf,
        cipher: info.aead,
    })
}

struct Schedule {
    key: [u8; aead::KEY_LEN],
    nonce: Vec<u8>,
}

impl Drop for Schedule {
    fn drop(&mut self) {
        self.key.zeroize();
        self.nonce.zeroize();
    }
}

fn schedule(ids: &Ids, shared: &SharedSecret, info: &[u8]) -> Result<Schedule, Error> {
    let suite_id = [
        b"HPKE".as_slice(),
        &ids.kem.to_be_bytes(),
        &ids.kdf.to_be_bytes(),
        &ids.aead.to_be_bytes(),
    ]
    .concat();
    let extract = |salt: &[u8], label: &[u8], ikm: &[u8]| {
        kdf::extract(ids.hash, salt, &[VERSION, &suite_id, label, ikm].concat())
    };
    let expand = |prk: &[u8], label: &[u8], context: &[u8], len: usize| {
        let labeled = [
            (len as u16).to_be_bytes().as_slice(),
            VERSION,
            &suite_id,
            label,
            context,
        ]
        .concat();
        kdf::expand(ids.hash, prk, &labeled, len)
    };
    let context = [
        [MODE_BASE].as_slice(),
        &extract(&[], b"psk_id_hash", &[]),
        &extract(&[], b"info_hash", info),
    ]
    .concat();
    let mut secret = extract(shared.as_bytes(), b"secret", &[]);
    let mut key = expand(&secret, b"key", &context, aead::KEY_LEN)?;
    let nonce = expand(&secret, b"base_nonce", &context, ids.cipher.nonce_len())?;
    secret.zeroize();
    let schedule = Schedule {
        key: key.as_slice().try_into().map_err(|_| Error::Length)?,
        nonce,
    };
    key.zeroize();
    Ok(schedule)
}

/// Seals `plain` to `key`, bound to `info` and `aad`.
pub fn seal(
    key: &EncapsulationKey,
    info: &[u8],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, Error> {
    let ids = ids(key.suite())?;
    let sent = key.encapsulate()?;
    let schedule = schedule(&ids, &sent.secret, info)?;
    let sealed = aead::seal(ids.cipher, &schedule.key, &schedule.nonce, aad, plain)?;
    Ok(tagged(key.suite(), &[sent.ciphertext, sealed].concat()))
}

/// How long `seal` output is for `plain` bytes under `suite`.
pub fn sealed_len(suite: Suite, plain: usize) -> usize {
    1 + suite.info().ciphertext_len + plain + aead::TAG_LEN
}

/// Opens what `seal` made for the public half of `key`, with the same `info` and `aad`.
pub fn open(
    key: &DecapsulationKey,
    info: &[u8],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, Error> {
    let (suite, rest) = split(sealed)?;
    if suite != key.suite() {
        return Err(Error::Unsupported);
    }
    let ids = ids(suite)?;
    let enc = suite.info().ciphertext_len;
    if rest.len() < enc + aead::TAG_LEN {
        return Err(Error::Malformed);
    }
    let (ciphertext, body) = rest.split_at(enc);
    let shared = key.decapsulate(ciphertext)?;
    let schedule = schedule(&ids, &shared, info)?;
    aead::open(ids.cipher, &schedule.key, &schedule.nonce, aad, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_with_the_key_info_and_associated_data_it_was_sealed_with() {
        let key = DecapsulationKey::from_seed(Suite::H1, &[1; 32]);
        let sealed = seal(key.encapsulation_key(), b"info", b"aad", b"bundle").expect("seals");
        assert_eq!(sealed[0], 2);
        assert_eq!(sealed.len(), 1 + 1120 + 6 + 16);
        assert_eq!(sealed.len(), sealed_len(Suite::H1, 6));
        assert_eq!(
            open(&key, b"info", b"aad", &sealed).expect("opens"),
            b"bundle"
        );
        assert_eq!(open(&key, b"other", b"aad", &sealed), Err(Error::Invalid));
        assert_eq!(open(&key, b"info", b"other", &sealed), Err(Error::Invalid));
        let other = DecapsulationKey::from_seed(Suite::H1, &[2; 32]);
        assert_eq!(open(&other, b"info", b"aad", &sealed), Err(Error::Invalid));
        let mut changed = sealed.clone();
        *changed.last_mut().expect("bytes") ^= 1;
        assert_eq!(open(&key, b"info", b"aad", &changed), Err(Error::Invalid));
        assert_eq!(
            open(&key, b"info", b"aad", &sealed[..1000]),
            Err(Error::Malformed)
        );
    }

    #[test]
    fn two_seals_of_one_message_differ() {
        let key = DecapsulationKey::from_seed(Suite::H1, &[3; 32]);
        let a = seal(key.encapsulation_key(), b"", b"", b"text").expect("seals");
        let b = seal(key.encapsulation_key(), b"", b"", b"text").expect("seals");
        assert_ne!(a, b);
    }

    #[test]
    fn the_classical_suite_does_not_seal() {
        let key = DecapsulationKey::from_seed(Suite::C1, &[4; 32]);
        assert_eq!(
            seal(key.encapsulation_key(), b"", b"", b"text"),
            Err(Error::Unsupported)
        );
        let hybrid = DecapsulationKey::from_seed(Suite::H1, &[4; 32]);
        let sealed = seal(hybrid.encapsulation_key(), b"", b"", b"text").expect("seals");
        assert_eq!(open(&key, b"", b"", &sealed), Err(Error::Unsupported));
        let mut unknown = sealed.clone();
        unknown[0] = 9;
        assert_eq!(
            open(&hybrid, b"", b"", &unknown),
            Err(Error::UnknownSuite(9))
        );
    }
}
