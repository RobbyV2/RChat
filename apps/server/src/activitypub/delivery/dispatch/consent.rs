use super::*;

impl Job {
    /// A lease, exact account and current inbox must all still exist. This
    /// check is repeated after any slow work needed to render the object.
    async fn recipient(&self, db: &Db, now: i64) -> Result<Option<RemoteActor>, ApiError> {
        let row = sqlx::query(
            "SELECT a.id,a.host,a.username,a.name,a.inbox,a.key_id,a.public_key
             FROM ap_deliveries d JOIN users u ON u.uid=d.local_uid AND u.username=d.username
             JOIN ap_actors a ON a.id=d.remote AND a.host=d.host
             WHERE d.id=$1 AND d.leased_by=$2 AND d.lease_until>$3 AND d.expires_at>$3
               AND u.uid=$4 AND u.username=$5 AND u.suspended_at IS NULL
               AND u.password_hash<>'!purging'
               AND NOT EXISTS(SELECT 1 FROM ap_moderation m
                              WHERE m.local_uid=u.uid AND m.remote=a.id AND m.kind='block')
               AND (d.post IS NULL OR EXISTS(
                    SELECT 1 FROM ap_publications p JOIN ap_follows f ON f.local_uid=p.uid
                    WHERE p.post=d.post AND p.activity=d.activity
                      AND (p.kind=d.kind OR (p.kind='Update' AND d.kind='Create'))
                      AND p.uid=u.uid AND p.username=u.username AND f.remote=a.id
                      AND f.direction='in' AND f.state='accepted' AND f.activity=d.follow_id
                      AND (p.kind='Delete' OR EXISTS(
                           SELECT 1 FROM profile_posts s JOIN profile_post_publications g ON g.post_id=s.id
                           WHERE s.id=p.post AND s.author_uid=u.uid AND s.author=u.username
                             AND s.audience='public' AND g.activitypub=1))))",
        )
        .bind(self.id)
        .bind(&self.lease)
        .bind(now)
        .bind(self.uid)
        .bind(&self.username)
        .fetch_optional(db)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let peer = RemoteActor {
            id: row.try_get("id")?,
            host: row.try_get("host")?,
            username: row.try_get("username")?,
            name: row.try_get("name")?,
            inbox: row.try_get("inbox")?,
            key_id: row.try_get("key_id")?,
            public_key: row.try_get("public_key")?,
        };
        Ok(
            (peer.id == self.remote && peer.host == self.host && same_origin(&peer))
                .then_some(peer),
        )
    }

    async fn publication(
        &self,
        state: &AppState,
        post: i64,
        base: &str,
        sender: &str,
    ) -> Result<Option<Value>, ApiError> {
        use time::{OffsetDateTime, format_description::well_known::Rfc3339};
        let Some((at, kind)) = sqlx::query_as::<_, (i64, String)>(
            "SELECT updated_at,kind FROM ap_publications WHERE post=$1 AND uid=$2 AND activity=$3",
        )
        .bind(post)
        .bind(self.uid)
        .bind(&self.activity)
        .fetch_optional(&state.db)
        .await?
        else {
            return Ok(None);
        };
        // One revision can reach different followers as different activities.
        let suffix = match (kind.as_str(), self.kind.as_str()) {
            ("Update", "Create") => queue::CREATE_SUFFIX,
            (published, queued) if published == queued => "",
            _ => return Ok(None),
        };
        let date = OffsetDateTime::from_unix_timestamp(at)
            .ok()
            .and_then(|t| t.format(&Rfc3339).ok());
        let target = if self.kind == "Delete" {
            json!({"type":"Tombstone","id":object(base,post),"formerType":"Note","deleted":date})
        } else {
            let Some(current) = local::post(state, &self.username, post).await? else {
                return Ok(None);
            };
            publish::note(base, &self.username, &current)
        };
        Ok(Some(json!({
            "@context":"https://www.w3.org/ns/activitystreams",
            "type":self.kind, "id":format!("{sender}/activities/{}{suffix}", self.activity),
            "actor":sender, "published":date, "to":[PUBLIC],
            "cc":[format!("{sender}/followers")], "object":target,
        })))
    }

    /// The activity id binds a particular interaction, even if the user
    /// later repeats the same action on the same object.
    async fn current(&self, state: &AppState, value: &Value) -> Result<bool, ApiError> {
        let object = &value["object"];
        let subject = id(object)?;
        let db = &state.db;
        let check = match self.kind.as_str() {
            "Follow" if subject == self.remote => sqlx::query(
                "SELECT 1 FROM ap_follows WHERE local_uid=$1 AND remote=$2 AND activity=$3
                 AND direction='out' AND state='pending'",
            )
            .bind(self.uid)
            .bind(&self.remote)
            .bind(&self.activity),
            "Accept" => sqlx::query(
                "SELECT 1 FROM ap_follows WHERE local_uid=$1 AND remote=$2 AND activity=$3
                 AND direction='in' AND state='accepted'",
            )
            .bind(self.uid)
            .bind(&self.remote)
            .bind(subject),
            "Undo" => sqlx::query(
                "SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM ap_follows
                     WHERE local_uid=$1 AND remote=$2 AND activity=$3 AND direction='out')
                 AND NOT EXISTS(SELECT 1 FROM ap_reactions
                     WHERE local_uid=$1 AND remote=$2 AND activity=$3 AND direction='out')",
            )
            .bind(self.uid)
            .bind(&self.remote)
            .bind(subject),
            "Delete" => {
                sqlx::query("SELECT 1 WHERE NOT EXISTS(SELECT 1 FROM ap_replies WHERE id=$1)")
                    .bind(subject)
            }
            "Create" | "Like" | "Announce" => {
                let target = if self.kind == "Create" {
                    id(&object["inReplyTo"])?
                } else {
                    subject
                };
                let Some(user) = db::get_user(db, &self.username).await? else {
                    return Ok(false);
                };
                // Reuse the client's feed and relationship checks, including
                // muted announcers, blocked origins and deleted source posts.
                if user.uid != self.uid
                    || api::allowed(
                        client::reportable(state, &user, &self.remote, Some(target)).await,
                    )?
                    .is_none()
                {
                    return Ok(false);
                }
                if self.kind == "Create" {
                    sqlx::query(
                        "SELECT 1 FROM ap_replies WHERE local_uid=$1 AND remote=$2
                         AND activity=$3 AND object=$4 AND id=$5 AND username=$6",
                    )
                    .bind(self.uid)
                    .bind(&self.remote)
                    .bind(&self.activity)
                    .bind(target)
                    .bind(subject)
                    .bind(&self.username)
                } else {
                    sqlx::query(
                        "SELECT 1 FROM ap_reactions WHERE local_uid=$1 AND remote=$2
                         AND activity=$3 AND object=$4 AND kind=$5 AND direction='out'",
                    )
                    .bind(self.uid)
                    .bind(&self.remote)
                    .bind(&self.activity)
                    .bind(target)
                    .bind(&self.kind)
                }
            }
            _ => return Ok(false),
        };
        Ok(check.fetch_optional(db).await?.is_some())
    }

    async fn permitted(&self, state: &AppState) -> Result<bool, ApiError> {
        if !policy::host_allowed(state, &self.host, false).await? {
            return Ok(false);
        }
        if self.withdrawal() {
            return Ok(true);
        }
        let Some(p) = api::allowed(social_policy::author(state, &self.username).await)? else {
            return Ok(false);
        };
        if !(p.activitypub
            && p.activitypub_publish
            && p.profile_posts
            && p.public_posts
            && p.guest_posts
            && p.post_follows)
        {
            return Ok(false);
        }
        if !policy::actor_allowed(state, &self.username).await? {
            return Ok(false);
        }
        if self.post.is_some() {
            return Ok(true);
        }
        let interaction = match self.kind.as_str() {
            "Follow" | "Accept" => true,
            "Create" => p.social_feed && p.post_replies,
            "Like" => p.social_feed && p.post_favorites,
            "Announce" => p.social_feed && p.post_boosts,
            _ => false,
        };
        Ok(interaction && p.activitypub_receive)
    }

    pub(super) async fn authorized(
        &self,
        state: &AppState,
    ) -> Result<Option<RemoteActor>, ApiError> {
        if !self.permitted(state).await? {
            return Ok(None);
        }
        if self.post.is_none() {
            let sender = actor(&origin(state)?, &self.username);
            let payload = self.payload.as_deref().ok_or_else(invalid)?;
            let value: Value = serde_json::from_slice(payload).map_err(|_| invalid())?;
            if value["actor"] != sender
                || value["type"] != self.kind
                || value["id"] != self.activity
                || !self.activity.starts_with(&format!("{sender}/activities/"))
                || !self.current(state, &value).await?
            {
                return Ok(None);
            }
        }
        self.recipient(&state.db, state.clock.unix()).await
    }

    pub(super) async fn prepare(
        &self,
        state: &AppState,
    ) -> Result<Option<(RemoteActor, Vec<u8>)>, ApiError> {
        let body = if let Some(post) = self.post {
            let base = origin(state)?;
            let sender = actor(&base, &self.username);
            let Some(value) = self.publication(state, post, &base, &sender).await? else {
                return Ok(None);
            };
            serde_json::to_vec(&value).map_err(ApiError::internal)?
        } else {
            self.payload.clone().ok_or_else(invalid)?
        };
        Ok(self.authorized(state).await?.map(|peer| (peer, body)))
    }
}
