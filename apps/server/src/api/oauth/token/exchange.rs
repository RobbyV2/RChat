use super::*;
use crate::api::oauth::requests::Code;
use crate::api::pending::{self, Kind};
use rchat_identity::pkce;

fn hook_error(error: ApiError) -> Problem {
    if error.status().is_server_error() {
        Problem::server()
    } else {
        Problem::new(
            "access_denied",
            "The selected channel cannot accept this webhook",
        )
    }
}

async fn replay(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Any>,
    client: &Client,
    key: &str,
    now: i64,
) -> Result<TokenResponse, Problem> {
    let replay:Option<(String,String)>=sqlx::query_as("SELECT s.sid,u.username FROM grant_sessions s JOIN grants g ON g.id=s.grant_id JOIN users u ON u.uid=g.uid
        WHERE s.code_key=$1 AND g.app_id=$2 AND s.ended_at IS NULL")
        .bind(key).bind(&client.id).fetch_optional(&mut *tx).await?;
    if let Some((sid, user)) = replay {
        sqlx::query("UPDATE grant_sessions SET ended_at=$1 WHERE sid=$2")
            .bind(now)
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE grant_tokens SET revoked_at=$1,successor=NULL WHERE sid=$2 AND revoked_at IS NULL")
            .bind(now).bind(&sid).execute(&mut *tx).await?;
        tx.commit().await?;
        crate::api::sessions::revoked(state, &user);
    }
    Err(invalid_grant())
}

pub(super) async fn redeem(
    state: &AppState,
    client: &Client,
    issuer: &str,
    fields: &Fields,
) -> Result<TokenResponse, Problem> {
    let handle = fields.value("code");
    if !matches!(
        codes::secret_kind_of(handle),
        Some(codes::TokenKind::Secret(SecretKind::Pending))
    ) {
        return Err(invalid_grant());
    }
    let now = state.clock.unix();
    let key = db::secret_key(handle);
    let keys = keys::current(state).await.map_err(|_| Problem::server())?;
    let mut tx = db::begin_write(&state.db).await?;
    check_client(&mut tx, client).await?;
    let uid: Option<i64> = sqlx::query_scalar(
        "SELECT uid FROM auth_pending WHERE app_id=$1 AND id=$2 AND kind='code' AND expires_at>$3",
    )
    .bind(&client.id)
    .bind(&key)
    .bind(now)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(uid) = uid else {
        return replay(state, tx, client, &key, now).await;
    };
    if client.settings.client_type == "public" {
        client::ceiling(state, &client.id).await?
    }
    let taken = pending::take(&mut tx, &state.crypt, Kind::Code, uid, handle, now)
        .await
        .map_err(|_| invalid_grant())?;
    let code: Code = serde_json::from_str(&taken.data).map_err(|_| Problem::server())?;
    if code.client_id != client.id
        || code.issuer != issuer
        || code.uid != uid
        || code.rev != client.rev
        || code.redirect != fields.value("redirect_uri")
        || !pkce::verifier_ok(fields.value("code_verifier"), &code.challenge)
    {
        tx.commit().await?;
        return Err(invalid_grant());
    }
    issue(state, tx, client, &code, &keys, &key, now).await
}

/// The final checks and writes are identical for a PKCE exchange and a
/// device code approved from an existing session.
pub(in crate::api::oauth) async fn issue(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Any>,
    client: &Client,
    code: &Code,
    keys: &Snapshot,
    key: &str,
    now: i64,
) -> Result<TokenResponse, Problem> {
    let uid = code.uid;
    let issuer = &code.issuer;
    let wants_hook = code.scopes.iter().any(|s| s == "webhook.incoming");
    if wants_hook != code.webhook.is_some() {
        return Err(invalid_grant());
    }
    let prepared = if let Some(pick) = code.webhook.as_ref() {
        // Only an authenticated client with a valid code reaches this point.
        // Preparation uses the normal membership gates. They take a connection,
        // so release the claim first and claim the same immutable approval
        // again in the final transaction. A concurrent exchange, sign-out or
        // permission change consumes or invalidates it before we can proceed.
        tx.rollback().await?;
        let hook = crate::api::webhooks::application::for_application(
            state,
            uid,
            &client.id,
            &pick.server,
            pick.channel,
        )
        .await
        .map_err(hook_error)?;
        tx = db::begin_write(&state.db).await?;
        check_client(&mut tx, client).await?;
        let taken = sqlx::query(
            "DELETE FROM auth_pending WHERE id=$1 AND uid=$2 AND app_id=$3
            AND kind IN ('code','device') AND expires_at>$4",
        )
        .bind(key)
        .bind(uid)
        .bind(&client.id)
        .bind(state.clock.unix())
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if taken != 1 {
            return Err(invalid_grant());
        }
        Some((hook, pick))
    } else {
        None
    };
    let now = now.max(state.clock.unix());
    let grant: Option<(String,Option<String>)> = sqlx::query_as(
        "SELECT scopes,e2ee_device_id FROM grants WHERE id=$1 AND uid=$2 AND app_id=$3 AND revoked_at IS NULL",
    )
    .bind(code.grant_id)
    .bind(uid)
    .bind(&client.id)
    .fetch_optional(&mut *tx)
    .await?;
    let (scope, device) = grant.ok_or_else(invalid_grant)?;
    // A review may still be pending. A later approval on another device
    // authorizes only this consent's refresh credential.
    let approved = device.is_some() && device == code.encrypted_device;
    let scopes: Vec<_> = code
        .scopes
        .iter()
        .filter(|s| approved || !matches!(s.as_str(), "encrypted.read" | "encrypted.send"))
        .cloned()
        .collect();
    if !scopes
        .iter()
        .all(|s| client.allows(s) && scope.split_ascii_whitespace().any(|g| g == s))
    {
        return Err(invalid_grant());
    }
    if code.scopes.iter().any(|s| s == "admin")
        && !crate::api::oauth::admin_scope::is_admin(&mut tx, uid).await?
    {
        return Err(invalid_grant());
    }
    let provider_mfa =
        validate_session(&mut tx, state, code.grant_id, &code.session_id, now).await?;
    if client.grants("refresh_token") {
        let n:i64=sqlx::query_scalar("SELECT COUNT(DISTINCT family) FROM grant_tokens WHERE grant_id=$1 AND kind='refresh' AND used_at IS NULL AND revoked_at IS NULL AND expires_at>$2")
            .bind(code.grant_id).bind(now).fetch_one(&mut *tx).await?;
        if n >= 10 {
            return Err(Problem::new(
                "access_denied",
                "Sign out another device before signing in",
            ));
        }
    }
    let family_id = crate::identity::random_id();
    let family = Family {
        id: &family_id,
        started: now,
        proof: Proof {
            issuer,
            client_id: &client.id,
            grant_id: code.grant_id,
            scopes: &scopes,
            sid: &code.sid,
            auth_time: code.auth_time,
            amr: &code.amr,
            provider_mfa,
            nonce: code.nonce.as_deref(),
        },
    };
    let (mut tokens, avatar, subject) = family.issue(&mut tx, keys, client, now).await?;
    if let Some((hook, pick)) = prepared {
        let (id, secret) = hook
            .issue(state, &mut tx, &client.id, code.grant_id)
            .await
            .map_err(hook_error)?;
        tokens.webhook = Some(IssuedWebhook {
            id,
            url: format!("{issuer}/api/v1/webhooks/{id}/{secret}"),
            server: pick.server.clone(),
            channel: pick.channel,
        });
    }
    sqlx::query("INSERT INTO grant_sessions(sid,grant_id,token_id,code_key,avatar_key,provider_mfa,created_at) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(&code.sid).bind(code.grant_id).bind(&code.session_id).bind(key).bind(avatar).bind(i64::from(provider_mfa)).bind(now).execute(&mut *tx).await?;
    if client.settings.backchannel_uri.is_some() {
        crate::api::oauth::backchannel::watch(
            &mut tx,
            &client.id,
            code.grant_id,
            &subject,
            &code.sid,
            &code.session_id,
        )
        .await?;
    }
    family.save(&mut tx, &tokens, now).await?;
    tx.commit().await?;
    Ok(tokens)
}
