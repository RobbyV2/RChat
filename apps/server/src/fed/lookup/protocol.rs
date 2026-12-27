//! Signed endpoints. Authorize and charge the caller before decoding names or
//! touching guest content. Each service projects a small subset of local data.

use super::*;
use crate::api::access::{self, InviteView, Proof};
use axum::{
    Extension,
    body::Bytes,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::post,
};
use rchat_fed::{
    connect::ConnectError,
    invites::{Caller, WrongPasswords},
    registry::{self, Warmth},
};
use sqlx::Row;
use std::sync::{LazyLock, Mutex};

pub(in crate::fed) fn routes() -> Router<AppState> {
    let mut router = Router::new();
    for method in [PREVIEW, ICON, GET, AVATAR, SEARCH] {
        router = router.route(
            &format!("/fed{method}"),
            post(handle).layer(Extension(method)),
        );
    }
    router
}

fn busy(wait: i64) -> Response {
    let error = ConnectError::refused(pb::Refusal {
        reason: pb::RefusalReason::Busy as i32,
        ..Default::default()
    })
    .expect("valid refusal");
    (
        StatusCode::SERVICE_UNAVAILABLE,
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (header::RETRY_AFTER, wait.to_string()),
        ],
        error.to_json(),
    )
        .into_response()
}

async fn handle(
    State(state): State<AppState>,
    Extension(method): Extension<&'static str>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let origin = match incoming::authorize(&state, &headers, &body, method).await {
        Ok(origin) => origin,
        Err(e) => return e,
    };
    let host = origin.authority();
    let cold = match cold_host(&state, host).await {
        Ok(cold) => cold,
        Err(_) => return busy(30),
    };
    let (service, limit) = match method {
        PREVIEW | ICON => ("invites", 600),
        GET | AVATAR => ("profiles", 600),
        _ => ("directory", 120),
    };
    let domain = registry::budget_domain(host, cold);
    if let Err(wait) = cache::spend(&state, &format!("in:{service}:{domain}"), limit, 60).await {
        return busy(wait.as_secs_f64().ceil().max(1.0) as i64);
    }
    match answer(&state, method, host, cold, &body).await {
        Ok(Some(bytes)) => ([(header::CONTENT_TYPE, "application/proto")], bytes).into_response(),
        Ok(None) => incoming::invalid(&state, &origin, &headers, method).await,
        Err(_) => busy(30),
    }
}

pub(in crate::fed) async fn cold_host(state: &AppState, host: &str) -> sqlx::Result<bool> {
    let (writers, first, last): (i64, Option<i64>, Option<i64>) = sqlx::query_as(
        "SELECT COUNT(*),MIN(since),MAX(last_local) FROM fed_known_hosts WHERE host=$1",
    )
    .bind(host)
    .fetch_one(&state.db)
    .await?;
    let now = state.clock.unix();
    Ok(!registry::established(
        &Warmth {
            first_seen: first.unwrap_or(now),
            last_local: last,
            cooling_until: None,
            pin: None,
        },
        writers as usize,
        now,
        &Default::default(),
    ))
}

async fn answer(
    state: &AppState,
    method: &str,
    host: &str,
    cold: bool,
    body: &[u8],
) -> Result<Option<Vec<u8>>, ApiError> {
    const MAX: usize = 32 * 1024;
    let bytes = match method {
        PREVIEW => {
            let Ok(req) = pb::decode::<pb::PreviewRequest>(body, MAX) else {
                return Ok(None);
            };
            if !server_name(&req.server)
                || req.password.len() > MAX_SECRET
                || req.password.contains('\0')
            {
                return Ok(None);
            }
            let network = api::budget::client()
                .map(api::budget::wide)
                .map(|ip| ip.to_string())
                .unwrap_or_default();
            let caller = Caller {
                host: host.to_owned(),
                network,
                cold,
            };
            preview(state, &caller, req).await?.encode_to_vec()
        }
        GET => {
            let Ok(req) = pb::decode_ranged::<pb::GetRequest>(body, MAX) else {
                return Ok(None);
            };
            if !req.usernames.iter().all(|n| username(n)) {
                return Ok(None);
            }
            profiles(&state.db, host, &req.usernames)
                .await?
                .encode_to_vec()
        }
        AVATAR => {
            let Ok(req) = pb::decode_ranged::<pb::AvatarRequest>(body, MAX) else {
                return Ok(None);
            };
            if !username(&req.username) {
                return Ok(None);
            }
            let id = visible(&state.db, host, &[req.username])
                .await?
                .pop()
                .and_then(|p| p.image);
            let (mime, data) = image(&state.db, id.as_deref(), &req.sha256).await?;
            pb::AvatarResponse { mime, data }.encode_to_vec()
        }
        ICON => {
            let Ok(req) = pb::decode_ranged::<pb::IconRequest>(body, MAX) else {
                return Ok(None);
            };
            if !server_name(&req.server) {
                return Ok(None);
            }
            let id = if Settings::cached(&state.db).await.guests_enabled
                && cache::read(state, host, "icon_grant", &req.server)
                    .await?
                    .as_deref()
                    == Some(req.sha256.as_slice())
            {
                sqlx::query_scalar::<_,Option<String>>("SELECT icon_image FROM servers WHERE name=$1 AND COALESCE(password_hash,'')<>'!purging' AND COALESCE(join_mode,'')<>'closed'")
                 .bind(&req.server).fetch_optional(&state.db).await?.flatten()
            } else {
                None
            };
            let (mime, data) = image(&state.db, id.as_deref(), &req.sha256).await?;
            pb::IconResponse { mime, data }.encode_to_vec()
        }
        SEARCH => {
            let Ok(req) = pb::decode_ranged::<pb::SearchRequest>(body, MAX) else {
                return Ok(None);
            };
            if req.cursor.len() > MAX_CURSOR || req.query.contains('\0') {
                return Ok(None);
            }
            let Some(page) = search(state, &req).await? else {
                return Ok(None);
            };
            page.encode_to_vec()
        }
        _ => return Ok(None),
    };
    Ok(Some(bytes))
}

async fn image(db: &Db, id: Option<&str>, hash: &[u8]) -> Result<(String, Vec<u8>), ApiError> {
    if let Some(data) = cache::picture(db, id).await?
        && let Ok(mime) = rchat_fed::blobs::accept_blob(&hex::encode(hash), &data)
    {
        return Ok((mime.into(), data));
    }
    Ok(Default::default())
}

static TRIES: LazyLock<Mutex<(WrongPasswords, i64)>> = LazyLock::new(Default::default);

async fn preview(
    state: &AppState,
    caller: &Caller,
    req: pb::PreviewRequest,
) -> Result<pb::PreviewResponse, ApiError> {
    let db = &state.db;
    if !Settings::cached(db).await.guests_enabled {
        return Ok(Default::default());
    }
    let server = req.server.to_lowercase();
    let secret = req.password.trim();
    let key = format!("{}\n{server}", db::pool_key(db));
    if !secret.is_empty() {
        let mut attempts = TRIES.lock().unwrap_or_else(|e| e.into_inner());
        let now = state.clock.unix();
        if attempts.1 + 60 <= now {
            attempts.0.sweep(now);
            attempts.1 = now;
        }
        if !attempts.0.attempt(caller, &key, now) {
            return Ok(Default::default());
        }
    }
    let proof = Proof::peer_preview(PreviewPermit(()), secret);
    let view = access::resolve_invite(db, &server, None, &proof).await;
    if !secret.is_empty() {
        let refund = match &view {
            Ok(_) => true,
            Err(e) => e.failed() || e.status() == StatusCode::TOO_MANY_REQUESTS,
        };
        TRIES.lock().unwrap_or_else(|e| e.into_inner()).0.result(
            caller,
            &key,
            refund,
            state.clock.unix(),
        );
    }
    let view = match view {
        Ok(InviteView::Open(access))
            if access.lite().join_mode != JoinMode::Closed
                && access.lite().joins_paused.is_none() =>
        {
            InviteView::Open(access)
        }
        Err(e) if e.failed() => return Err(e),
        _ => return Ok(Default::default()),
    };
    let card = servers::card_of(state, db, view, true, true, None).await?;
    let icon_sha256 = cache::picture_hash(db, card.server.icon_image.as_deref()).await?;
    if !icon_sha256.is_empty() {
        // Icon requests contain no password. Bind this short grant to the
        // authenticated peer, the exact server, and its current picture.
        cache::store(state, &caller.host, "icon_grant", &server, &icon_sha256, 30).await?;
    }
    let local = state
        .instance
        .public_url
        .as_ref()
        .map(|url| url.authority())
        .unwrap_or_default();
    let mut invite = pb::InvitePreview {
        server: card.server.name,
        name: card.server.display_name,
        description: card.server.description.unwrap_or_default(),
        icon_sha256,
        members: count(card.member_count),
        online: count(card.online_count),
        status: if card.server.has_password {
            pb::InviteStatus::Password
        } else {
            pb::InviteStatus::Open
        } as i32,
        password_expires_at: card.password_expires_at.unwrap_or_default(),
        password_uses_left: count(card.password_uses_left.unwrap_or_default()),
        ..Default::default()
    };
    // v1 has no sensitive label or reveal revision. Do not export those messages.
    if !card.preview_sensitive {
        invite.preview_channel = card.preview_channel.unwrap_or_default();
        invite.preview = card
            .preview
            .into_iter()
            .filter(|m| {
                m.e2ee.is_none()
                    && !m.unreadable
                    && !m.forward.as_ref().is_some_and(|copy| copy.origin_sensitive)
                    && (card.server.members_visible || !matches!(m.kind.as_str(), "join" | "leave"))
            })
            .map(|m| pb::PreviewMessage {
                author: format!("{}@{local}", m.author.username),
                display_name: m.author.display_name,
                text: m.content,
                ts: m.created_at,
            })
            .collect();
    }
    Ok(pb::PreviewResponse {
        found: true,
        invite: Some(invite),
    })
}

struct Visible {
    profile: pb::Profile,
    image: Option<String>,
}

async fn visible(db: &Db, host: &str, names: &[String]) -> sqlx::Result<Vec<Visible>> {
    if names.is_empty() {
        return Ok(vec![]);
    }
    let sql = format!(
        "SELECT u.username,u.display_name,u.avatar_image,u.avatar_color,
        COALESCE(u.profile_updated_at,u.created_at) AS updated_at
        FROM users u LEFT JOIN privacy p ON p.username=u.username
        WHERE u.username IN ({}) AND u.password_hash<>'!purging' AND u.suspended_at IS NULL AND
        (p.profile_remote='everyone' OR (COALESCE(p.profile_remote,'known')='known' AND
        EXISTS(SELECT 1 FROM fed_known_hosts k WHERE k.username=u.username AND k.host=$1)))
        ORDER BY u.username",
        api::placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(host);
    for name in names {
        query = query.bind(name.to_lowercase());
    }
    let mut out = Vec::new();
    for row in query.fetch_all(db).await? {
        out.push(Visible {
            image: row.try_get("avatar_image")?,
            profile: pb::Profile {
                username: row.try_get("username")?,
                display_name: row.try_get("display_name")?,
                identicon_bg: row
                    .try_get::<Option<String>, _>("avatar_color")?
                    .unwrap_or_default(),
                updated_at: row.try_get("updated_at")?,
                avatar_sha256: vec![],
            },
        });
    }
    Ok(out)
}

async fn profiles(db: &Db, host: &str, names: &[String]) -> Result<pb::GetResponse, ApiError> {
    let mut profiles = Vec::new();
    for Visible { mut profile, image } in visible(db, host, names).await? {
        profile.avatar_sha256 = cache::picture_hash(db, image.as_deref()).await?;
        profiles.push(profile);
    }
    Ok(pb::GetResponse { profiles })
}

async fn search(
    state: &AppState,
    req: &pb::SearchRequest,
) -> Result<Option<pb::SearchResponse>, ApiError> {
    let db = &state.db;
    let settings = Settings::cached(db).await;
    let mut page = pb::SearchResponse::default();
    if !settings.guests_enabled || !settings.server_search {
        return Ok(Some(page));
    }
    let (members, name) = if req.cursor.is_empty() {
        (i64::MAX, String::new())
    } else {
        let Ok(cursor) = serde_json::from_slice::<(i64, String)>(&req.cursor) else {
            return Ok(None);
        };
        if cursor.0 < 0 || !server_name(&cursor.1) {
            return Ok(None);
        }
        cursor
    };
    let q = req.query.trim().to_lowercase();
    let fuzzy = api::admin::is_fuzzy(&q);
    let sql = format!(
        "SELECT s.name,s.display_name,s.description,s.icon_image,s.member_count FROM servers s
        WHERE s.listed<>0 AND s.password_hash IS NULL AND {}
        AND (lower(s.name) LIKE $1 ESCAPE '\\' OR lower(s.display_name) LIKE $1 ESCAPE '\\')
        AND (s.member_count<$2 OR (s.member_count=$2 AND s.name>$3))
        ORDER BY s.member_count DESC,s.name LIMIT 51",
        access::Reading::now(db).await.readable_sql()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(api::admin::like_pattern(&q, fuzzy))
        .bind(members)
        .bind(name)
        .fetch_all(db)
        .await?;
    for row in rows {
        if page.servers.len() == PAGE {
            let last = page.servers.last().expect("full page");
            page.next =
                serde_json::to_vec(&(last.members, &last.server)).map_err(ApiError::internal)?;
            break;
        }
        let server: String = row.try_get("name")?;
        let name: String = row.try_get("display_name")?;
        if !api::admin::name_hit(&q, fuzzy, &server, &name) {
            continue;
        }
        let image: Option<String> = row.try_get("icon_image")?;
        page.servers.push(pb::DirectoryServer {
            online: count(state.hub.online_count(&server)),
            members: count(row.try_get("member_count")?),
            server,
            name,
            description: row
                .try_get::<Option<String>, _>("description")?
                .unwrap_or_default(),
            icon_sha256: cache::picture_hash(db, image.as_deref()).await?,
        });
    }
    Ok(Some(page))
}
