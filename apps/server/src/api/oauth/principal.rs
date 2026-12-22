//! Authority attached to the account for a single request. A token always gets
//! the intersection of its original permissions and the grant as it stands now.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};

use axum::body::{Body, to_bytes};
use axum::extract::{MatchedPath, Request};
use axum::http::Method;
use rchat_identity::codes::{SecretKind, TokenKind, secret_kind_of};
use rchat_identity::scopes::{self, Level};
use sqlx::Row;

mod pace;

use super::scope_map::{self, Use};
use crate::api::{
    ApiError, ResolvedCaller, auth_unavailable, bearer_token, two_factor, unauthorized,
};
use crate::db::{User, secret_key};
use crate::state::AppState;

#[derive(Clone, Default)]
pub enum Principal {
    #[default]
    Session,
    Grant(Arc<Grant>),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Grant {
    pub id: i64,
    pub expires_at: Option<i64>,
    /// Personal tokens have no application.
    pub application: Option<String>,
    pub scopes: BTreeSet<String>,
    pub(crate) encryption: Option<crate::e2ee::application::Access>,
    /// None means unconstrained. An explicit empty set means no server.
    pub servers: Option<BTreeSet<String>>,
    level: Level,
    register_apps: bool,
}

impl Grant {
    /// A subscribed device can join and leave approved chats. Each event
    /// is checked against the current selection and membership interval.
    pub(crate) fn same_authorization(&self, other: &Self) -> bool {
        let Self {
            id,
            expires_at,
            application,
            scopes,
            encryption,
            servers,
            level,
            register_apps,
        } = self;
        id == &other.id
            && expires_at == &other.expires_at
            && application == &other.application
            && scopes == &other.scopes
            && servers == &other.servers
            && level == &other.level
            && register_apps == &other.register_apps
            && encryption.as_ref().map(|a| a.device())
                == other.encryption.as_ref().map(|a| a.device())
    }
}

impl Principal {
    pub fn staff_allowed(&self) -> bool {
        match self {
            Self::Session => true,
            Self::Grant(grant) => grant.application.is_some() && grant.scopes.contains("admin"),
        }
    }

    pub fn grant(&self) -> Option<&Grant> {
        match self {
            Self::Session => None,
            Self::Grant(grant) => Some(grant),
        }
    }

    pub(crate) fn personal_registration(&self) -> Option<i64> {
        self.grant()
            .filter(|grant| grant.application.is_none() && grant.register_apps)
            .map(|grant| grant.id)
    }

    pub fn require(&self, id: &str, usage: Use) -> Result<(), ApiError> {
        let Some(grant) = self.grant() else {
            return Ok(());
        };
        match scope_map::required_for(id, usage) {
            scopes::Required::Never => Err(ApiError::insufficient_scope("never")),
            scopes::Required::Scopes(permissions) => {
                match permissions.iter().find(|s| !grant.scopes.contains(**s)) {
                    Some(missing) => Err(ApiError::insufficient_scope(missing)),
                    None => {
                        crate::api::grants::record::checked(grant.id, &permissions);
                        Ok(())
                    }
                }
            }
        }
    }
}

pub(crate) fn kind(token: &str) -> Option<SecretKind> {
    if !token.starts_with(SecretKind::Access.prefix())
        && !token.starts_with(SecretKind::Personal.prefix())
    {
        return None;
    }
    match secret_kind_of(token)? {
        TokenKind::Secret(k @ (SecretKind::Access | SecretKind::Personal)) => Some(k),
        _ => None,
    }
}

pub(crate) async fn resolve(
    state: &AppState,
    token: &str,
    kind: SecretKind,
) -> Result<Option<ResolvedCaller>, ApiError> {
    let (grant_kind, token_kind) = match kind {
        SecretKind::Access => ("application", "access"),
        SecretKind::Personal => ("personal", "personal"),
        _ => return Ok(None),
    };
    let now = state.clock.unix();
    let stored = secret_key(token);
    let (born, used) = state.limits.session_cutoffs(now);
    let row = sqlx::query(
        "SELECT u.*, t.created_at AS token_created, t.scopes AS token_scopes,
                t.expires_at AS token_expires, g.expires_at AS grant_expires,
                g.id AS grant_id, g.app_id, g.last_used_at AS grant_used_at, g.scopes AS grant_scopes, g.servers, g.level,
                CAST(CASE WHEN EXISTS(SELECT 1 FROM applications a WHERE a.id=g.app_id AND a.may_ask_admin=1)
                    AND (SELECT value FROM settings WHERE key='application_admin_scope')='1' THEN 1 ELSE 0 END AS BIGINT) AS admin_allowed,
                g.register_apps, tp.issued_at AS temp_issued_at, tp.expires_at AS temp_expires_at
         FROM grant_tokens t JOIN grants g ON g.id=t.grant_id JOIN users u ON u.uid=g.uid
         LEFT JOIN temp_passwords tp ON tp.username=u.username
         WHERE t.key=$1 AND g.kind=$2 AND t.kind=$3
           AND (g.kind <> 'application' OR (
                COALESCE((SELECT value FROM settings WHERE key='oauth_provider'), '1')='1'
                AND EXISTS(SELECT 1 FROM applications a WHERE a.id=g.app_id AND a.kind='oauth'
                           AND a.deleted_at IS NULL AND a.paused_at IS NULL
                           AND (a.source<>'cimd' OR EXISTS (SELECT 1 FROM settings WHERE key='application_metadata_documents' AND value='1')))))
           AND (g.kind <> 'personal' OR COALESCE((SELECT value FROM settings WHERE key='personal_tokens'), '1')='1')
           AND t.revoked_at IS NULL AND g.revoked_at IS NULL
           AND (t.expires_at IS NULL OR t.expires_at > $4)
           AND (t.sid IS NULL OR t.offline=1 OR EXISTS(
                SELECT 1 FROM grant_sessions gs JOIN tokens session_row ON COALESCE(session_row.session_id,session_row.token)=gs.token_id
                WHERE gs.sid=t.sid AND gs.grant_id=g.id AND gs.ended_at IS NULL AND session_row.username=u.username
                 AND session_row.created_at>=$5 AND (session_row.created_at>=$6 OR session_row.last_used_at>=$6)))
           AND (g.expires_at IS NULL OR g.expires_at > $4)
           AND u.suspended_at IS NULL AND u.password_hash <> '!purging'",
    )
    .bind(&stored)
    .bind(grant_kind)
    .bind(token_kind)
    .bind(now)
    .bind(born)
    .bind(used)
    .fetch_optional(&state.db)
    .await
    .map_err(auth_unavailable)?;
    let Some(row) = row else { return Ok(None) };
    let mut user = User::from_row(&row).map_err(auth_unavailable)?;
    let application: Option<String> = row.try_get("app_id").map_err(auth_unavailable)?;
    if (kind == SecretKind::Access) != application.is_some() {
        return Ok(None);
    }
    let token_scopes: String = row.try_get("token_scopes").map_err(auth_unavailable)?;
    let grant_scopes: String = row.try_get("grant_scopes").map_err(auth_unavailable)?;
    let issued: BTreeSet<_> = token_scopes.split_ascii_whitespace().collect();
    let mut scopes: BTreeSet<String> = grant_scopes
        .split_ascii_whitespace()
        .filter(|s| issued.contains(s) && scopes::scope_def(s).is_some())
        .map(str::to_owned)
        .collect();
    if application.is_none()
        || user.staff().is_none()
        || row
            .try_get::<i64, _>("admin_allowed")
            .map_err(auth_unavailable)?
            != 1
    {
        scopes.remove("admin");
    }
    let servers = row
        .try_get::<Option<String>, _>("servers")
        .map_err(auth_unavailable)?
        .map(|s| serde_json::from_str(&s))
        .transpose()
        .map_err(ApiError::internal)?;
    let level = match row
        .try_get::<Option<String>, _>("level")
        .map_err(auth_unavailable)?
        .as_deref()
    {
        Some("read") => Level::Read,
        None | Some("write") => Level::Write,
        _ => return Ok(None),
    };
    // Evaluate the owner's real requirements before removing staff powers. A
    // site admin's plain-member token must still meet the site-admin policy.
    two_factor::requirements::check(&state.db, &user, now).await?;
    let id = row.try_get("grant_id").map_err(auth_unavailable)?;
    let encryption = if application.is_some() && scopes.contains("encrypted.read") {
        crate::e2ee::application::resolve(&state.db, id, now)
            .await
            .map_err(auth_unavailable)?
    } else {
        None
    };
    if encryption.is_none() {
        scopes.remove("encrypted.read");
        scopes.remove("encrypted.send");
    }
    let last = row.try_get("grant_used_at").map_err(auth_unavailable)?;
    crate::db::session_records::record_grant_use(state, id, last)
        .await
        .map_err(auth_unavailable)?;
    let expires_at = [
        row.try_get::<Option<i64>, _>("token_expires")
            .map_err(auth_unavailable)?,
        row.try_get("grant_expires").map_err(auth_unavailable)?,
    ]
    .into_iter()
    .flatten()
    .min();
    user.principal = Principal::Grant(Arc::new(Grant {
        id,
        expires_at,
        application,
        encryption,
        scopes,
        servers,
        level,
        register_apps: row
            .try_get::<i64, _>("register_apps")
            .map_err(auth_unavailable)?
            != 0,
    }));
    Ok(Some(ResolvedCaller {
        user,
        session_created_at: row.try_get("token_created").map_err(auth_unavailable)?,
        sso: false,
        stored,
    }))
}

/// Axum records the template it actually matched, including the nesting prefix.
/// Route parameter names need not be identical in the declaration and the router.
fn pattern(path: &str) -> String {
    path.strip_prefix("/api/v1")
        .unwrap_or(path)
        .split('/')
        .map(|piece| {
            if piece.starts_with('{') && piece.ends_with('}') {
                "{}"
            } else {
                piece
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

static OPERATIONS: LazyLock<HashMap<(Method, String), String>> = LazyLock::new(|| {
    let doc = crate::threads::run(
        "token-routes",
        64 * 1024 * 1024,
        crate::api::openapi::ApiDoc::full,
    )
    .expect("build API route index");
    let mut routes = HashMap::new();
    for (path, item) in doc.paths.paths {
        let path = pattern(&path);
        for (method, operation) in [
            (Method::GET, item.get),
            (Method::POST, item.post),
            (Method::PUT, item.put),
            (Method::DELETE, item.delete),
            (Method::PATCH, item.patch),
            (Method::HEAD, item.head),
            (Method::OPTIONS, item.options),
            (Method::TRACE, item.trace),
        ] {
            if let Some(id) = operation.and_then(|op| op.operation_id) {
                assert!(
                    routes.insert((method, path.clone()), id).is_none(),
                    "duplicate route {path}"
                );
            }
        }
    }
    routes
});

pub(crate) fn operation(method: &Method, template: &str) -> Option<&'static str> {
    let key = (method.clone(), pattern(template));
    OPERATIONS
        .get(&key)
        .or_else(|| {
            (*method == Method::HEAD)
                .then(|| OPERATIONS.get(&(Method::GET, key.1)))
                .flatten()
        })
        .map(String::as_str)
}

/// The settings patch is the one admin operation where the keys themselves
/// decide whether the token may proceed. Preserve the bytes for normal JSON
/// extraction and reject the entire patch before the handler can write anything.
async fn settings_patch(req: &mut Request) -> Result<Use, ApiError> {
    const MAX: usize = 2 * 1024 * 1024;
    let bytes = to_bytes(std::mem::take(req.body_mut()), MAX)
        .await
        .map_err(|_| crate::api::media::json_over(MAX))?;
    let patch: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes)
        .map_err(|_| ApiError::invalid("Expected a settings patch", "settings"))?;
    *req.body_mut() = Body::from(bytes);
    Ok(scope_map::settings_use(&patch.keys().collect::<Vec<_>>()))
}

async fn check_use(principal: &Principal, id: &str, req: &mut Request) -> Result<(), ApiError> {
    let rows = scope_map::rules(id).ok_or_else(|| ApiError::insufficient_scope("never"))?;
    match id {
        // These bind proofs to the caller's credential, without exercising any account permission.
        "pow_challenge" | "pow_token" | "pow_pass" | "pow_status" => Ok(()),
        // Personal registration is separate from the application permission catalog.
        "register_oauth_client" if principal.personal_registration().is_some() => Ok(()),
        "admin_patch_settings" => {
            principal.require(id, Use::Default)?;
            principal.require(id, settings_patch(req).await?)
        }
        "search_messages" => principal.require(id, Use::Channel),
        "get_report" | "list_reports" | "list_groups" | "export_reports" => {
            principal.require(id, Use::Default)
        }
        // These handlers verify the precise use after resolving the target.
        // Block callers with no applicable permission before touching a target.
        "delete_message"
        | "delete_embed"
        | "delete_media"
        | "delete_rich_embed"
        | "remove_reaction"
        | "edit_message"
        | "add_reaction"
        | "pin_message"
        | "unpin_message"
        | "send_channel_message"
        | "send_dm_message"
        | "send_thread_message"
        | "bulk_messages"
        | "thread_messages"
        | "download_media"
        | "preview_image"
        | "message_locations"
        | "message_lookup"
        | "place_locations"
        | "get_poll"
        | "list_voters"
        | "list_reactors"
        | "close_poll"
        | "reopen_poll"
        | "vote"
        | "retract_vote"
        | "add_option" => {
            if principal
                .grant()
                .is_some_and(|g| rows.iter().any(|row| row.allowed(&g.scopes)))
            {
                Ok(())
            } else {
                principal.require(id, rows[0].usage)
            }
        }
        _ if rows.len() == 1 => principal.require(id, Use::Default),
        // A mixed operation must authorize the resolved use before entering
        // ordinary account code. Never infer a default from the supplied scopes.
        _ => Err(ApiError::insufficient_scope("never")),
    }
}

/// Only grant credentials enter this path. A failed grant never becomes a guest,
/// including on a route with optional authentication or its own credentials.
pub(crate) async fn authorize(state: &AppState, req: &mut Request) -> Result<(), ApiError> {
    let Some(token) = bearer_token(req.headers()) else {
        return Ok(());
    };
    let Some(kind) = kind(token) else {
        return Ok(());
    };
    let caller = resolve(state, token, kind)
        .await?
        .ok_or_else(unauthorized)?;
    let principal = &caller.user.principal;
    let grant = principal.grant().ok_or_else(unauthorized)?;
    let path = req.uri().path();
    let id = req
        .extensions()
        .get::<MatchedPath>()
        .and_then(|matched| operation(req.method(), matched.as_str()))
        .ok_or_else(|| ApiError::insufficient_scope("never"))?;
    if grant.application.is_none()
        && !scopes::personal_allowed(
            req.method().as_str(),
            path,
            grant.level,
            grant.register_apps,
        )
    {
        return Err(ApiError::insufficient_scope("never"));
    }
    check_use(principal, id, req).await?;
    if let Some(application) = &grant.application {
        pace::take(state, application, caller.user.uid).await?;
    }
    req.extensions_mut()
        .insert(crate::api::trust::gate::Resolved(Some(caller)));
    Ok(())
}

#[cfg(test)]
mod tests;
