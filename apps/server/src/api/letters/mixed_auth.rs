//! Require the badge, device certificate and signed Letter to name the same identity.
//! A remote badge can only use keys already accepted for the delivering instance.
use crate::{
    api::ApiError,
    db::letters::content_id,
    identity::{self, BINDING_AUD, BINDING_SKEW_SECS, BINDING_TTL_SECS, BindingClaims},
    instance::origin_url,
    state::AppState,
};
use rchat_fed::{keys::KeySet, pb};
use rchat_p2p_proto::{bytes::from_b64u, keys};
use serde::Deserialize;

const TAG: &[u8] = b"rchat-letter-p2p-sig1\0";

fn invalid() -> ApiError {
    ApiError::invalid(
        "The Letter signature or account badge is invalid or expired.",
        "binding",
    )
}

fn check(state: &AppState, claims: &BindingClaims, now: i64) -> Result<(), ApiError> {
    let (name, host) = identity::split_qualified(&claims.sub).ok_or_else(invalid)?;
    if claims.aud != BINDING_AUD
        || claims.iat > now.saturating_add(BINDING_SKEW_SECS as i64)
        || claims.exp <= now
        || claims.exp <= claims.iat
        || claims.exp.saturating_sub(claims.iat) > BINDING_TTL_SECS
        || name.is_empty()
        || name.contains('@')
        || host != state.instance.host(&claims.iss)
        || identity::p2p_key(&claims.ik).is_none()
    {
        return Err(invalid());
    }
    Ok(())
}

/// Verify the carrier's badge even when the author is a hosted account.
pub(super) fn badge(state: &AppState, username: &str, token: &str) -> Result<String, ApiError> {
    let claims: BindingClaims = state.instance.keys.signed(token).ok_or_else(invalid)?;
    let issuer =
        origin_url(&claims.iss, "badge issuer", &["https", "http"]).map_err(|_| invalid())?;
    if !state.instance.serves(&issuer)
        || (state.instance.pinned()
            && state.instance.origin(None, &axum::http::HeaderMap::new()) != claims.iss)
        || claims.sub != format!("{username}@{}", state.instance.host(&claims.iss))
    {
        return Err(invalid());
    }
    check(state, &claims, state.clock.unix())?;
    Ok(claims.ik)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Certificates {
    cert: serde_json::Value,
    up: String,
    hcert: serde_json::Value,
}

/// The same certified signing key must verify each snapshot of this exact root.
pub(crate) fn device_key(ik: &str, object: &pb::LetterObject) -> Result<Vec<u8>, ApiError> {
    let core = pb::decode::<pb::LetterCore>(&object.core, 200_000).map_err(|_| invalid())?;
    if object.id != content_id(&object.core)
        || core.author != format!("p2p:{ik}")
        || !core.uid.is_empty()
        || object.certs.len() > 30_000
    {
        return Err(invalid());
    }
    let proof: Certificates = serde_json::from_slice(&object.certs).map_err(|_| invalid())?;
    if !keys::verify_cert(&proof.cert, Some(ik)) {
        return Err(invalid());
    }
    let dk = proof.cert["dk"].as_str().ok_or_else(invalid)?;
    let up = from_b64u(&proof.up).ok_or_else(invalid)?;
    let hybrid = keys::verify_hybrid(ik, dk, &up, &proof.hcert).ok_or_else(invalid)?;
    let message = [TAG, &object.core].concat();
    if !keys::verify_hybrid_sig(&hybrid.dkh, &message, &object.seal) {
        return Err(invalid());
    }
    Ok(hybrid.dkh)
}

pub(super) fn verify(
    state: &AppState,
    username: &str,
    object: &pb::LetterObject,
) -> Result<(), ApiError> {
    device_key(&badge(state, username, &object.binding)?, object).map(|_| ())
}

/// Return the subject of a verified badge to apply normal account delivery policy.
pub(crate) fn verify_remote(
    state: &AppState,
    origin: &str,
    keys: &KeySet,
    object: &pb::LetterObject,
) -> Result<String, ApiError> {
    verified_at(state, origin, keys, object, state.clock.unix())
}

/// Only for third-host ancestors. A badge may have expired since its holder signed
/// an earlier message. New deliveries always use the receiver's current clock.
pub(crate) fn verify_past(
    state: &AppState,
    origin: &str,
    keys: &KeySet,
    object: &pb::LetterObject,
) -> Result<String, ApiError> {
    let core = pb::decode::<pb::LetterCore>(&object.core, 200_000).map_err(|_| invalid())?;
    if core.ts <= 0 || core.ts > state.clock.unix().saturating_add(BINDING_SKEW_SECS as i64) {
        return Err(invalid());
    }
    verified_at(state, origin, keys, object, core.ts)
}

fn verified_at(
    state: &AppState,
    origin: &str,
    keys: &KeySet,
    object: &pb::LetterObject,
    at: i64,
) -> Result<String, ApiError> {
    let claims = identity::peer_binding(&object.binding, keys).ok_or_else(invalid)?;
    if claims.iss != origin {
        return Err(invalid());
    }
    check(state, &claims, at)?;
    device_key(&claims.ik, object)?;
    Ok(claims.sub)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };
    use prost::Message;
    use rchat_p2p_proto::bytes::b64u;
    use serde_json::json;

    #[tokio::test]
    async fn carrier_and_device_must_match_the_badge_and_issuer() {
        let issuer = "https://writer.example";
        let (state, path) = temp_state("letter_mixed_badge").await;
        let state = state.with_instance(Instance::ephemeral_at(issuer));
        let now = state.clock.unix();
        let identity = keys::KeyPair::from_seed([13; 32]);
        let device = keys::KeyPair::from_seed([19; 32]);
        let mut claims = BindingClaims {
            iss: issuer.into(),
            sub: "alice@writer.example".into(),
            aud: BINDING_AUD.into(),
            ik: identity.id(),
            iat: now - 1,
            exp: now + 300,
            head: None,
        };
        let core = pb::LetterCore {
            v: 1,
            kind: pb::LetterKind::Message as i32,
            ts: now - 1,
            author: format!("p2p:{}", identity.id()),
            body: "Hello".into(),
            ..Default::default()
        }
        .encode_to_vec();
        let certs = serde_json::to_vec(&json!({
            "cert": keys::sign_cert(&identity, &device.pk, now, "test").unwrap(),
            "up": b64u(&keys::upgrade_statement(&identity.sk)),
            "hcert": keys::sign_hcert(&identity, &device),
        }))
        .unwrap();
        let mut wire = pb::LetterObject {
            id: content_id(&core),
            seal: keys::hybrid_sign(&device.sk, &[TAG, &core].concat()),
            core,
            certs,
            binding: state.instance.keys.sign(&claims).unwrap(),
        };
        let key = state.instance.keys.active();
        let trusted = KeySet::from([(
            key.kid.clone(),
            key.federation_signing_key().verifying_key().clone(),
        )]);
        assert!(verify(&state, "alice", &wire).is_ok());
        assert!(verify(&state, "bob", &wire).is_err());
        assert_eq!(
            verify_remote(&state, issuer, &trusted, &wire).unwrap(),
            claims.sub
        );
        assert!(verify_remote(&state, issuer, &KeySet::new(), &wire).is_err());
        assert!(verify_remote(&state, "https://other.example", &trusted, &wire).is_err());
        wire.seal[1] ^= 1;
        assert!(verify(&state, "alice", &wire).is_err());
        wire.seal[1] ^= 1;
        claims.ik = device.id();
        wire.binding = state.instance.keys.sign(&claims).unwrap();
        assert!(verify(&state, "alice", &wire).is_err());
        claims.ik = identity.id();
        claims.exp = now;
        wire.binding = state.instance.keys.sign(&claims).unwrap();
        assert!(verify(&state, "alice", &wire).is_err());
        assert!(verify_remote(&state, issuer, &trusted, &wire).is_err());
        assert_eq!(
            verify_past(&state, issuer, &trusted, &wire).unwrap(),
            claims.sub
        );
        wire.seal[1] ^= 1;
        assert!(verify_past(&state, issuer, &trusted, &wire).is_err());
        done(state, path).await;
    }
}
