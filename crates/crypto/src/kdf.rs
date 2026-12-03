//! Key derivation: HKDF for keys from secrets, Argon2id for keys from what a person types.

use crate::hash::Hash;
use crate::{Error, Suite};
use hkdf::Hkdf;
use sha2::{Sha256, Sha384, Sha512};

/// HKDF extract: the pseudorandom key of `ikm` under `salt`.
pub fn extract(alg: Hash, salt: &[u8], ikm: &[u8]) -> Vec<u8> {
    match alg {
        Hash::Sha256 => Hkdf::<Sha256>::extract(Some(salt), ikm).0.to_vec(),
        Hash::Sha384 => Hkdf::<Sha384>::extract(Some(salt), ikm).0.to_vec(),
        Hash::Sha512 => Hkdf::<Sha512>::extract(Some(salt), ikm).0.to_vec(),
    }
}

/// HKDF expand: `len` bytes from the pseudorandom key `prk` for `info`.
pub fn expand(alg: Hash, prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    let mut out = vec![0u8; len];
    let done = match alg {
        Hash::Sha256 => Hkdf::<Sha256>::from_prk(prk)
            .map_err(|_| Error::Length)?
            .expand(info, &mut out)
            .is_ok(),
        Hash::Sha384 => Hkdf::<Sha384>::from_prk(prk)
            .map_err(|_| Error::Length)?
            .expand(info, &mut out)
            .is_ok(),
        Hash::Sha512 => Hkdf::<Sha512>::from_prk(prk)
            .map_err(|_| Error::Length)?
            .expand(info, &mut out)
            .is_ok(),
    };
    match done {
        true => Ok(out),
        false => Err(Error::Length),
    }
}

/// HKDF, both steps: `len` bytes from `ikm` under `salt` for `info`.
pub fn hkdf(alg: Hash, ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, Error> {
    expand(alg, &extract(alg, salt, ikm), info, len)
}

/// HKDF under the suite's hash.
pub fn derive(
    suite: Suite,
    ikm: &[u8],
    salt: &[u8],
    info: &[u8],
    len: usize,
) -> Result<Vec<u8>, Error> {
    hkdf(suite.info().kdf, ikm, salt, info, len)
}

/// A seed for one role from a seed that stands for several: a key pair of each role takes its
/// own, so no two algorithms ever expand the same bytes.
pub fn role_seed(seed: &[u8; 32], label: &str) -> [u8; 32] {
    let mut out = [0u8; 32];
    Hkdf::<Sha512>::new(None, seed)
        .expand(label.as_bytes(), &mut out)
        .unwrap_or_else(|_| unreachable!("32 bytes are within the HKDF limit"));
    out
}

/// Argon2id (version 0x13): `len` bytes from a password, with `memory_kib` of memory, `passes`
/// passes and `lanes` lanes.
pub fn argon2id(
    password: &[u8],
    salt: &[u8],
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    len: usize,
) -> Result<Vec<u8>, Error> {
    let params =
        argon2::Params::new(memory_kib, passes, lanes, Some(len)).map_err(|_| Error::Length)?;
    let mut out = vec![0u8; len];
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password, salt, &mut out)
        .map_err(|_| Error::Length)?;
    Ok(out)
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
    fn hkdf_sha256_matches_rfc_5869_case_1() {
        let ikm = [0x0b; 22];
        let salt = unhex("000102030405060708090a0b0c");
        let info = unhex("f0f1f2f3f4f5f6f7f8f9");
        let prk = extract(Hash::Sha256, &salt, &ikm);
        assert_eq!(
            prk,
            unhex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5")
        );
        let okm = unhex(
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
        );
        assert_eq!(expand(Hash::Sha256, &prk, &info, 42).expect("expands"), okm);
        assert_eq!(
            hkdf(Hash::Sha256, &ikm, &salt, &info, 42).expect("derives"),
            okm
        );
    }

    #[test]
    fn each_suite_derives_under_its_own_hash() {
        let classical = derive(Suite::C1, b"secret", b"salt", b"info", 32).expect("derives");
        let hybrid = derive(Suite::H1, b"secret", b"salt", b"info", 32).expect("derives");
        assert_eq!(
            classical,
            hkdf(Hash::Sha256, b"secret", b"salt", b"info", 32).expect("derives")
        );
        assert_eq!(
            hybrid,
            hkdf(Hash::Sha512, b"secret", b"salt", b"info", 32).expect("derives")
        );
        assert_ne!(classical, hybrid);
    }

    #[test]
    fn more_than_the_limit_is_refused() {
        assert_eq!(
            hkdf(Hash::Sha256, b"k", b"", b"", 255 * 32 + 1),
            Err(Error::Length)
        );
        assert!(hkdf(Hash::Sha256, b"k", b"", b"", 255 * 32).is_ok());
    }

    #[test]
    fn role_seeds_differ_by_label() {
        let seed = [9u8; 32];
        assert_ne!(role_seed(&seed, "a"), role_seed(&seed, "b"));
        assert_eq!(role_seed(&seed, "a"), role_seed(&seed, "a"));
        assert_ne!(role_seed(&seed, "a"), seed);
    }

    #[test]
    fn argon2id_matches_the_reference_answers() {
        // Two answers of the reference implementation for the password "password" and the salt
        // "somesalt": 256 KiB and two passes, on one lane and on two.
        assert_eq!(
            argon2id(b"password", b"somesalt", 256, 2, 1, 32).expect("derives"),
            unhex("9dfeb910e80bad0311fee20f9c0e2b12c17987b4cac90c2ef54d5b3021c68bfe")
        );
        assert_eq!(
            argon2id(b"password", b"somesalt", 256, 2, 2, 32).expect("derives"),
            unhex("6d093c501fd5999645e0ea3bf620d7b8be7fd2db59c20d9fff9539da2bf57037")
        );
        assert_eq!(
            argon2id(b"password", b"short", 256, 2, 1, 32),
            Err(Error::Length)
        );
        assert_eq!(
            argon2id(b"password", b"somesalt", 1, 2, 1, 32),
            Err(Error::Length)
        );
    }
}
