//! HTTP signatures for actor fetches and inbox deliveries. Only the local
//! actor's public PEM and signed headers cross this module's boundary.
use super::*;
use aws_lc_rs::{
    rand::SystemRandom,
    rsa::KeyPair as RsaKeyPair,
    signature::{RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256, UnparsedPublicKey},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::time::{Duration, UNIX_EPOCH};

mod headers;
mod keys;
#[cfg(test)]
mod tests;
pub(crate) use keys::reseal;

pub(super) fn validate_key(pem: &str) -> Result<(), ApiError> {
    keys::parse(pem).map(|_| ())
}

pub(super) async fn public_key(state: &AppState, username: &str) -> Result<String, ApiError> {
    let uid = account(state, username).await?;
    let public = keys::obtain(&state.db, username, uid).await?;
    // First-use key generation can race an opt-out or account replacement.
    if account(state, username).await? != uid {
        return Err(not_found());
    }
    keys::pem(&keys::parse(&public)?)
}

pub(super) async fn sign(
    state: &AppState,
    username: &str,
    method: &Method,
    url: &Url,
    body: &[u8],
) -> Result<HeaderMap, ApiError> {
    let uid = account(state, username).await?;
    keys::obtain(&state.db, username, uid).await?;
    let key = keys::existing(&state.db, username, uid).await?;
    if account(state, username).await? != uid {
        return Err(not_found());
    }
    let id = format!("{}#main-key", actor(&origin(state)?, username));
    signed(&key, &id, method, url, body, state.clock.unix())
}

/// A local opt-out must not prevent a queued retraction. The queue supplies
/// the original UID. Never issue a new credential or sign a new publication
/// through this path, even when a handle has been re-registered.
pub(super) async fn withdraw(
    state: &AppState,
    username: &str,
    uid: i64,
    method: &Method,
    url: &Url,
    body: &[u8],
) -> Result<HeaderMap, ApiError> {
    if uid <= 0 || method != Method::POST || !headers::https(url) || url.fragment().is_some() {
        return Err(invalid());
    }
    let base = origin(state)?;
    let local = actor(&base, username);
    withdrawal(body, &base, &local)?;
    if !policy::host_allowed(state, url.authority(), false).await? {
        return Err(not_found());
    }
    let key = keys::existing(&state.db, username, uid).await?;
    signed(
        &key,
        &format!("{local}#main-key"),
        method,
        url,
        body,
        state.clock.unix(),
    )
}

fn withdrawal(body: &[u8], base: &str, local: &str) -> Result<(), ApiError> {
    // Typed fields also reject duplicate activity types or actors.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Retraction {
        id: String,
        actor: String,
        #[serde(rename = "type")]
        kind: String,
        object: Value,
        #[serde(rename = "@context")]
        _context: Option<String>,
        #[serde(rename = "to")]
        _to: Option<Vec<String>>,
        #[serde(rename = "cc")]
        _cc: Option<Vec<String>>,
        #[serde(rename = "published")]
        _published: Option<String>,
    }
    let activity: Retraction = serde_json::from_slice(body).map_err(|_| invalid())?;
    let prefix = format!("{local}/activities/");
    let own_activity = |id: &str| {
        id.strip_prefix(&prefix).is_some_and(|token| {
            !token.is_empty()
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    };
    if activity.actor != local || !own_activity(&activity.id) {
        return Err(invalid());
    }
    let target = &activity.object;
    let id = target
        .as_str()
        .or_else(|| target["id"].as_str())
        .ok_or_else(invalid)?;
    if id == activity.id || target.get("content").is_some() || target.get("attachment").is_some() {
        return Err(invalid());
    }
    let allowed = match activity.kind.as_str() {
        "Undo" => {
            own_activity(id)
                && (target.is_string()
                    || (target["actor"] == local
                        && matches!(
                            target["type"].as_str(),
                            Some("Follow" | "Like" | "Announce")
                        )))
        }
        "Delete" => {
            let post = id
                .strip_prefix(&format!("{base}/ap/posts/"))
                .and_then(|part| part.parse::<i64>().ok())
                .is_some_and(|n| n > 0 && id == object(base, n));
            (post || own_activity(id))
                && (target.is_string()
                    || (target["type"] == "Tombstone"
                        && (target["formerType"].is_null() || target["formerType"] == "Note")
                        && (target["attributedTo"].is_null() || target["attributedTo"] == local)))
        }
        _ => false,
    };
    allowed.then_some(()).ok_or_else(invalid)
}

fn signed(
    key: &RsaKeyPair,
    id: &str,
    method: &Method,
    url: &Url,
    body: &[u8],
    now: i64,
) -> Result<HeaderMap, ApiError> {
    if !headers::https(url)
        || url.fragment().is_some()
        || id.contains(['"', '\\'])
        || !(0..=253_402_300_799).contains(&now)
    {
        return Err(invalid());
    }
    let uri = url.as_str().parse::<Uri>().map_err(|_| invalid())?;
    let mut headers = HeaderMap::new();
    headers.insert("host", url.authority().parse().map_err(|_| invalid())?);
    let date = UNIX_EPOCH + Duration::from_secs(now.try_into().map_err(|_| invalid())?);
    headers.insert(
        "date",
        httpdate::fmt_http_date(date)
            .parse()
            .map_err(ApiError::internal)?,
    );
    let fields = if method == Method::POST {
        let digest = format!("SHA-256={}", headers::digest(body));
        headers.insert("digest", digest.parse().map_err(ApiError::internal)?);
        headers::POST
    } else if method == Method::GET && body.is_empty() {
        headers::GET
    } else {
        return Err(invalid());
    };
    let base = headers::base(method, &uri, &headers, fields)?;
    let mut signature = vec![0; key.public_modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        base.as_bytes(),
        &mut signature,
    )
    .map_err(ApiError::internal)?;
    let value = format!(
        r#"keyId="{id}",algorithm="rsa-sha256",headers="{fields}",signature="{}""#,
        STANDARD.encode(signature),
    );
    headers.insert("signature", value.parse().map_err(|_| invalid())?);
    Ok(headers)
}

/// Untrusted until verify succeeds. Resolve the activity's claimed actor,
/// never a fetch target taken from this header.
pub(super) fn key_id(headers: &HeaderMap) -> Result<String, ApiError> {
    Ok(headers::parse(headers)?.id.to_owned())
}

/// The inbox checks the local destination and passes the original request
/// URI (including its raw query), raw body and independently resolved actor.
pub(super) fn verify(
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
    actor: &RemoteActor,
    now: i64,
) -> Result<(), ApiError> {
    let signature = headers::parse(headers)?;
    let (owner, fragment) = signature.id.split_once('#').ok_or_else(invalid)?;
    if signature.id != actor.key_id
        || owner != actor.id
        || fragment.is_empty()
        || Url::parse(owner).map_err(|_| invalid())?.authority() != actor.host
    {
        return Err(invalid());
    }
    headers::check(method, headers, signature.fields, body, now)?;
    let base = headers::base(method, uri, headers, signature.fields)?;
    let public = keys::parse(&actor.public_key)?;
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, public.as_ref())
        .verify(base.as_bytes(), &signature.bytes)
        .map_err(|_| invalid())
}
