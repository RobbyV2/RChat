//! Construct a provider identity solely from the live grant and the original
//! authentication. The instance signing key and staff flags never enter it.
use super::{client::Problem, keys::Snapshot};
use rchat_identity::{
    jose::{IdToken, Profile, ServerClaim},
    scopes::{self, PickedRoles},
    signin, subject,
};
use sqlx::{AnyConnection, Row};
use std::collections::BTreeSet;

pub(super) struct Proof<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub grant_id: i64,
    pub scopes: &'a [String],
    pub sid: &'a str,
    pub auth_time: i64,
    pub amr: &'a [String],
    pub provider_mfa: bool,
    pub nonce: Option<&'a str>,
}

async fn memberships(
    conn: &mut AnyConnection,
    username: &str,
    picked: &BTreeSet<String>,
) -> Result<Vec<ServerClaim>, Problem> {
    let rows=sqlx::query("SELECT m.server,s.display_name,r.name FROM members m JOIN servers s ON s.name=m.server
        LEFT JOIN user_roles ur ON ur.server=m.server AND ur.username=m.username
        LEFT JOIN roles r ON r.id=ur.role_id AND r.server=m.server
        WHERE m.username=$1 AND COALESCE(s.password_hash,'')<>'!purging' ORDER BY m.server,r.position DESC,r.id")
        .bind(username).fetch_all(conn).await?;
    let mut result = Vec::<ServerClaim>::new();
    for row in rows {
        let server: String = row.try_get("server")?;
        if !picked.contains(&server) {
            continue;
        }
        if result.last().is_none_or(|s| s.server != server) {
            result.push(ServerClaim {
                server,
                name: row.try_get("display_name")?,
                roles: Vec::new(),
            });
        }
        if let Some(name) = row.try_get::<Option<String>, _>("name")?
            && let Some(current) = result.last_mut()
        {
            current.roles.push(name);
        }
    }
    Ok(result)
}

pub(super) struct Identity {
    pub sub: String,
    pub avatar: String,
    pub profile: Option<Profile>,
    pub groups: Option<Vec<String>>,
    pub rchat_servers: Option<Vec<ServerClaim>>,
}

/// The caller must have checked the live grant for this application and user
/// in the query that yielded the row. A proxy check already has that row.
pub(super) fn profile_for_grant(
    row: &sqlx::any::AnyRow,
    keys: &Snapshot,
    issuer: &str,
    include_profile: bool,
) -> Result<(String, String, Option<Profile>), Problem> {
    let uid = row.try_get("uid")?;
    let username: String = row.try_get("username")?;
    let group: String = row.try_get("subject_group")?;
    let version =
        u32::try_from(row.try_get::<i64, _>("subject_key_v")?).map_err(|_| Problem::server())?;
    let sub =
        subject::subject_of(&keys.pairwise, version, &group, uid).ok_or_else(Problem::server)?;
    let avatar =
        subject::avatar_key(&keys.pairwise, version, &group, uid).ok_or_else(Problem::server)?;
    let profile = if include_profile {
        let updated_at: i64 = row.try_get("updated_at")?;
        let host = url::Url::parse(issuer)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
            .ok_or_else(Problem::server)?;
        Some(Profile {
            preferred_username: username,
            name: row.try_get("display_name")?,
            picture: format!("{}/api/v1/avatars/{avatar}.png?v={updated_at}", issuer),
            updated_at,
            rchat_instance: host,
        })
    } else {
        None
    };
    Ok((sub, avatar, profile))
}

pub(super) async fn identity(
    conn: &mut AnyConnection,
    keys: &Snapshot,
    issuer: &str,
    client_id: &str,
    grant_id: i64,
    scopes: &[String],
    now: i64,
) -> Result<Identity, Problem> {
    let row=sqlx::query("SELECT u.uid,u.username,u.display_name,COALESCE(u.profile_updated_at,u.created_at) AS updated_at,
        a.subject_group,a.subject_key_v,g.servers FROM users u JOIN grants g ON g.uid=u.uid JOIN applications a ON a.id=g.app_id
        WHERE g.id=$1 AND g.app_id=$2 AND g.kind='application' AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$3)
        AND u.suspended_at IS NULL AND u.password_hash<>'!purging' AND a.paused_at IS NULL AND a.deleted_at IS NULL")
        .bind(grant_id).bind(client_id).bind(now).fetch_optional(&mut *conn).await?
        .ok_or_else(super::token::invalid_grant)?;
    let has = |name: &str| scopes.iter().any(|s| s == name);
    let (sub, avatar, profile) = profile_for_grant(&row, keys, issuer, has("profile"))?;
    let rchat_servers = if has("servers.members.read") && has("servers") {
        let username: String = row.try_get("username")?;
        let picked = row
            .try_get::<Option<String>, _>("servers")?
            .map(|s| serde_json::from_str(&s))
            .transpose()
            .map_err(|_| Problem::server())?
            .unwrap_or_default();
        Some(memberships(conn, &username, &picked).await?)
    } else {
        None
    };
    let groups = rchat_servers.as_ref().map(|servers| {
        let picked = servers
            .iter()
            .map(|s| PickedRoles {
                server: s.server.clone(),
                roles: s.roles.clone(),
            })
            .collect::<Vec<_>>();
        scopes::group_values(&picked)
    });
    Ok(Identity {
        sub,
        avatar,
        profile,
        groups,
        rchat_servers,
    })
}

pub(super) async fn claims(
    conn: &mut AnyConnection,
    keys: &Snapshot,
    proof: &Proof<'_>,
    now: i64,
) -> Result<(IdToken, String), Problem> {
    let Identity {
        sub,
        avatar,
        profile,
        groups,
        rchat_servers,
    } = identity(
        conn,
        keys,
        proof.issuer,
        proof.client_id,
        proof.grant_id,
        proof.scopes,
        now,
    )
    .await?;
    let acr = match signin::acr_of(proof.amr) {
        signin::ACR_2 if proof.provider_mfa => signin::ACR_2_PROVIDER,
        value => value,
    };
    Ok((
        IdToken {
            iss: proof.issuer.to_owned(),
            sub,
            aud: proof.client_id.to_owned(),
            iat: now,
            auth_time: proof.auth_time,
            nonce: proof.nonce.map(str::to_owned),
            sid: proof.sid.to_owned(),
            amr: proof.amr.to_vec(),
            acr: acr.to_owned(),
            profile,
            groups,
            rchat_servers,
        },
        avatar,
    ))
}
