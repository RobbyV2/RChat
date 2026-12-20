//! A polling attempt and any resulting credential are one transaction. A
//! second copy sees the updated interval or an already consumed request.
use super::*;
use crate::api::oauth::keys;

fn expired() -> Problem {
    Problem::new("expired_token", "Request a new sign-in code")
}
fn denied() -> Problem {
    Problem::new("access_denied", "This sign-in was not approved")
}

#[derive(sqlx::FromRow)]
struct Approver {
    username: String,
    is_site_admin: i64,
    sso_provider: Option<String>,
    sso_sid: Option<String>,
}

async fn session(
    state: &AppState,
    mut tx: sqlx::Transaction<'_, sqlx::Any>,
    uid: i64,
    session_id: &str,
    amr: &str,
    label: &str,
    now: i64,
) -> Result<TokenResponse, Problem> {
    let (born, used) = state.limits.session_cutoffs(now);
    let sql = "SELECT u.username,u.is_site_admin,t.sso_provider,t.sso_sid FROM users u
        JOIN tokens t ON t.username=u.username WHERE u.uid=$1 AND COALESCE(t.session_id,t.token)=$2
        AND u.suspended_at IS NULL AND u.password_hash<>'!purging' AND t.created_at>=$3
        AND (t.created_at>=$4 OR t.last_used_at>=$4)";
    let hold = if tx.backend_name() == "PostgreSQL" {
        " FOR UPDATE OF u,t"
    } else {
        ""
    };
    let user: Approver = sqlx::query_as(sqlx::AssertSqlSafe(format!("{sql}{hold}")))
        .bind(uid)
        .bind(session_id)
        .bind(born)
        .bind(used)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(denied)?;
    let policy = crate::db::instance::setting(&mut *tx, DeviceSignIn::KEY).await?;
    let allowed = match policy.as_deref() {
        Some("on") => true,
        Some("not_admins") => user.is_site_admin == 0,
        _ => false,
    };
    if !allowed {
        return Err(denied());
    }
    let access_token = crate::api::auth::new_token();
    sessions::issue(
        &mut tx,
        &access_token,
        &user.username,
        now,
        sessions::SignIn::Device {
            label,
            amr,
            provider: user.sso_provider.as_deref(),
            sid: user.sso_sid.as_deref(),
        },
    )
    .await?;
    tx.commit().await?;
    sessions::changed(state, &user.username);
    let expires_in = [
        state.limits.session_max_age_secs,
        state.limits.session_idle_secs,
    ]
    .into_iter()
    .filter(|t| *t > 0)
    .min();
    Ok(TokenResponse {
        access_token,
        token_type: "Bearer".into(),
        expires_in,
        scope: "session".into(),
        refresh_token: None,
        id_token: None,
        webhook: None,
    })
}

pub(in crate::api::oauth) async fn poll(
    state: &AppState,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    issuer: &str,
    fields: &Fields,
) -> Result<TokenResponse, Problem> {
    let client = authenticate(state, peer, headers, fields).await?;
    let id = client.as_ref().map_or(FIRST_PARTY, |c| &c.id);
    let handle = fields.value("device_code");
    if codes::secret_kind_of(handle) != Some(codes::TokenKind::Secret(SecretKind::Device)) {
        return Err(expired());
    }
    let key = db::secret_key(handle);
    let sealer = Sealer::of(&state.db).await.map_err(|_| Problem::server())?;
    let keys = if client.is_some() {
        Some(keys::current(state).await.map_err(|_| Problem::server())?)
    } else {
        None
    };
    let mut tx = db::begin_write(&state.db).await?;
    if let Some(client) = &client {
        token::check_client(&mut tx, client).await?;
    }
    let now = state.clock.unix();
    let (uid,record):(i64,Vec<u8>)=sqlx::query_as(
        "UPDATE auth_pending SET tries=tries WHERE id=$1 AND app_id=$2 AND kind='device' AND expires_at>$3 RETURNING uid,data_sealed")
        .bind(&key).bind(id).bind(now).fetch_optional(&mut *tx).await?.ok_or_else(expired)?;
    if client
        .as_ref()
        .is_none_or(|c| c.settings.client_type == "public")
    {
        client::ceiling(state, id).await?;
    }
    let mut data = Request::open(state, &mut tx, &key, uid, record).await?;
    if data.issuer != issuer || data.client != id || client.as_ref().is_some_and(|c| !data.live(c))
    {
        return Err(denied());
    }
    if now < data.next_poll || matches!(data.decision, Decision::Waiting) {
        let problem = if now < data.next_poll {
            data.interval += INTERVAL;
            Problem::new("slow_down", "Wait five seconds longer between polls")
        } else {
            Problem::new("authorization_pending", "Waiting for the person to decide")
        };
        data.next_poll = now + data.interval;
        sqlx::query("UPDATE auth_pending SET data_sealed=$1 WHERE id=$2")
            .bind(data.seal(&sealer, &key, uid)?)
            .bind(&key)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        return Err(problem);
    }
    sqlx::query("DELETE FROM auth_pending WHERE id=$1")
        .bind(&key)
        .execute(&mut *tx)
        .await?;
    match (data.decision, client, keys) {
        (Decision::Session { session_id, amr }, None, None) => {
            session(state, tx, uid, &session_id, &amr, &data.label, now).await
        }
        (Decision::Application(code), Some(client), Some(keys))
            if code.uid == uid
                && code.client_id == client.id
                && code.issuer == issuer
                && code.rev == client.rev =>
        {
            token::exchange::issue(state, tx, &client, &code, &keys, &key, now).await
        }
        _ => {
            tx.commit().await?;
            Err(denied())
        }
    }
}
