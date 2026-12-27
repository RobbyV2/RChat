//! First-party OIDC on configured site origins. Authorization comes from the
//! writer, never a discovery response or an origin supplied by the browser.
mod admin;
mod binding;
mod catalog;
#[cfg(test)]
mod tests;

pub(crate) use admin::{__path_admin_domain_sso, admin_domain_sso};
pub(crate) use binding::{Binding, pending_key};
pub(crate) use catalog::{export, setting, validate, validate_value};

use catalog::{Catalog, Entry};
use sqlx::AnyConnection;
use url::Url;

use crate::api::{ApiError, access::not_found};
use crate::sso::{
    AuthInfo,
    config::ProviderConfig,
    flow::{self, Return},
};
use crate::state::AppState;

impl Catalog {
    fn request(&self, state: &AppState) -> Result<Option<&Entry>, ApiError> {
        let binding = Binding::current().ok_or_else(not_found)?;
        if self.rows.is_empty() && binding.domain.is_none() {
            // Standalone instances with no site-domain records.
            return Ok(None);
        }
        let primary = self.primary().ok_or_else(not_found)?;
        let public = state.instance.public_url.as_ref().ok_or_else(not_found)?;
        if super::Address::from_url(public).as_ref() != Some(&primary.addr) {
            return Err(not_found());
        }
        let Some(id) = binding.domain else {
            return (self.rows.len() == 1)
                .then_some(Some(primary))
                .ok_or_else(not_found);
        };
        let entry = self
            .rows
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(not_found)?;
        let matches = if entry.primary {
            binding.origin.as_deref() == Some(public.origin().ascii_serialization().as_str())
        } else {
            entry.trusted
                && public.scheme() == "https"
                && state.instance.api_url.is_none()
                && state.instance.ws_url.is_none()
                && state.instance.peerjs_url.is_none()
                && binding.origin.as_deref() == Some(entry.addr.origin().as_str())
        };
        if !matches
            || entry.primary == binding.alias()
            || binding.site.as_deref() != Some(public.origin().ascii_serialization().as_str())
        {
            return Err(not_found());
        }
        Ok(Some(entry))
    }

    fn authorize(&self, state: &AppState, id: &str, logout: bool) -> Result<(), ApiError> {
        let provider = state.sso.provider(id).ok_or_else(not_found)?;
        if let Some(entry) = self.request(state)? {
            // One registered logout endpoint on the primary serves every
            // provider. JWT verification still precedes any session change.
            if !(logout && entry.primary || self.offered(entry, &provider.config)) {
                return Err(not_found());
            }
        }
        Ok(())
    }
}

pub(crate) async fn discovery(state: &AppState, auth: &mut AuthInfo) {
    if auth.providers.is_empty() {
        return;
    }
    let catalog = match state.db.acquire().await {
        Ok(mut conn) => Catalog::read(&mut conn, state.clock.unix()).await.ok(),
        Err(_) => None,
    };
    auth.providers.retain(|provider| {
        catalog
            .as_ref()
            .is_some_and(|c| c.authorize(state, &provider.id, false).is_ok())
    });
    if auth.providers.is_empty() {
        auth.confirm_login = None;
    }
    if auth.providers.is_empty() || super::alias() {
        auth.client_return = None;
    }
}

/// The only URLs a flow may return to. A legacy split web/API deployment
/// stays on its pinned primary. Alias operation always requires one origin.
pub(crate) fn public(state: &AppState) -> Option<Url> {
    let binding = Binding::current()?;
    if binding.alias() {
        Url::parse(binding.origin.as_deref()?)
            .ok()
            .filter(|url| url.scheme() == "https")
    } else {
        state.instance.public_url.clone()
    }
}

pub(crate) fn callback(state: &AppState, provider: &ProviderConfig) -> Option<String> {
    let public = public(state)?;
    let api = if super::alias() {
        format!("{}/api", public.origin().ascii_serialization())
    } else {
        state.instance.api_url.as_ref().map_or_else(
            || format!("{}/api", public.as_str().trim_end_matches('/')),
            |url| url.as_str().trim_end_matches('/').to_owned(),
        )
    };
    Some(format!("{api}/auth/oidc/{}/callback", provider.id))
}

pub(crate) fn allowed_return(ret: &Return) -> bool {
    !super::alias() || matches!(ret, Return::Web | Return::App)
}

/// Provider metadata may carry fixed parameters. It cannot pre-populate
/// fields chosen by the relying party for this authorization request.
pub(crate) fn authorization_endpoint(endpoint: &Url) -> bool {
    !super::alias()
        || (endpoint.scheme() == "https"
            && !endpoint.query_pairs().any(|(key, _)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "redirect_uri"
                        | "client_id"
                        | "state"
                        | "nonce"
                        | "response_type"
                        | "code_challenge"
                        | "code_challenge_method"
                        | "response_mode"
                        | "request"
                        | "request_uri"
                )
            }))
}

pub(crate) async fn require(
    state: &AppState,
    provider: &str,
    logout: bool,
) -> Result<(), ApiError> {
    let mut conn = state.db.acquire().await?;
    Catalog::read(&mut conn, state.clock.unix())
        .await?
        .authorize(state, provider, logout)
}

pub(crate) async fn check_bound_on(
    conn: &mut AnyConnection,
    state: &AppState,
    provider: &str,
    binding: &Binding,
) -> Result<(), ApiError> {
    if !binding.matches() {
        return Err(flow::expired());
    }
    let current = Catalog::read(conn, state.clock.unix()).await?;
    current
        .authorize(state, provider, false)
        .map_err(|_| flow::expired())
}

/// Take the same lock as a domain edit or verification before taking user
/// locks. A final authorization check then holds through the session write.
pub(crate) async fn lock_selection(conn: &mut AnyConnection) -> sqlx::Result<()> {
    super::lock_config(conn).await
}

/// An initial assignment can still be replaced by a configured group rule.
/// The ordinary account creation helper already recorded this domain as home.
pub(crate) async fn assign_signup(
    conn: &mut AnyConnection,
    username: &str,
    profile: i64,
) -> Result<(), ApiError> {
    let selected = crate::api::access_profiles::assignable(conn, Some(profile))
        .await
        .map_err(|_| flow::expired())?;
    sqlx::query("UPDATE users SET profile_id=$1,profile_source='domain',policy_rev=policy_rev+1 WHERE username=$2")
        .bind(selected).bind(username).execute(conn).await?;
    Ok(())
}

pub(crate) async fn session_matches(conn: &mut AnyConnection, stored: &str) -> sqlx::Result<bool> {
    let Some(current) = Binding::current() else {
        return Ok(false);
    };
    let domain: Option<i64> =
        sqlx::query_scalar("SELECT domain_id FROM domain_sessions WHERE token=$1")
            .bind(stored)
            .fetch_optional(conn)
            .await?;
    Ok(domain == current.domain)
}

pub(crate) async fn logout_origin(state: &AppState, stored: &str) -> Option<Url> {
    if state.sso.config.providers.is_empty() {
        return None;
    }
    let mut conn = state.db.acquire().await.ok()?;
    let provider: String = sqlx::query_scalar(
        "SELECT sso_provider FROM tokens WHERE token=$1 AND sso_provider IS NOT NULL",
    )
    .bind(stored)
    .fetch_optional(&mut *conn)
    .await
    .ok()??;
    if !session_matches(&mut conn, stored).await.ok()? {
        return None;
    }
    Catalog::read(&mut conn, state.clock.unix())
        .await
        .ok()?
        .authorize(state, &provider, true)
        .ok()?;
    public(state)
}
