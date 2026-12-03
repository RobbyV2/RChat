//! This crate against other implementations of what it writes.

use hpke_rs::{Hpke, HpkePrivateKey, HpkePublicKey, Mode};
use hpke_rs_crypto::types::{AeadAlgorithm, KdfAlgorithm, KemAlgorithm};
use hpke_rs_rust_crypto::HpkeRustCrypto;
use rchat_crypto::kem::DecapsulationKey;
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};
use rchat_crypto::{Suite, hpke};

const ENC: usize = 1120;

fn reference() -> Hpke<HpkeRustCrypto> {
    Hpke::new(
        Mode::Base,
        KemAlgorithm::XWingDraft06,
        KdfAlgorithm::HkdfSha512,
        AeadAlgorithm::Aes256Gcm,
    )
}

#[test]
fn sealing_is_rfc_9180_base_mode_as_another_implementation_reads_it() {
    for (n, info, aad, plain) in [
        (1u8, b"".as_slice(), b"".as_slice(), b"".as_slice()),
        (2, b"info", b"aad", b"a short message"),
        (3, &[7u8; 300], &[8u8; 70], &[9u8; 5000]),
    ] {
        let seed = [n; 32];
        let key = DecapsulationKey::from_seed(Suite::H1, &seed);
        let sealed = hpke::seal(key.encapsulation_key(), info, aad, plain).expect("seals");
        let opened = reference()
            .open(
                &sealed[1..1 + ENC],
                &HpkePrivateKey::new(seed.to_vec()),
                info,
                aad,
                &sealed[1 + ENC..],
                None,
                None,
                None,
            )
            .expect("the reference opens it");
        assert_eq!(opened, plain);

        let (enc, body) = reference()
            .seal(
                &HpkePublicKey::new(key.encapsulation_key().raw()),
                info,
                aad,
                plain,
                None,
                None,
                None,
            )
            .expect("the reference seals");
        let theirs = [&[Suite::H1.id()][..], &enc, &body].concat();
        assert_eq!(hpke::open(&key, info, aad, &theirs).expect("opens"), plain);
    }
}

#[test]
fn a_classical_signature_is_one_ed25519_dalek_makes_and_takes() {
    use ed25519_dalek::Signer as _;
    for n in 0..16u8 {
        let seed = [n; 32];
        let msg = vec![n; usize::from(n) * 9];
        let theirs = ed25519_dalek::SigningKey::from_bytes(&seed);
        let ours = SigningKey::from_seed(Suite::C1, &seed);
        assert_eq!(
            ours.verifying_key().raw(),
            theirs.verifying_key().to_bytes()
        );
        let sig = ours.sign(&msg);
        assert_eq!(sig.raw(), theirs.sign(&msg).to_bytes());
        let read = ed25519_dalek::Signature::from_slice(sig.raw()).expect("64 bytes");
        assert!(theirs.verifying_key().verify_strict(&msg, &read).is_ok());
    }
}

#[test]
fn each_half_of_a_hybrid_signature_is_its_algorithm_over_the_framed_message() {
    let seed = [5u8; 32];
    let msg = b"both halves";
    let key = SigningKey::from_seed(Suite::H1, &seed);
    let public = key.verifying_key().raw();
    let sig = key.sign(msg);
    let framed = [b"rchat-h1-sig\0".as_slice(), msg].concat();

    let ed = ed25519_dalek::VerifyingKey::from_bytes(&public[..32].try_into().expect("32 bytes"))
        .expect("a key");
    let ed_sig = ed25519_dalek::Signature::from_slice(&sig.raw()[..64]).expect("64 bytes");
    assert!(ed.verify_strict(&framed, &ed_sig).is_ok());
    assert!(ed.verify_strict(msg, &ed_sig).is_err());

    let ml = ml_dsa::VerifyingKey::<ml_dsa::MlDsa65>::decode(
        &public[32..].try_into().expect("an ML-DSA-65 key"),
    );
    let ml_sig = ml_dsa::Signature::<ml_dsa::MlDsa65>::decode(
        &sig.raw()[64..].try_into().expect("an ML-DSA-65 signature"),
    )
    .expect("decodes");
    assert!(ml.verify_with_context(&framed, &[], &ml_sig));
    assert!(!ml.verify_with_context(msg, &[], &ml_sig));

    // The classical half is not a classical signature of the message.
    let classical = VerifyingKey::from_raw(Suite::C1, &public[..32]).expect("a key");
    let half = Signature::from_raw(Suite::C1, &sig.raw()[..64]).expect("64 bytes");
    assert!(classical.verify(msg, &half).is_err());
    assert!(classical.verify_cofactored(msg, &half).is_err());
}
