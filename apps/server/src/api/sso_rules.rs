//! Ordered access profile rules. The settings registry owns defaults and env
//! records. Page edits share the writer locks used by profiles and file reloads.

use axum::{Json, extract::State};
use rchat_settings::items::{SSO_GROUP_PROFILES, SSO_UNMATCHED};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::AnyConnection;
use std::collections::{HashMap, HashSet};
use utoipa::ToSchema;

use super::admin::SiteAdmin;
use super::admin_users::protections::check_admin;
use super::controls::{ConfigRecords, Control};
use super::reauth::AuthedSession;
use super::{ApiError, ApiErrorBody, instance_audit};
use crate::{db, sso::groups, state::AppState};

pub(super) const GROUPS: &str = SSO_GROUP_PROFILES.key();
pub(super) const UNMATCHED: &str = SSO_UNMATCHED.key();

/// One ordered sign-on rule that assigns an access profile to a group.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SsoGroupProfile {
    /// An exact provider group name or SCIM external id, including case and spaces.
    pub group: String,
    /// Active profile reference. Use the `key` returned in `profiles`. An exact
    /// file key takes precedence over a case-insensitive profile name.
    pub profile: String,
}

pub(super) fn encode_rules(rules: &mut [SsoGroupProfile]) -> Result<String, String> {
    for rule in &mut *rules {
        if rule.group.trim().is_empty() || rule.group.chars().any(char::is_control) {
            return Err("Enter a group name without control characters".into());
        }
        rule.profile = super::brand::clean_text(&rule.profile, 1, SSO_UNMATCHED.max(), false)?;
    }
    let value = serde_json::to_string(rules).map_err(|e| e.to_string())?;
    if value.chars().count() > SSO_GROUP_PROFILES.max() {
        return Err(format!(
            "Expected up to {} characters",
            SSO_GROUP_PROFILES.max()
        ));
    }
    Ok(value)
}

pub(super) fn parse_rules(raw: &str) -> Result<String, String> {
    let mut rules: Vec<SsoGroupProfile> = serde_json::from_str(raw)
        .map_err(|_| "Expected a JSON list of objects with group and profile strings")?;
    encode_rules(&mut rules)
}

/// The sign-on controls a site administrator wants to change.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SsoRulesEdit {
    /// First match wins. An empty array clears the list. Omit to leave it unchanged.
    group_profiles: Option<Vec<SsoGroupProfile>>,
    /// Action when no group matches a nonempty rule list. Use `refuse` or an
    /// active profile key or name. Omit to leave the current action unchanged.
    unmatched: Option<String>,
}

/// An active access profile available for a new rule.
#[derive(Serialize, ToSchema)]
pub struct SsoProfileChoice {
    /// Reference to send in a rule. Use this value unchanged even if it differs
    /// from the displayed name.
    key: String,
    /// The name shown to administrators.
    name: String,
}

/// A sign-in that retained an existing profile because group data was missing.
#[derive(Serialize, ToSchema)]
pub struct SsoGroupWarning {
    /// The account whose provider omitted group membership.
    username: String,
    /// The sign-in provider's identifier.
    provider: String,
    /// The retained profile's name, or null if it no longer exists.
    profile: Option<String>,
}

/// A live directory request that differs from a manually assigned profile.
#[derive(Serialize, ToSchema)]
pub struct SsoPinnedProfile {
    /// The local account with the manual assignment.
    username: String,
    /// Profile requested by SCIM.
    requested: String,
    /// Profile currently applied to this account.
    kept: String,
    /// Whether the config file controls the assignment.
    file: bool,
}

/// The current sign-on policy, available profile choices and recent warnings.
#[derive(Serialize, ToSchema)]
pub struct SsoRules {
    /// At least one sign-in provider or SCIM provisioning is configured.
    enabled: bool,
    /// Group-to-profile assignments in descending order of priority.
    group_profiles: Vec<SsoGroupProfile>,
    /// The word "refuse" or the profile to assign if no rule matches.
    unmatched: String,
    /// Active profiles in picker order, with the reference to write for each.
    profiles: Vec<SsoProfileChoice>,
    /// One warning per account from the 50 latest missing-group reports in the last day.
    warnings: Vec<SsoGroupWarning>,
    /// Up to 50 conflicting SCIM requests, most recently updated first.
    pinned_profiles: Vec<SsoPinnedProfile>,
}

async fn pinned_profiles(conn: &mut AnyConnection) -> sqlx::Result<Vec<SsoPinnedProfile>> {
    // A NULL assignment and an explicit request for Default refer to the
    // same profile. Compare IDs so renames cannot create a false conflict.
    let rows = sqlx::query_as::<_, (String, String, String, String)>(
        "SELECT u.username,requested.name,kept.name,
                CASE WHEN u.policy_locked<>0 OR u.site_admin_locked<>0 OR u.profile_source='file' THEN 'file' ELSE 'site' END
         FROM scim_users d JOIN users u ON u.username=d.username
         JOIN profiles requested ON requested.id=d.profile_id
         JOIN profiles kept ON kept.id=COALESCE(u.profile_id,(SELECT id FROM profiles WHERE is_default=1))
         WHERE d.deleted_at IS NULL AND u.password_hash<>'!purging'
          AND (u.policy_locked<>0 OR u.site_admin_locked<>0 OR u.profile_source IN ('site','file'))
          AND requested.id<>kept.id
         ORDER BY d.updated_at DESC,d.id LIMIT 50",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(username, requested, kept, source)| SsoPinnedProfile {
            username,
            requested,
            kept,
            file: source == "file",
        })
        .collect())
}

async fn warnings(
    conn: &mut AnyConnection,
    now: i64,
    names: &HashMap<i64, String>,
) -> sqlx::Result<Vec<SsoGroupWarning>> {
    let rows = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT a.target,a.detail,u.uid FROM instance_audit a JOIN users u ON u.username=a.target
         WHERE a.action='sso.groups_missing' AND a.at>$1 AND u.password_hash<>'!purging'
         ORDER BY a.id DESC LIMIT 50",
    )
    .bind(now - 86_400)
    .fetch_all(conn)
    .await?;
    let mut seen = HashSet::new();
    let mut warnings = Vec::new();
    for (username, detail, uid) in rows {
        let fields = crate::stored::Fields::or_empty(&detail);
        if fields
            .get("uid")
            .and_then(|v| v.as_i64())
            .is_some_and(|id| id != uid)
        {
            continue;
        }
        let Some(provider) = fields.get("provider").and_then(|v| v.as_str()) else {
            continue;
        };
        if seen.insert(username.clone()) {
            let profile = match fields.get("profile_id").and_then(|v| v.as_i64()) {
                Some(id) => names.get(&id).cloned(),
                None => Some("Default".to_owned()),
            };
            warnings.push(SsoGroupWarning {
                username,
                provider: provider.to_owned(),
                profile,
            });
        }
    }
    Ok(warnings)
}

pub(super) fn enabled(state: &AppState) -> bool {
    let config = &state.sso.config;
    config.forward.is_some() || !config.providers.is_empty() || config.scim.is_some()
}

async fn read(conn: &mut AnyConnection, state: &AppState) -> Result<SsoRules, ApiError> {
    let stored = db::instance::settings_among(&mut *conn, &[GROUPS, UNMATCHED]).await?;
    let group_profiles = serde_json::from_str(
        stored
            .get(GROUPS)
            .map_or(SSO_GROUP_PROFILES.default(), String::as_str),
    )
    .map_err(ApiError::internal)?;
    let unmatched = stored
        .get(UNMATCHED)
        .cloned()
        .unwrap_or_else(|| SSO_UNMATCHED.default().to_owned());
    let mut names = HashMap::new();
    let mut profiles = Vec::new();
    let rows = sqlx::query_as::<_, (i64, String, Option<String>, Option<i64>)>(
        "SELECT id,name,config_key,archived_at FROM profiles ORDER BY is_default DESC,name_key",
    )
    .fetch_all(&mut *conn)
    .await?;
    // A file key can shadow a page-created profile's exact name. File keys
    // are lowercase, while profile names can also be addressed in uppercase.
    let keys: HashSet<_> = rows.iter().filter_map(|row| row.2.clone()).collect();
    for (id, name, key, archived) in rows {
        names.insert(id, name.clone());
        if archived.is_none() {
            let key = match key {
                Some(key) => key,
                None if keys.contains(&name) => {
                    let upper = name.to_ascii_uppercase();
                    if upper == name {
                        continue; // No name can resolve to this profile.
                    }
                    upper
                }
                None => name.clone(),
            };
            profiles.push(SsoProfileChoice { key, name });
        }
    }
    let warnings = warnings(conn, state.clock.unix(), &names).await?;
    let pinned_profiles = if state.sso.config.scim.is_some() {
        pinned_profiles(conn).await?
    } else {
        Vec::new()
    };
    Ok(SsoRules {
        enabled: enabled(state),
        group_profiles,
        unmatched,
        profiles,
        warnings,
        pinned_profiles,
    })
}

/// Read the sign-on rules
///
/// Includes active profiles, recent sign-ins missing group information and
/// directory requests blocked by manual assignments. Only a site administrator
/// can read these settings.
#[utoipa::path(get, path = "/api/v1/admin/profiles/sso_rules", tag = "Admin",
    responses((status = 200, description = "Sign-on rules", body = SsoRules),
              (status = 404, description = "Not found", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_sso_rules(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<SsoRules>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = state.db.begin().await?;
    check_admin(&mut tx, &session).await?;
    let rules = read(&mut tx, &state).await?;
    tx.commit().await?;
    Ok(Json(rules))
}

async fn store(
    conn: &mut AnyConnection,
    control: &Control,
    value: &str,
    actor: &str,
    now: i64,
) -> Result<(), ApiError> {
    let key = control.key;
    let prior = db::instance::setting(&mut *conn, key).await?;
    let from = prior.as_deref().unwrap_or(control.default);
    if value != from {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(value).execute(&mut *conn).await?;
        instance_audit::record_in(
            conn,
            actor,
            "settings.change",
            Some(key),
            json!({"key": key, "from": from, "to": value}),
            now,
        )
        .await?;
    }
    Ok(())
}

/// Update the sign-on rules
///
/// Replace either or both controls atomically. File settings and pinned controls are read-only.
/// Send a rule list in first-match order and omit controls that should remain unchanged.
/// All referenced profiles must be active. An empty list disables group matching.
#[utoipa::path(put, path = "/api/v1/admin/profiles/sso_rules", tag = "Admin",
    request_body = SsoRulesEdit,
    responses((status = 200, description = "Saved sign-on rules", body = SsoRules),
              (status = 400, description = "Invalid or locked setting", body = ApiErrorBody),
              (status = 404, description = "Not found", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn admin_sso_rules_update(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(edit): Json<SsoRulesEdit>,
) -> Result<Json<SsoRules>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = db::begin_write(&state.db).await?;
    groups::lock_assignments(&mut tx).await?;
    check_admin(&mut tx, &session).await?;
    let records = ConfigRecords::load_on(&mut tx).await?;
    let now = state.clock.unix();
    let actor = &session.user.username;
    let mut targets = HashSet::new();
    if let Some(mut rules) = edit.group_profiles {
        let control = Control::find(GROUPS).expect("registered sign-on control");
        records.editable(control)?;
        let value = encode_rules(&mut rules).map_err(|e| ApiError::invalid(e, GROUPS))?;
        targets.extend(rules.into_iter().map(|rule| rule.profile));
        store(&mut tx, control, &value, actor, now).await?;
    }
    if let Some(raw) = edit.unmatched {
        let control = Control::find(UNMATCHED).expect("registered sign-on control");
        records.editable(control)?;
        let value = control
            .parse(&raw)
            .map_err(|e| ApiError::invalid(e, UNMATCHED))?;
        if value != SSO_UNMATCHED.default() {
            targets.insert(value.clone());
        }
        store(&mut tx, control, &value, actor, now).await?;
    }
    for target in targets {
        groups::named_profile(&mut tx, &target).await?;
    }
    let rules = read(&mut tx, &state).await?;
    tx.commit().await?;
    Ok(Json(rules))
}

#[cfg(test)]
mod tests;
