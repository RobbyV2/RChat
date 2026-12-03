//! Authenticated encryption under a 256-bit key.

use crate::Error;
use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead as _, KeyInit, Payload};
use chacha20poly1305::XChaCha20Poly1305;

pub const KEY_LEN: usize = 32;
pub const TAG_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Aead {
    /// For nonces that count: a key never sees the same nonce twice.
    Aes256Gcm,
    /// For nonces drawn at random.
    XChaCha20Poly1305,
}

impl Aead {
    pub const fn nonce_len(self) -> usize {
        match self {
            Aead::Aes256Gcm => 12,
            Aead::XChaCha20Poly1305 => 24,
        }
    }

    pub const fn id(self) -> u8 {
        match self {
            Aead::Aes256Gcm => 1,
            Aead::XChaCha20Poly1305 => 2,
        }
    }

    pub const fn from_id(id: u8) -> Option<Aead> {
        match id {
            1 => Some(Aead::Aes256Gcm),
            2 => Some(Aead::XChaCha20Poly1305),
            _ => None,
        }
    }
}

/// The ciphertext of `plain` with its tag after it.
pub fn seal(
    alg: Aead,
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, Error> {
    if nonce.len() != alg.nonce_len() {
        return Err(Error::Length);
    }
    let payload = Payload { msg: plain, aad };
    match alg {
        Aead::Aes256Gcm => Aes256Gcm::new(key.into())
            .encrypt(nonce.try_into().map_err(|_| Error::Length)?, payload),
        Aead::XChaCha20Poly1305 => XChaCha20Poly1305::new(key.into())
            .encrypt(nonce.try_into().map_err(|_| Error::Length)?, payload),
    }
    .map_err(|_| Error::Length)
}

/// The plaintext of what `seal` made, when the key, nonce and associated data are the same.
pub fn open(
    alg: Aead,
    key: &[u8; KEY_LEN],
    nonce: &[u8],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, Error> {
    if nonce.len() != alg.nonce_len() {
        return Err(Error::Length);
    }
    if sealed.len() < TAG_LEN {
        return Err(Error::Invalid);
    }
    let payload = Payload { msg: sealed, aad };
    match alg {
        Aead::Aes256Gcm => Aes256Gcm::new(key.into())
            .decrypt(nonce.try_into().map_err(|_| Error::Length)?, payload),
        Aead::XChaCha20Poly1305 => XChaCha20Poly1305::new(key.into())
            .decrypt(nonce.try_into().map_err(|_| Error::Length)?, payload),
    }
    .map_err(|_| Error::Invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn aes_256_gcm_matches_the_gcm_specification_case_14() {
        let sealed = seal(Aead::Aes256Gcm, &[0; 32], &[0; 12], &[], &[0; 16]).expect("seals");
        assert_eq!(
            sealed,
            unhex("cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919")
        );
        assert_eq!(
            open(Aead::Aes256Gcm, &[0; 32], &[0; 12], &[], &sealed).expect("opens"),
            [0; 16]
        );
    }

    #[test]
    fn xchacha20_poly1305_matches_the_draft_example() {
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let key: [u8; 32] =
            unhex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f")
                .try_into()
                .expect("32 bytes");
        let nonce = unhex("404142434445464748494a4b4c4d4e4f5051525354555657");
        let aad = unhex("50515253c0c1c2c3c4c5c6c7");
        let sealed = seal(Aead::XChaCha20Poly1305, &key, &nonce, &aad, plain).expect("seals");
        assert_eq!(
            sealed,
            unhex(concat!(
                "bd6d179d3e83d43b9576579493c0e939572a1700252bfaccbed2902c21396cbb",
                "731c7f1b0b4aa6440bf3a82f4eda7e39ae64c6708c54c216cb96b72e1213b452",
                "2f8c9ba40db5d945b11b69b982c1bb9e3f3fac2bc369488f76b2383565d3fff9",
                "21f9664c97637da9768812f615c68b13b52e",
                "c0875924c1c7987947deafd8780acf49"
            ))
        );
        assert_eq!(
            open(Aead::XChaCha20Poly1305, &key, &nonce, &aad, &sealed).expect("opens"),
            plain
        );
    }

    #[test]
    fn a_changed_byte_nonce_or_associated_data_does_not_open() {
        for alg in [Aead::Aes256Gcm, Aead::XChaCha20Poly1305] {
            let key = [7u8; 32];
            let nonce = vec![1u8; alg.nonce_len()];
            let sealed = seal(alg, &key, &nonce, b"aad", b"text").expect("seals");
            assert_eq!(sealed.len(), 4 + TAG_LEN);
            assert_eq!(
                open(alg, &key, &nonce, b"aad", &sealed).expect("opens"),
                b"text"
            );
            let mut changed = sealed.clone();
            changed[0] ^= 1;
            assert_eq!(
                open(alg, &key, &nonce, b"aad", &changed),
                Err(Error::Invalid)
            );
            assert_eq!(
                open(alg, &key, &nonce, b"other", &sealed),
                Err(Error::Invalid)
            );
            assert_eq!(
                open(alg, &[8; 32], &nonce, b"aad", &sealed),
                Err(Error::Invalid)
            );
            let other = vec![2u8; alg.nonce_len()];
            assert_eq!(
                open(alg, &key, &other, b"aad", &sealed),
                Err(Error::Invalid)
            );
            assert_eq!(
                open(alg, &key, &nonce, b"aad", &sealed[..8]),
                Err(Error::Invalid)
            );
            assert_eq!(seal(alg, &key, &nonce[1..], b"", b""), Err(Error::Length));
            assert_eq!(
                open(alg, &key, &nonce[1..], b"", &sealed),
                Err(Error::Length)
            );
            assert_eq!(Aead::from_id(alg.id()), Some(alg));
        }
        assert_eq!(Aead::from_id(0), None);
    }
}
