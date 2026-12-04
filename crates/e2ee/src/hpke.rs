//! HPKE (RFC 9180) base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and AES-128-GCM, for
//! backup headers sealed to a phrase key, and the info approval bundles are sealed under. Sealed
//! bytes are the 32-byte encapsulated key followed by the ciphertext.

use crate::Error;
use crate::codec::lp;
use openmls_rust_crypto::RustCrypto;
use openmls_traits::crypto::OpenMlsCrypto;
use openmls_traits::types::{HpkeAeadType, HpkeCiphertext, HpkeConfig, HpkeKdfType, HpkeKemType};

const CONFIG: HpkeConfig = HpkeConfig(
    HpkeKemType::DhKem25519,
    HpkeKdfType::HkdfSha256,
    HpkeAeadType::AesGcm128,
);
const ENC: usize = 32;

/// Seals `plain` to the X25519 key `public`.
pub fn seal(public: &[u8; 32], info: &[u8], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, Error> {
    let HpkeCiphertext {
        kem_output,
        ciphertext,
    } = RustCrypto::default()
        .hpke_seal(CONFIG, public, info, aad, plain)
        .map_err(|_| Error::Envelope)?;
    let enc = kem_output.as_slice();
    if enc.len() != ENC {
        return Err(Error::Envelope);
    }
    Ok([enc, ciphertext.as_slice()].concat())
}

/// Opens what `seal` made for the X25519 secret key `secret`.
pub fn open(secret: &[u8; 32], info: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    if sealed.len() < ENC + 16 {
        return Err(Error::Decrypt);
    }
    let (enc, ct) = sealed.split_at(ENC);
    let input = HpkeCiphertext {
        kem_output: enc.to_vec().into(),
        ciphertext: ct.to_vec().into(),
    };
    RustCrypto::default()
        .hpke_open(CONFIG, &input, secret, info, aad)
        .map_err(|_| Error::Decrypt)
}

/// The info an approval bundle is sealed under: `lp("rchat approve v2") || lp(username) ||
/// lp(device_id) || lp(signature_pub)`, the device's signature key with its suite id.
pub fn approve_info(
    username: &str,
    device_id: &str,
    signature_pub: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat approve v2")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, device_id.as_bytes())?;
    lp(&mut out, signature_pub)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::unhex;

    fn key(h: &str) -> [u8; 32] {
        unhex(h).and_then(|b| b.try_into().ok()).expect("32 bytes")
    }

    #[test]
    fn opens_the_rfc_base_mode_vector() {
        let sk = key("4612c550263fc8ad58375df3f557aac531d26850903e55a9f23f21d8534e8ac8");
        let info = unhex("4f6465206f6e2061204772656369616e2055726e").expect("info");
        let aad = unhex("436f756e742d30").expect("aad");
        let sealed = unhex(concat!(
            "37fda3567bdbd628e88668c3c8d7e97d1d1253b6d4ea6d44c150f741f1bf4431",
            "f938558b5d72f1a23810b4be2ab4f84331acc02fc97babc53a52ae8218a355a96d8770ac83d07bea87e13c512a"
        ))
        .expect("sealed");
        let plain = open(&sk, &info, &aad, &sealed).expect("opens");
        assert_eq!(plain, b"Beauty is truth, truth beauty");
    }

    #[test]
    fn seals_to_a_key_and_opens_only_with_its_info() {
        let pair = RustCrypto::default()
            .derive_hpke_keypair(CONFIG, &[7; 32])
            .expect("pair");
        let sk: [u8; 32] = pair.private.as_ref().try_into().expect("32 bytes");
        let pk: [u8; 32] = pair.public.as_slice().try_into().expect("32 bytes");
        let info = approve_info("alice", &"ab".repeat(16), &[1; 32]).expect("info");
        let sealed = seal(&pk, &info, b"", b"bundle").expect("seals");
        assert_eq!(open(&sk, &info, b"", &sealed).expect("opens"), b"bundle");
        let other = approve_info("bob", &"ab".repeat(16), &[1; 32]).expect("info");
        assert_eq!(open(&sk, &other, b"", &sealed), Err(Error::Decrypt));
        assert_eq!(open(&[8; 32], &info, b"", &sealed), Err(Error::Decrypt));
        assert_eq!(open(&sk, &info, b"", &sealed[..40]), Err(Error::Decrypt));
    }
}
