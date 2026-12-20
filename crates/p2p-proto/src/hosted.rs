//! Short-lived instance grants for a hosted attachment. Hosters learn
//! only the key for their current tab and check grants before serving.
use crate::bytes::{b64u, bytes_of, from_b64u};
use rchat_crypto::hash::{Hash, hmac, verify_hmac_sha256};
use serde::{Deserialize, Serialize};

pub const TOKEN_TTL: i64 = 120;
pub const TOKEN_MAX: usize = 2048;
const PEER_ID_MAX: usize = 64;

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    hmac(Hash::Sha256, key, parts)
        .try_into()
        .expect("SHA-256 tag")
}

// A PeerJS id as this app makes them: letters, digits, `-` and `_`.
pub fn valid_peer_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= PEER_ID_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn host_key(secret: &str, hoster: &str, peer_id: &str) -> [u8; 32] {
    mac(
        secret.as_bytes(),
        &[
            b"rchat-p2p-host\0",
            hoster.as_bytes(),
            b"\0",
            peer_id.as_bytes(),
        ],
    )
}

// What a token allows: `requester`, connecting from `requester_peer`, may fetch the file `p2p_id`
// of message `message_id` from `hoster` at `hoster_peer`, until `exp` (unix seconds).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Grant {
    pub v: u8,
    #[serde(rename = "m")]
    pub message_id: i64,
    #[serde(rename = "f")]
    pub p2p_id: String,
    #[serde(rename = "r")]
    pub requester: String,
    #[serde(rename = "h")]
    pub hoster: String,
    #[serde(rename = "hp")]
    pub hoster_peer: String,
    #[serde(rename = "rp")]
    pub requester_peer: String,
    pub exp: i64,
}

// `payload.signature`, both base64url: the payload is the grant as JSON, the signature is
// HMAC-SHA256 over the payload text with the hoster's key.
pub fn issue(secret: &str, grant: &Grant) -> String {
    let key = host_key(secret, &grant.hoster, &grant.hoster_peer);
    let payload = b64u(&serde_json::to_vec(grant).expect("grant serializes"));
    let sig = mac(&key, &[payload.as_bytes()]);
    format!("{payload}.{}", b64u(&sig))
}

/// Check the signature, version and expiry against the instance clock.
pub fn verify(key: &[u8; 32], token: &str, now: i64) -> Option<Grant> {
    if token.len() > TOKEN_MAX {
        return None;
    }
    let (payload, sig) = token.split_once('.')?;
    let sig = bytes_of::<32>(sig)?;
    if !verify_hmac_sha256(key, payload.as_bytes(), &sig) {
        return None;
    }
    let grant: Grant = serde_json::from_slice(&from_b64u(payload)?).ok()?;
    (grant.v == 1 && grant.exp > now).then_some(grant)
}
