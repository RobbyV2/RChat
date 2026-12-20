use super::*;
use crate::api::{instance::Peer, two_factor};
use forward::{CheckAnswer, CheckRequest, Identity, Preset, Proto, ProxyCookie, ProxyKind};
use std::{
    collections::{BTreeMap, HashMap},
    sync::Mutex,
};

/// Cache only the signature. A cache hit never bypasses the live session,
/// membership and account checks and cannot retain a previous group list.
#[derive(Default)]
pub(crate) struct Assertions(Mutex<Recent>);

#[derive(Default)]
struct Recent {
    by_sid: HashMap<String, Signed>,
    order: BTreeMap<u64, String>,
    counter: u64,
}
struct Signed {
    kid: String,
    claims: jose::ProxyAssertion,
    compact: String,
    used: u64,
}

impl Assertions {
    fn sign(
        &self,
        key: &jose::SigningKey,
        mut claims: jose::ProxyAssertion,
    ) -> Result<String, ApiError> {
        let now = claims.iat;
        {
            let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
            cache.counter = cache.counter.wrapping_add(1);
            let next = cache.counter;
            if let Some(entry) = cache.by_sid.get_mut(&claims.sid) {
                claims.iat = entry.claims.iat;
                if entry.kid == key.kid()
                    && entry.claims == claims
                    && (0..50).contains(&(now - claims.iat))
                {
                    let value = entry.compact.clone();
                    let previous = std::mem::replace(&mut entry.used, next);
                    cache.order.remove(&previous);
                    cache.order.insert(next, claims.sid);
                    return Ok(value);
                }
                claims.iat = now;
            }
        }
        let compact = jose::proxy_assertion(key, &claims).map_err(ApiError::internal)?;
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache.counter = cache.counter.wrapping_add(1);
        let used = cache.counter;
        cache.order.insert(used, claims.sid.clone());
        let added = Signed {
            kid: key.kid().to_string(),
            claims,
            compact: compact.clone(),
            used,
        };
        if let Some(old) = cache.by_sid.insert(added.claims.sid.clone(), added) {
            cache.order.remove(&old.used);
        }
        if cache.by_sid.len() > 4096
            && let Some((_, sid)) = cache.order.pop_first()
        {
            cache.by_sid.remove(&sid);
        }
        Ok(compact)
    }
}

/// Membership is read from the primary on each check. A removed role stops
/// granting access immediately, even when a cross-copy notification is late.
pub(super) async fn groups(
    conn: &mut AnyConnection,
    site: &Site,
    uid: i64,
    username: &str,
) -> Result<Option<Vec<String>>, ApiError> {
    let rule = &site.settings;
    if rule.everyone {
        return Ok(Some(Vec::new()));
    }
    if let Some(server) = &rule.server {
        let rows=sqlx::query("SELECT r.id,r.name FROM members m JOIN servers s ON s.name=m.server
            JOIN users u ON u.username=m.username
            LEFT JOIN user_roles ur ON ur.username=m.username AND ur.server=m.server
            LEFT JOIN roles r ON r.id=ur.role_id AND r.server=m.server AND (r.requires_totp=0 OR u.totp_at IS NOT NULL)
            WHERE m.server=$1 AND m.username=$2 AND u.uid=$3 AND COALESCE(s.password_hash,'')<>'!purging' ORDER BY r.position DESC,r.id")
            .bind(server).bind(username).bind(uid).fetch_all(&mut *conn).await?;
        let mut member = !rows.is_empty() && rule.roles.is_empty();
        let mut groups = Vec::new();
        for row in rows {
            if let Some(id) = row.try_get::<Option<i64>, _>("id")?
                && (rule.roles.is_empty() || rule.roles.contains(&id))
            {
                member = true;
                groups.push(row.try_get("name")?);
            }
        }
        if member {
            return Ok(Some(groups));
        }
    }
    if !rule.accounts.is_empty()
        && sqlx::query_scalar::<_, i64>(
            "SELECT uid FROM proxy_rule_accounts WHERE app_id=$1 AND uid=$2",
        )
        .bind(&site.app.id)
        .bind(uid)
        .fetch_optional(conn)
        .await?
        .is_some()
    {
        return Ok(Some(Vec::new()));
    }
    Ok(None)
}

fn original(headers: &HeaderMap, kind: ProxyKind) -> Option<(String, String)> {
    if kind == ProxyKind::Nginx {
        let method = field(headers, "x-original-method")?;
        axum::http::Method::from_bytes(method.as_bytes()).ok()?;
        let url = Url::parse(field(headers, "x-original-url")?).ok()?;
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let mut host = url.host_str()?.to_string();
        if let Some(port) = url.port() {
            host.push_str(&format!(":{port}"));
        }
        return Some((
            forward::canonical_host(&host),
            url[url::Position::BeforePath..url::Position::AfterQuery].to_string(),
        ));
    }
    let method = field(headers, "x-forwarded-method")?;
    axum::http::Method::from_bytes(method.as_bytes()).ok()?;
    if field(headers, "x-forwarded-proto")? != "https" {
        return None;
    }
    let uri = field(headers, "x-forwarded-uri")?;
    if !uri.starts_with('/') {
        return None;
    }
    Some((
        forward::canonical_host(field(headers, "x-forwarded-host")?),
        uri.to_string(),
    ))
}

async fn current(
    state: &AppState,
    site: &Site,
    request: &mut CheckRequest,
    raw: &str,
    issuer: &str,
) -> Result<Option<Identity>, ApiError> {
    let key = db::secret_key(raw);
    let now = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(now);
    let row=sqlx::query("SELECT u.*,COALESCE(u.profile_updated_at,u.created_at) AS updated_at,a.subject_group,a.subject_key_v,p.host,p.sid,p.grant_id,p.two_kinds,p.last_seen_at,t.sso_two_factor,t.amr AS sso_amr,
        tp.issued_at AS temp_issued_at,tp.expires_at AS temp_expires_at
        FROM proxy_sessions p JOIN users u ON u.uid=p.uid JOIN grants g ON g.id=p.grant_id AND g.kind='application' AND g.uid=u.uid AND g.app_id=p.app_id
        JOIN applications a ON a.id=p.app_id JOIN grant_sessions s ON s.sid=p.sid AND s.grant_id=g.id
        JOIN tokens t ON t.token=p.provider AND t.username=u.username LEFT JOIN temp_passwords tp ON tp.username=u.username
        WHERE p.key=$1 AND p.app_id=$2 AND p.expires_at>$3 AND p.last_seen_at>$4 AND s.ended_at IS NULL
        AND a.rev=$5 AND a.paused_at IS NULL AND a.deleted_at IS NULL AND g.revoked_at IS NULL
        AND (g.expires_at IS NULL OR g.expires_at>$3) AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
        AND t.created_at>=$6 AND (t.created_at>=$7 OR t.last_used_at>=$7)")
        .bind(&key).bind(&site.app.id).bind(now).bind(now-IDLE).bind(site.rev).bind(born).bind(used).fetch_optional(&db::reader(&state.db)).await?;
    let Some(row) = row else { return Ok(None) };
    let host: String = row.try_get("host")?;
    if site.app.cookie_domain.is_none() && host != request.host {
        return Ok(None);
    }
    let user = db::User::from_row(&row)?;
    let restricted = match two_factor::requirements::check(&state.db, &user, now).await {
        Ok(()) => crate::api::restricted(&state.db, &user, now).await,
        Err(error) if error.status().is_server_error() => return Err(error),
        Err(_) => true,
    };
    if restricted {
        sqlx::query("DELETE FROM proxy_sessions WHERE uid=$1")
            .bind(user.uid)
            .execute(&state.db)
            .await?;
        return Ok(None);
    }
    let two_kinds = row.try_get::<i64, _>("two_kinds")? != 0;
    request.cookie = Some(ProxyCookie {
        application_id: site.app.id.clone(),
        host,
        live: true,
        two_kinds,
    });
    let groups = if site.settings.everyone {
        Some(Vec::new())
    } else {
        groups(
            &mut *db::reader(&state.db).acquire().await?,
            site,
            user.uid,
            &user.username,
        )
        .await?
    };
    request.allowed = Some(groups.is_some());
    let Some(groups) = groups.filter(|_| !site.app.needs_two_factor || two_kinds) else {
        return Ok(None);
    };
    let snapshot = keys::current(state).await.map_err(ApiError::internal)?;
    let (sub, _, profile) =
        super::super::id_token::profile_for_grant(&row, &snapshot, issuer, true)
            .map_err(|_| not_found())?;
    let profile = profile.ok_or_else(not_found)?;
    let mut answer = Identity {
        username: profile.preferred_username,
        display: profile.name,
        sub,
        avatar: profile.picture,
        groups,
        assertion: String::new(),
    };
    if site.app.preset == Preset::Rchat {
        let key = snapshot
            .signing(jose::Alg::Rs256)
            .or_else(|| snapshot.signing(jose::Alg::Es256))
            .ok_or_else(not_found)?;
        answer.assertion = state.proxy_assertions.sign(
            key,
            jose::ProxyAssertion {
                iss: issuer.to_owned(),
                aud: site.app.id.clone(),
                sub: answer.sub.clone(),
                preferred_username: answer.username.clone(),
                name: answer.display.clone(),
                groups: answer.groups.clone(),
                iat: now,
                sid: row.try_get("sid")?,
            },
        )?;
    }
    if row.try_get::<i64, _>("last_seen_at")? <= now - 30 {
        sqlx::query("UPDATE proxy_sessions SET last_seen_at=$1 WHERE key=$2 AND last_seen_at<$1")
            .bind(now)
            .bind(&key)
            .execute(&state.db)
            .await?;
        sqlx::query("UPDATE grants SET last_used_at=$1 WHERE id=$2 AND (last_used_at IS NULL OR last_used_at<$1-300)").bind(now).bind(row.try_get::<i64,_>("grant_id")?).execute(&state.db).await?;
    }
    Ok(Some(answer))
}

pub(crate) async fn check(
    State(state): State<AppState>,
    Peer(peer): Peer,
    Path(kind): Path<String>,
    Query(input): Query<Start>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let refuse = || {
        tracing::warn!(
            "Forward auth check refused. Check the peer, application and host configuration"
        );
        Ok(page(None, Page::NotSetUp))
    };
    if !state.proxy.ready() || !peer.is_some_and(|ip| state.proxy.accepts(ip)) {
        return refuse();
    }
    let kind = match kind.as_str() {
        "nginx" => ProxyKind::Nginx,
        "traefik" => ProxyKind::Traefik,
        "caddy" => ProxyKind::Caddy,
        "envoy" => ProxyKind::Envoy,
        _ => return refuse(),
    };
    let Ok(internal) = host(&headers) else {
        return refuse();
    };
    let Some((host, uri)) = original(&headers, kind) else {
        return refuse();
    };
    let Some(site) = Site::lookup(&state, &host, Some(&internal))
        .await?
        .filter(|s| Some(&s.app.id) == input.application.as_ref())
    else {
        return refuse();
    };
    if site.app.paused
        || forward::proxy_path("/_rchat/proxy/auth/check", &internal, &site.app.hosts)
            != forward::Routed::Serve
    {
        return refuse();
    }
    let Ok(issuer) = client::issuer(&state, &headers).await else {
        return refuse();
    };
    let mut request = CheckRequest {
        kind,
        application_param: input.application,
        host,
        uri,
        proto: Proto::Https,
        wants_json: field(&headers, "accept").is_some_and(|value| {
            value
                .split(',')
                .any(|v| v.trim().starts_with("application/json"))
        }),
        cookie: None,
        allowed: None,
    };
    let identity = if let Some(raw) = site.cookie(&headers) {
        current(&state, &site, &mut request, raw, &issuer).await?
    } else {
        None
    };
    let answer = forward::check(std::slice::from_ref(&site.app), &request, || {
        identity.expect("a live and allowed session has a checked identity")
    });
    let response = match answer {
        // nginx auth_request expects 401 and exposes the upstream response
        // headers to its named error handler. JSON callers keep the 401.
        CheckAnswer::Unauthorized if request.kind == ProxyKind::Nginx && !request.wants_json => (
            StatusCode::UNAUTHORIZED,
            [(header::LOCATION, request.sign_in_url(&site.app))],
        )
            .into_response(),
        CheckAnswer::Unauthorized => StatusCode::UNAUTHORIZED.into_response(),
        CheckAnswer::Redirect { location } => {
            (StatusCode::FOUND, [(header::LOCATION, location)]).into_response()
        }
        CheckAnswer::Refused { page: reason } => page(Some(&site), reason),
        CheckAnswer::Ok { headers } => {
            let mut response = StatusCode::OK.into_response();
            for (key, value) in headers {
                response.headers_mut().insert(
                    header::HeaderName::from_bytes(key.as_bytes()).map_err(ApiError::internal)?,
                    HeaderValue::from_str(&value).map_err(ApiError::internal)?,
                );
            }
            response
        }
    };
    Ok(private(response))
}
