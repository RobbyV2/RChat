//! Keep the exact encrypted answer for a mobile client retrying after a lost
//! response. A later use ends the family and notifies the account holder.
use super::*;
use crate::{
    api::{
        notices::{self, NewNotice, NoticeKind},
        sessions,
    },
    crypt::secrets::{Sealer, account::Slot},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_identity::scopes;
use sqlx::Row;
use zeroize::Zeroizing;

fn narrowed(
    client: &Client,
    fields: &Fields,
    issued: &str,
    current: &str,
) -> Result<Vec<String>, Problem> {
    let allowed = |s: &str| {
        client.allows(s)
            && issued.split_ascii_whitespace().any(|v| v == s)
            && current.split_ascii_whitespace().any(|v| v == s)
    };
    let mut chosen = Vec::<String>::new();
    let invalid = || {
        Problem::new(
            "invalid_scope",
            "A refresh can only keep or narrow permissions",
        )
    };
    if let Some(requested) = fields.get("scope") {
        for scope in requested.split(' ').filter(|s| !s.is_empty()) {
            if !scopes::scope_token_ok(scope) || !allowed(scope) {
                return Err(invalid());
            }
            if !chosen.iter().any(|s| s == scope) {
                chosen.push(scope.to_owned());
            }
        }
    } else {
        chosen = issued
            .split_ascii_whitespace()
            .filter(|s| allowed(s))
            .map(str::to_owned)
            .collect();
    }
    if chosen.is_empty() || scopes::normalize_ticks(&chosen) != chosen {
        return Err(invalid());
    }
    Ok(chosen)
}

async fn revoke_used(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Any>,
    client: &Client,
    family: &str,
    username: &str,
    now: i64,
) -> Result<TokenResponse, Problem> {
    let changed=sqlx::query("UPDATE grant_tokens SET revoked_at=$1,successor=NULL WHERE family=$2 AND revoked_at IS NULL")
        .bind(now).bind(family).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(invalid_grant());
    }
    sqlx::query("INSERT INTO application_audit(app_id,at,action) VALUES($1,$2,'refresh.reused')")
        .bind(&client.id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let message = format!(
        "An old sign-in token for \"{}\" was used again. That sign-in has ended.",
        client.settings.name
    );
    let notice = notices::insert(
        &mut tx,
        &NewNotice {
            username,
            server: None,
            channel_id: None,
            kind: NoticeKind::Security,
            text: &message,
            jump: None,
        },
    )
    .await?;
    tx.commit().await?;
    sessions::revoked(state, username);
    notices::announce(state, username, notice);
    Err(invalid_grant())
}

pub(super) async fn rotate(
    state: &AppState,
    client: &Client,
    issuer: &str,
    fields: &Fields,
) -> Result<TokenResponse, Problem> {
    let token = fields.value("refresh_token");
    if !matches!(
        codes::secret_kind_of(token),
        Some(codes::TokenKind::Secret(SecretKind::Refresh))
    ) {
        return Err(invalid_grant());
    }
    let key = db::secret_key(token);
    let keys = keys::current(state).await.map_err(|_| Problem::server())?;
    let sealer = Sealer::of(&state.db).await.map_err(|_| Problem::server())?;
    let mut tx = db::begin_write(&state.db).await?;
    check_client(&mut tx, client).await?;
    let now = state.clock.unix();
    let row=sqlx::query("SELECT t.grant_id,t.sid,t.family,t.family_started_at,t.expires_at,t.used_at,t.successor,t.scopes,t.amr,t.auth_time,t.offline,
            s.provider_mfa,s.token_id,g.scopes AS granted,u.username,u.is_site_admin
        FROM grant_tokens t JOIN grant_sessions s ON s.sid=t.sid AND s.grant_id=t.grant_id
        JOIN grants g ON g.id=t.grant_id JOIN users u ON u.uid=g.uid
        WHERE t.key=$1 AND t.kind='refresh' AND g.app_id=$2 AND t.revoked_at IS NULL AND g.revoked_at IS NULL
          AND u.suspended_at IS NULL AND u.password_hash<>'!purging' AND (s.ended_at IS NULL OR t.offline=1)")
        .bind(&key).bind(&client.id).fetch_optional(&mut *tx).await?.ok_or_else(invalid_grant)?;
    let sid: String = row.try_get("sid")?;
    let family_id: String = row.try_get("family")?;
    let started: i64 = row.try_get("family_started_at")?;
    let grant_id: i64 = row.try_get("grant_id")?;
    let used: Option<i64> = row.try_get("used_at")?;
    if let Some(at) = used
        && now.saturating_sub(at) >= GRACE
    {
        let username: String = row.try_get("username")?;
        return revoke_used(state, tx, client, &family_id, &username, now).await;
    }
    if row.try_get::<i64, _>("expires_at")? <= now || now.saturating_sub(started) >= LIFETIME {
        return Err(invalid_grant());
    }
    if client.settings.client_type == "public" {
        client::ceiling(state, &client.id).await?
    }
    let issued: String = row.try_get("scopes")?;
    let current: String = row.try_get("granted")?;
    let mut scopes = narrowed(client, fields, &issued, &current)?;
    if row.try_get::<i64, _>("is_site_admin")? == 0 {
        scopes.retain(|s| s != "admin");
        if scopes.is_empty() {
            return Err(invalid_grant());
        }
    }
    if row.try_get::<i64, _>("offline")? == 0 || !scopes.iter().any(|s| s == "offline_access") {
        let token_id: String = row
            .try_get::<Option<String>, _>("token_id")?
            .ok_or_else(invalid_grant)?;
        validate_session(&mut tx, state, grant_id, &token_id, now).await?;
    }
    let slot = Slot::Refresh { key: &key };
    if used.is_some() {
        let record = row
            .try_get::<Option<String>, _>("successor")?
            .ok_or_else(invalid_grant)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(record)
            .map_err(|_| Problem::server())?;
        let opened = slot
            .open(&state.crypt, &mut tx, bytes)
            .await
            .map_err(|_| Problem::server())?;
        let tokens: TokenResponse = serde_json::from_str(&opened).map_err(|_| Problem::server())?;
        if tokens.scope != scopes.join(" ") {
            return Err(invalid_grant());
        }
        return Ok(tokens);
    }
    let amr: Vec<_> = row
        .try_get::<String, _>("amr")?
        .split(',')
        .map(str::to_owned)
        .collect();
    let family = Family {
        id: &family_id,
        started,
        proof: Proof {
            issuer,
            client_id: &client.id,
            grant_id,
            scopes: &scopes,
            sid: &sid,
            auth_time: row.try_get("auth_time")?,
            amr: &amr,
            provider_mfa: row.try_get::<i64, _>("provider_mfa")? != 0,
            nonce: None,
        },
    };
    let (tokens, _, _) = family.issue(&mut tx, &keys, client, now).await?;
    let raw = Zeroizing::new(serde_json::to_string(&tokens).map_err(|_| Problem::server())?);
    let sealed = URL_SAFE_NO_PAD.encode(slot.seal(&sealer, &raw).map_err(|_| Problem::server())?);
    let spent=sqlx::query("UPDATE grant_tokens SET used_at=$1,successor=$2 WHERE key=$3 AND used_at IS NULL AND revoked_at IS NULL")
        .bind(now).bind(sealed).bind(&key).execute(&mut *tx).await?;
    if spent.rows_affected() != 1 {
        return Err(invalid_grant());
    }
    family.save(&mut tx, &tokens, now).await?;
    tx.commit().await?;
    Ok(tokens)
}
