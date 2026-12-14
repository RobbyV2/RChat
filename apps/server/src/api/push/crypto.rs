//! VAPID signs for the relay's origin (RFC 8292). A new ECDH key and salt encrypt a single
//! padded aes128gcm record for the recipient's subscription (RFC 8291 and RFC 8188).

use aws_lc_rs::{
    aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
    agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral},
    rand::{SecureRandom, SystemRandom},
    signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hkdf::Hkdf;
use sha2::Sha256;
use url::Url;

pub(super) const MIN_RECORD: usize = 256;
pub(super) const MAX_RECORD: usize = 4096;
const HEADER: usize = 16 + 4 + 1 + 65;
const TAG: usize = 16;
pub(super) struct Keys {
    public: [u8; 65],
    auth: [u8; 16],
}

impl Keys {
    pub(super) fn parse(public: &str, auth: &str) -> Option<Self> {
        let public: [u8; 65] = B64.decode(public).ok()?.try_into().ok()?;
        let auth = B64.decode(auth).ok()?.try_into().ok()?;
        if public[0] != 4 {
            return None;
        }
        Some(Self { public, auth })
    }

    /// Registration also checks that the uncompressed point lies on the P-256 curve.
    pub(super) fn valid(&self) -> bool {
        EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new())
            .ok()
            .and_then(|key| {
                agree_ephemeral(
                    key,
                    UnparsedPublicKey::new(&ECDH_P256, &self.public),
                    (),
                    |_| Ok(()),
                )
                .ok()
            })
            .is_some()
    }
}

pub(super) struct Vapid(EcdsaKeyPair);

impl Vapid {
    pub(super) fn generate() -> Option<String> {
        let der =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .ok()?;
        Some(B64.encode(der.as_ref()))
    }

    pub(super) fn read(encoded: &str) -> Option<Self> {
        let der = zeroize::Zeroizing::new(B64.decode(encoded).ok()?);
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &der)
            .ok()
            .map(Self)
    }

    pub(super) fn public(&self) -> String {
        B64.encode(self.0.public_key().as_ref())
    }

    pub(super) fn authorization(
        &self,
        endpoint: &Url,
        subject: Option<&str>,
        now: i64,
    ) -> Option<crate::secret::Secret> {
        let mut claims = serde_json::json!({"aud": endpoint.origin().ascii_serialization(), "exp": now + 12 * 3600});
        if let Some(sub) = subject {
            claims["sub"] = serde_json::json!(sub);
        }
        let head = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let signed = format!("{head}.{}", B64.encode(serde_json::to_vec(&claims).ok()?));
        let signature = self.0.sign(&SystemRandom::new(), signed.as_bytes()).ok()?;
        Some(crate::secret::Secret::new(format!(
            "vapid t={signed}.{}, k={}",
            B64.encode(signature.as_ref()),
            self.public()
        )))
    }
}

fn record(
    keys: &Keys,
    shared: &[u8],
    server_public: &[u8],
    salt: [u8; 16],
    payload: &[u8],
    size: usize,
) -> Option<Vec<u8>> {
    if !(MIN_RECORD..=MAX_RECORD).contains(&size) || payload.len() + 1 + TAG + HEADER > size {
        return None;
    }
    let mut info = b"WebPush: info\0".to_vec();
    info.extend_from_slice(&keys.public);
    info.extend_from_slice(server_public);
    let mut ikm = zeroize::Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(&keys.auth), shared)
        .expand(&info, ikm.as_mut())
        .ok()?;
    let hkdf = Hkdf::<Sha256>::new(Some(&salt), ikm.as_ref());
    let mut cek = zeroize::Zeroizing::new([0u8; 16]);
    let mut nonce = [0u8; 12];
    hkdf.expand(b"Content-Encoding: aes128gcm\0", cek.as_mut())
        .ok()?;
    hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce).ok()?;
    let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, cek.as_ref()).ok()?);
    let mut data = payload.to_vec();
    data.push(2);
    data.resize(size - HEADER - TAG, 0);
    key.seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut data)
        .ok()?;
    let mut body = Vec::with_capacity(size);
    body.extend_from_slice(&salt);
    body.extend_from_slice(&(size as u32).to_be_bytes());
    body.push(65);
    body.extend_from_slice(server_public);
    body.extend_from_slice(&data);
    Some(body)
}

/// The most bytes of payload a record of `size` bytes carries.
pub(super) fn payload_limit(size: usize) -> usize {
    size.saturating_sub(HEADER + TAG + 1)
}

pub(super) fn encrypt(keys: &Keys, payload: &[u8], size: usize) -> Option<Vec<u8>> {
    let rng = SystemRandom::new();
    let mut salt = [0; 16];
    rng.fill(&mut salt).ok()?;
    let private = EphemeralPrivateKey::generate(&ECDH_P256, &rng).ok()?;
    let public = private.compute_public_key().ok()?;
    agree_ephemeral(
        private,
        UnparsedPublicKey::new(&ECDH_P256, &keys.public),
        (),
        |secret| Ok(record(keys, secret, public.as_ref(), salt, payload, size)),
    )
    .ok()?
}
