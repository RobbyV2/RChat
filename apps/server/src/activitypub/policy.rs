//! ActivityPub is independently enabled. Its peers need not speak RChat or
//! issue Hello, but instance blocks and listed-only policy still apply.
use super::*;
use crate::api::{
    Settings, SettingsExt,
    access::{Caller, Proof, resolve_user},
};
use futures_util::TryStreamExt;
use rchat_fed::{
    call::{Origin, Ports},
    health::{Dir, Gate, Host},
    levels::Service,
    registry,
};

#[cfg(test)]
mod tests;

/// Authorities are database keys. Never accept a URL, normalize an
/// ambiguous spelling, or discard a non-default port when checking rules.
/// DNS resolution and address pinning belong to the transport on each hop.
fn authority(host: &str) -> Option<Url> {
    if host.len() > 259 || !host.is_ascii() {
        return None;
    }
    let origin = Origin::accept(&format!("https://{host}"), &Ports::Any).ok()?;
    let url = Url::parse(origin.as_str()).ok()?;
    let domain = url.domain()?;
    if !domain.contains('.')
        || domain == "home.arpa"
        || [".localhost", ".local", ".internal", ".home.arpa", ".onion"]
            .iter()
            .any(|suffix| domain.ends_with(suffix))
        || url.origin().ascii_serialization() != origin.as_str()
    {
        return None;
    }
    Some(url)
}

fn public_origin(state: &AppState) -> bool {
    origin(state).is_ok_and(|base| base.strip_prefix("https://").and_then(authority).is_some())
}

fn remote(state: &AppState, host: &str) -> bool {
    let Some(url) = authority(host) else {
        return false;
    };
    let instance = &state.instance;
    let same = |other: &Url| {
        other.host_str() == url.host_str()
            && other.port_or_known_default() == url.port_or_known_default()
    };
    if [
        instance.public_url.as_ref(),
        instance.api_url.as_ref(),
        instance.ws_url.as_ref(),
        instance.peerjs_url.as_ref(),
    ]
    .into_iter()
    .flatten()
    .any(same)
        || instance
            .allowed_hosts
            .iter()
            .any(|known| Some(known.name.as_str()) == url.host_str())
        || instance.domains.serves(&url)
    {
        return false;
    }
    instance
        .verifier
        .accept(&url.origin().ascii_serialization())
        .is_ok()
}

pub(super) async fn enabled(state: &AppState) -> Result<bool, ApiError> {
    Ok(public_origin(state) && social_policy::site(state).await?.activitypub)
}

/// Check a local author's permission to expose a public actor. Each post
/// still needs its own current publication grant at delivery and read time.
/// Retraction and local cleanup are intentionally independent of this gate.
pub(super) async fn actor_allowed(state: &AppState, username: &str) -> Result<bool, ApiError> {
    if !api::names::could_be_username(username)
        || matches!(username, "." | "..")
        || username.contains(['/', '\\', '@', '\0'])
        || username.trim() != username
        || username.chars().any(api::names::hidden_char)
        || !public_origin(state)
    {
        return Ok(false);
    }
    // The anonymous resolver reads cached site controls and the read pool.
    // A published actor must lose visibility immediately after a change.
    // Bypass the stale-on-error fallback and pin this lookup to the writer.
    let controls = Settings::read_rows(&db::instance::controls(&state.db).await?);
    if !(controls.activitypub
        && controls.profile_posts
        && controls.guest_posts
        && controls.public_posts
        && controls.guests_enabled)
    {
        return Ok(false);
    }
    Settings::keep(&state.db, controls);
    if api::allowed(api::require_guest_ok(&state.db, None).await)?.is_none() {
        return Ok(false);
    }
    let primary = state.clone().with_reader(state.db.clone());
    let caller = Caller {
        user: None,
        proof: &Proof::none(),
        server: None,
        badge: None,
    };
    let Some(profile) = api::allowed(resolve_user(&primary, &caller, username).await)? else {
        return Ok(false);
    };
    let author = profile.user();
    if author.username != username || author.uid <= 0 || author.suspended_at.is_some() {
        return Ok(false);
    }
    // Load by both immutable UID and username. A replacement account must
    // never inherit the preceding author's consent or visibility.
    let Some(policy) = api::allowed(social_policy::load(&primary, Some(author)).await)? else {
        return Ok(false);
    };
    Ok(policy.profile_posts
        && policy.guest_posts
        && policy.public_posts
        && policy.activitypub
        && policy.activitypub_publish)
}

fn permits(host: &Host, dir: Dir, now: i64) -> bool {
    // Use the same directional block and administrative halt semantics
    // as federation. No native service negotiation is required for AP.
    registry::sibling_gate(Gate::Go, [host], Service::Core, dir, now).go()
}

pub(super) async fn host_allowed(
    state: &AppState,
    host: &str,
    incoming: bool,
) -> Result<bool, ApiError> {
    if !remote(state, host) || !enabled(state).await? {
        return Ok(false);
    }
    let dir = if incoming { Dir::In } else { Dir::Out };
    let now = state.clock.unix();
    let mut conn = state.db.acquire().await?;
    let listed = db::setting_on(&mut *conn, "fed_allowlist").await?;
    let Some(raw) = sqlx::query_scalar::<_, String>("SELECT record FROM fed_hosts WHERE host=$1")
        .bind(host)
        .fetch_optional(&mut *conn)
        .await?
    else {
        return Ok(!listed);
    };
    let (record, allowed) = crate::fed::activitypub_record(host, &raw)?;
    if (listed && !allowed) || !permits(&record, dir, now) {
        return Ok(false);
    }
    if record.keys.is_empty() {
        return Ok(true);
    }
    // Only established signing-key proofs associate two authorities.
    // Public instance ids and merely advertised keys establish no link.
    let mut siblings = sqlx::query_as::<_, (String, String)>(
        "SELECT host, record FROM fed_hosts WHERE host IN (
            SELECT other.host FROM fed_call_proofs AS own
            JOIN fed_call_proofs AS other ON own.kid=other.kid
            WHERE own.host=$1 AND other.host<>$1)",
    )
    .bind(host)
    .fetch(&mut *conn);
    while let Some((name, raw)) = siblings.try_next().await? {
        let (sibling, _) = crate::fed::activitypub_record(&name, &raw)?;
        if registry::are_siblings(&record, &sibling) && !permits(&sibling, dir, now) {
            return Ok(false);
        }
    }
    Ok(true)
}
