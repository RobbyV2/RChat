//! ActivityPub deliveries are scoped to one local account. Trust an actor
//! only after verifying its document key over the original HTTP request.
//! Never resolve an object, recipient, context or attachment over the network.
use super::*;
use crate::{
    api::{Settings, SettingsExt},
    limits::bucket::{Keyed, Policy as Budget},
};
use axum::{
    extract::{DefaultBodyLimit, OriginalUri},
    http::header,
};
use std::sync::LazyLock;
use tokio::time::Instant;
use wire::{Action, Activity, Note, Target};

mod posts;
mod relations;
#[cfg(test)]
mod tests;
mod text;
mod wire;

const BODY_MAX: usize = 128 * 1024;
static INBOUND: LazyLock<Keyed> = LazyLock::new(|| Keyed::new(Budget::per_minute(120, 600), 16384));

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/ap/users/{username}/inbox",
        post(receive).layer(DefaultBodyLimit::max(BODY_MAX)),
    )
}

fn unauthorized() -> ApiError {
    ApiError::spec(StatusCode::UNAUTHORIZED, "Invalid ActivityPub signature.")
}

/// Check the external destination as well as the signature. A signature
/// over the same path on a different instance is not addressed to us.
fn destination(base: &str, local: &str, uri: &Uri, headers: &HeaderMap) -> Result<(), ApiError> {
    let expected = base.strip_prefix("https://").ok_or_else(not_found)?;
    let mut hosts = headers.get_all(header::HOST).iter();
    let host = hosts
        .next()
        .map(|h| h.to_str().map_err(|_| invalid()))
        .transpose()?;
    let authority = uri.authority().map(|a| a.as_str());
    if hosts.next().is_some()
        || host.or(authority).is_none()
        || [host, authority]
            .into_iter()
            .flatten()
            .any(|h| !h.eq_ignore_ascii_case(expected))
        || uri.scheme_str().is_some_and(|s| s != "https")
        || format!("{base}{}", uri.path()) != format!("{local}/inbox")
    {
        return Err(not_found());
    }
    let mut types = headers.get_all(header::CONTENT_TYPE).iter();
    let mut parts = types
        .next()
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .split(';');
    let mime = parts.next().unwrap_or_default().trim();
    let linked = mime.eq_ignore_ascii_case("application/ld+json")
        && parts.any(|p| {
            p.split_once('=').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("profile")
                    && value
                        .trim()
                        .trim_matches('"')
                        .split_ascii_whitespace()
                        .any(|v| v == "https://www.w3.org/ns/activitystreams")
            })
        });
    if types.next().is_some() || !(mime.eq_ignore_ascii_case("application/activity+json") || linked)
    {
        return Err(ApiError::spec(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Expected an ActivityStreams document.",
        ));
    }
    Ok(())
}

async fn receive(
    State(state): State<AppState>,
    Path(username): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<StatusCode, ApiError> {
    let base = origin(&state)?;
    let local = actor(&base, &username);
    destination(&base, &local, &uri, &headers)?;
    let key = signatures::key_id(&headers).map_err(|_| unauthorized())?;
    let value = wire::decode(&body)?;
    let activity = Activity::parse(&value, &base, &local, state.clock.unix())?;
    if key
        .split_once('#')
        .is_none_or(|(owner, fragment)| owner != activity.actor || fragment.is_empty())
    {
        return Err(unauthorized());
    }
    INBOUND
        .try_take(
            &format!("{}\n{}", db::pool_key(&state.db), activity.host),
            1.0,
            Instant::now(),
        )
        .map_err(|wait| {
            ApiError::rate("Too many ActivityPub deliveries.", Some(wait.as_secs() + 1))
        })?;
    if !policy::enabled(&state).await?
        || !policy::host_allowed(&state, &activity.host, true).await?
    {
        return Err(not_found());
    }
    let uid = account(&state, &username).await?;
    let prefs = social_policy::author(&state, &username).await?;
    if !activity.action.permitted(&prefs)
        || (!activity.action.withdrawal()
            && relations::blocked(&mut *state.db.acquire().await?, uid, &activity.actor).await?)
    {
        return Err(not_found());
    }
    let peer = transport::actor_by_id(&state, &activity.actor, false).await?;
    let now = state.clock.unix();
    if peer.id != activity.actor || peer.host != activity.host || peer.key_id != key {
        return Err(unauthorized());
    }
    signatures::verify(&Method::POST, &uri, &headers, &body, &peer, now)
        .map_err(|_| unauthorized())?;
    let incoming = Incoming {
        username,
        uid,
        local,
        base,
        peer,
        activity,
        now,
    };
    Box::pin(incoming.apply(&state)).await?;
    Ok(StatusCode::ACCEPTED)
}

impl Action {
    fn withdrawal(&self) -> bool {
        matches!(
            self,
            Self::Undo { .. } | Self::Delete(_) | Self::Answer { accept: false, .. }
        )
    }

    fn target(&self) -> Option<&Target> {
        match self {
            Self::Post { note, .. } => note.reply.as_ref(),
            Self::Reaction { target, .. } => Some(target),
            _ => None,
        }
    }

    fn exposes_local(&self) -> bool {
        matches!(self, Self::Follow | Self::Answer { accept: true, .. })
            || self.target().is_some_and(|t| t.local.is_some())
    }

    fn permitted(&self, p: &social_policy::SocialPolicy) -> bool {
        if self.withdrawal() {
            return true;
        }
        if !p.profile_posts
            || !p.activitypub
            || !p.activitypub_receive
            || (self.exposes_local() && !(p.public_posts && p.guest_posts && p.activitypub_publish))
        {
            return false;
        }
        match self {
            Self::Follow | Self::Answer { .. } => p.post_follows,
            Self::Post { note, .. } => {
                p.social_feed && p.post_follows && (note.reply.is_none() || p.post_replies)
            }
            Self::Reaction { kind: "Like", .. } => p.post_favorites,
            Self::Reaction { target, .. } => {
                p.post_boosts && (target.local.is_some() || (p.social_feed && p.post_follows))
            }
            Self::Delete(_) | Self::Undo { .. } => true,
        }
    }
}

struct Incoming {
    username: String,
    uid: i64,
    local: String,
    base: String,
    peer: RemoteActor,
    activity: Activity,
    now: i64,
}

impl Incoming {
    async fn apply(&self, state: &AppState) -> Result<(), ApiError> {
        let peer = &self.peer;
        let action = &self.activity.action;
        if self.uid <= 0
            || self.activity.actor != peer.id
            || self.activity.host != peer.host
            || !policy::host_allowed(state, &peer.host, true).await?
            || (action.exposes_local() && !policy::actor_allowed(state, &self.username).await?)
        {
            return Err(not_found());
        }
        if let Some(target) = action.target() {
            if let Some(id) = target.local {
                if local::post(state, &self.username, id)
                    .await?
                    .is_none_or(|post| post.id != id)
                {
                    return Err(not_found());
                }
            } else {
                let url = wire::iri(&target.id)?;
                if !policy::host_allowed(state, url.authority(), true).await? {
                    return Err(not_found());
                }
            }
        }
        if let Action::Post { note, .. } = action {
            let settings = Settings::cached(&state.db).await;
            api::text::Text::screened(&settings, note.body.clone())?;
        }
        // No network request or second connection while holding a writer.
        // Serialize per recipient and actor, rechecking both identities
        // after discovery and before reserving the activity id.
        let mut tx = db::begin_write(&state.db).await?;
        let user = sqlx::query(
            "UPDATE users SET username=username WHERE username=$1 AND uid=$2
            AND suspended_at IS NULL AND password_hash<>'!purging'",
        )
        .bind(&self.username)
        .bind(self.uid)
        .execute(&mut *tx)
        .await?;
        if user.rows_affected() != 1 {
            return Err(not_found());
        }
        let prefs = social_policy::author_in(&mut tx, &self.username).await?;
        if !action.permitted(&prefs)
            || (!action.withdrawal() && relations::blocked(&mut tx, self.uid, &peer.id).await?)
        {
            return Err(not_found());
        }
        let actor = sqlx::query(
            "UPDATE ap_actors SET fetched_at=fetched_at WHERE id=$1 AND host=$2
            AND key_id=$3 AND public_key=$4 AND inbox=$5",
        )
        .bind(&peer.id)
        .bind(&peer.host)
        .bind(&peer.key_id)
        .bind(&peer.public_key)
        .bind(&peer.inbox)
        .execute(&mut *tx)
        .await?;
        if actor.rows_affected() != 1 {
            return Err(unauthorized());
        }
        if !self.reserve(&mut tx).await? {
            return Ok(());
        }
        if let Some(target) = action.target() {
            posts::target(&mut tx, self, target).await?;
        }
        match action {
            Action::Follow => relations::follow(&mut tx, self).await?,
            Action::Answer { follow, accept } => {
                relations::answer(&mut tx, self, follow, *accept).await?
            }
            Action::Undo { activity, embedded } => {
                relations::undo(&mut tx, self, activity, embedded.as_ref()).await?
            }
            Action::Post { note, update } => posts::store(&mut tx, self, note, *update).await?,
            Action::Delete(post) => posts::remove(&mut tx, self, post).await?,
            Action::Reaction { target, kind } => {
                relations::react(&mut tx, self, target, kind).await?
            }
        }
        tx.commit().await?;
        Ok(())
    }

    async fn reserve(&self, tx: &mut AnyConnection) -> Result<bool, ApiError> {
        let prior: Option<String> =
            sqlx::query_scalar("SELECT actor FROM ap_received WHERE local_uid=$1 AND activity=$2")
                .bind(self.uid)
                .bind(&self.activity.id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(actor) = prior {
            return if actor == self.peer.id {
                Ok(false)
            } else {
                Err(invalid())
            };
        }
        // Never evict ids inside the signature freshness window to make
        // room for more traffic. Reserve a separate margin for removals.
        sqlx::query("DELETE FROM ap_received WHERE local_uid=$1 AND received_at<$2")
            .bind(self.uid)
            .bind(self.now - 7 * 86400)
            .execute(&mut *tx)
            .await?;
        let cap = if self.activity.action.withdrawal() {
            16384_i64
        } else {
            15360
        };
        let n = sqlx::query(
            "INSERT INTO ap_received(local_uid,activity,actor,received_at)
            SELECT $1,$2,$3,$4 WHERE (SELECT COUNT(*) FROM ap_received WHERE local_uid=$1)<$5
            ON CONFLICT DO NOTHING",
        )
        .bind(self.uid)
        .bind(&self.activity.id)
        .bind(&self.peer.id)
        .bind(self.now)
        .bind(cap)
        .execute(tx)
        .await?
        .rows_affected();
        if n != 1 {
            return Err(full());
        }
        Ok(true)
    }
}

fn full() -> ApiError {
    ApiError::rate("This ActivityPub inbox is full.", Some(3600))
}
