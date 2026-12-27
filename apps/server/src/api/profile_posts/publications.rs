//! Public discovery is opt-in at publication. A reader, link, follow or
//! preference change cannot enroll an older post in a new delivery channel.
use std::collections::HashMap;

use axum::http::{HeaderMap, StatusCode};
use sqlx::{AnyConnection, Row};

use super::{
    ApiError, AppState, ProfilePost, ProfilePostAudience, ProfilePostQuery, User, check_profile,
    enrich, not_found, require_guest_ok, store,
};
use crate::api::{
    access::{Caller, Proof, seen_among},
    placeholders, row_user_ref,
    social_feed::FeedKind,
    social_policy,
};
use crate::crypt::copies;

#[derive(Clone, Copy, Default)]
pub(super) struct Grants {
    pub recommend: bool,
    pub activitypub: bool,
    pub remote: bool,
}

impl Grants {
    pub async fn previous(conn: &mut AnyConnection, id: i64) -> Result<Option<Self>, ApiError> {
        let row:Option<(i64,i64,i64)> = sqlx::query_as("SELECT recommend,activitypub,native_export FROM profile_post_publications WHERE post_id=$1")
            .bind(id).fetch_optional(conn).await?;
        Ok(row.map(|(r, a, n)| Self {
            recommend: r != 0,
            activitypub: a != 0,
            remote: n != 0,
        }))
    }

    pub async fn apply(
        self,
        conn: &mut AnyConnection,
        me: &User,
        post: &mut ProfilePost,
        previous: Option<Self>,
        is_new: bool,
        at: i64,
    ) -> Result<(), ApiError> {
        let public = post.audience == ProfilePostAudience::Public;
        let old = previous.unwrap_or_default();
        let policy = social_policy::author_in(conn, &me.username).await?;
        if !policy.profile_posts || (public && !policy.public_posts) {
            return Err(ApiError::profile_off(
                "Public posting is unavailable",
                "public_posts",
            ));
        }
        if self.recommend || self.activitypub || self.remote {
            if !public || !policy.guest_posts {
                return Err(ApiError::invalid(
                    "Sharing requires a public post visible to guests",
                    "audience",
                ));
            }
            if !is_new
                && ((self.activitypub && !old.activitypub)
                    || (self.remote && !old.remote)
                    || (self.recommend && !old.recommend))
            {
                return Err(ApiError::invalid(
                    "Choose sharing when publishing a new post",
                    "audience",
                ));
            }
            if self.recommend && !policy.recommend_posts {
                return Err(ApiError::profile_off(
                    "Post recommendations are unavailable",
                    "recommend_posts",
                ));
            }
            if self.activitypub && !(policy.activitypub && policy.activitypub_publish) {
                return Err(ApiError::profile_off(
                    "ActivityPub publication is unavailable",
                    "activitypub",
                ));
            }
        }
        if public && policy.guest_posts && (is_new || previous.is_some()) {
            sqlx::query("INSERT INTO profile_post_publications(post_id,recommend,activitypub,native_export)
              VALUES($1,$2,$3,$4) ON CONFLICT(post_id) DO UPDATE SET recommend=excluded.recommend,activitypub=excluded.activitypub,native_export=excluded.native_export")
              .bind(post.id).bind(i64::from(self.recommend)).bind(i64::from(self.activitypub)).bind(i64::from(self.remote))
              .execute(&mut *conn).await?;
        } else {
            sqlx::query("DELETE FROM profile_post_publications WHERE post_id=$1")
                .bind(post.id)
                .execute(&mut *conn)
                .await?;
        }
        post.recommend = self.recommend;
        post.remote = self.remote;
        post.activitypub = self.activitypub;
        if self.remote && is_new {
            super::remote::publish(conn, me, post, true).await?;
        } else if old.remote && !self.remote {
            super::remote::revoke(conn, post.id).await?;
        }
        if old.activitypub || self.activitypub {
            let change = if !self.activitypub {
                "delete"
            } else if is_new {
                "create"
            } else {
                "update"
            };
            crate::activitypub::changed(conn, &me.username, post.id, change, at).await?;
        }
        Ok(())
    }
}

// Publication consent belongs to the author. Do not disclose it to readers.
pub(super) async fn own_grants(
    state: &AppState,
    me: &User,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    let mut own: HashMap<i64, &mut ProfilePost> = posts
        .iter_mut()
        .filter(|p| p.author.username == me.username)
        .map(|p| (p.id, p))
        .collect();
    if own.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "SELECT post_id,recommend,activitypub,native_export FROM profile_post_publications WHERE post_id IN ({})",
        placeholders(1, own.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in own.keys() {
        query = query.bind(*id);
    }
    for row in query.fetch_all(&state.db).await? {
        if let Some(p) = own.get_mut(&row.try_get::<i64, _>(0)?) {
            p.recommend = row.try_get::<i64, _>(1)? != 0;
            p.activitypub = row.try_get::<i64, _>(2)? != 0;
            p.remote = row.try_get::<i64, _>(3)? != 0;
        }
    }
    Ok(())
}

async fn summary(
    state: &AppState,
    viewer: Option<&User>,
    id: i64,
    public: bool,
) -> Result<ProfilePost, ApiError> {
    let public = public || viewer.is_none();
    require_guest_ok(&state.db, if public { None } else { viewer }).await?;
    let author = sqlx::query_scalar::<_,String>("SELECT p.author FROM profile_posts p JOIN users u ON p.author_uid=u.uid AND p.author=u.username WHERE p.id=$1 AND u.suspended_at IS NULL AND u.password_hash <> '!purging'")
        .bind(id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let headers = HeaderMap::new();
    let context = (!public).then_some((&headers, None));
    let access = check_profile(state, viewer, &author, context).await?;
    let mut page = store::page(&state.db, &access, &ProfilePostQuery::default(), Some(id)).await?;
    page.posts.pop().ok_or_else(not_found)
}

pub(super) async fn visible_summary(
    state: &AppState,
    viewer: Option<&User>,
    id: i64,
) -> Result<ProfilePost, ApiError> {
    summary(state, viewer, id, false).await
}

pub(super) async fn public_item(
    state: &AppState,
    viewer: Option<&User>,
    id: i64,
) -> Result<ProfilePost, ApiError> {
    let post = summary(state, viewer, id, true).await?;
    if viewer.is_some() {
        check_profile(
            state,
            viewer,
            &post.author.username,
            Some((&HeaderMap::new(), None)),
        )
        .await?;
    }
    if post.audience != ProfilePostAudience::Public {
        return Err(not_found());
    }
    Ok(post)
}

pub(crate) async fn publication(
    state: &AppState,
    username: &str,
    id: i64,
) -> Result<Option<ProfilePost>, ApiError> {
    let policy = social_policy::author(state, username).await?;
    if !(policy.profile_posts
        && policy.public_posts
        && policy.guest_posts
        && policy.activitypub
        && policy.activitypub_publish)
    {
        return Ok(None);
    }
    let mut post = match public_item(state, None, id).await {
        Ok(p) if p.author.username == username => p,
        Ok(_) => return Ok(None),
        Err(e)
            if matches!(
                e.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN | StatusCode::NOT_FOUND
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    enrich(state, None, std::slice::from_mut(&mut post)).await?;
    let ok=sqlx::query("SELECT 1 FROM profile_post_publications g JOIN profile_posts p ON p.id=g.post_id WHERE g.post_id=$1 AND p.author=$2 AND p.audience='public' AND g.activitypub=1 AND NOT EXISTS(SELECT 1 FROM profile_post_replies r WHERE r.post_id=p.id) AND COALESCE(p.edited_at,p.created_at)=$3")
        .bind(id).bind(username).bind(post.edited_at.unwrap_or(post.created_at)).fetch_optional(&state.db).await?;
    Ok(ok.map(|_| post))
}

// A page contains public posts only. A signed-in reader must also pass
// ordinary visibility and both directions of the block check. Batch by
// author and use a bounded keyset walk rather than a site-wide scan.
pub(crate) async fn candidates(
    state: &AppState,
    viewer: Option<&User>,
    before: Option<i64>,
    limit: i64,
    mode: FeedKind,
) -> Result<Vec<ProfilePost>, ApiError> {
    candidate_page(state, viewer, before, limit, mode, false).await
}

pub(super) async fn searchable(
    state: &AppState,
    viewer: Option<&User>,
    before: Option<i64>,
    limit: i64,
) -> Result<Vec<ProfilePost>, ApiError> {
    candidate_page(state, viewer, before, limit, FeedKind::Local, true).await
}

async fn candidate_page(
    state: &AppState,
    viewer: Option<&User>,
    before: Option<i64>,
    limit: i64,
    mode: FeedKind,
    search: bool,
) -> Result<Vec<ProfilePost>, ApiError> {
    let policy = social_policy::load(state, viewer).await?;
    let ranked = matches!(mode, FeedKind::ForYou);
    let media = matches!(mode, FeedKind::Media);
    if !policy.profile_posts
        || !policy.social_feed
        || (search && !policy.post_search)
        || (media && !policy.post_media)
        || (ranked && (viewer.is_none() || !policy.social_ranking || !policy.recommendations))
    {
        return Err(not_found());
    }
    require_guest_ok(&state.db, None).await?;
    let wanted = limit.clamp(1, 100) as usize;
    let mut after = before.unwrap_or(i64::MAX);
    let mut result = Vec::with_capacity(wanted);
    let proof = Proof::none();
    let guest = Caller {
        user: None,
        proof: &proof,
        server: None,
        badge: None,
    };
    let signed = Caller {
        user: viewer,
        proof: &proof,
        server: None,
        badge: None,
    };
    for _ in 0..10 {
        let rows=sqlx::query("SELECT u.username,u.display_name,u.avatar_kind,u.avatar_color,u.avatar_image,u.reply_preference,
                     p.id,p.body,p.body_sealed,p.audience,p.created_at,p.edited_at
           FROM profile_post_publications a JOIN profile_posts p ON p.id=a.post_id
           JOIN users u ON p.author_uid=u.uid AND p.author=u.username
           WHERE p.id<$1 AND p.audience='public' AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
           AND ($2=0 OR (a.recommend=1 AND u.username<>$3))
           AND NOT EXISTS (SELECT 1 FROM profile_post_mutes pm WHERE pm.viewer_uid=$4 AND pm.author_uid=u.uid)
           AND NOT EXISTS(SELECT 1 FROM blocks b WHERE
                (b.blocker=$3 AND b.blocked=u.username) OR (b.blocker=u.username AND b.blocked=$3))
           ORDER BY p.id DESC LIMIT 100")
           .bind(after).bind(i64::from(ranked)).bind(viewer.map_or("",|u|u.username.as_str())).bind(viewer.map(|u|u.uid))
           .fetch_all(&state.db).await?;
        if rows.is_empty() {
            break;
        }
        let names = rows
            .iter()
            .map(|r| r.try_get::<String, _>("username"))
            .collect::<sqlx::Result<Vec<_>>>()?;
        let public = seen_among(state, &guest, &names).await?;
        let readers = if viewer.is_some() {
            Some(seen_among(state, &signed, &names).await?)
        } else {
            None
        };
        let policy_names = names
            .iter()
            .filter(|name| {
                public.contains_key(*name)
                    && readers.as_ref().is_none_or(|seen| seen.contains_key(*name))
            })
            .cloned()
            .collect::<Vec<_>>();
        if policy_names.is_empty() {
            if rows.len() < 100 {
                break;
            }
            after = rows[rows.len() - 1].try_get("id")?;
            continue;
        }
        let policies = social_policy::authors(state, &policy_names).await?;
        let mut page = Vec::new();
        let opener = copies::Opener::of_rows(&state.db, &rows, 8).await?;
        for (row, name) in rows.iter().zip(names) {
            after = row.try_get("id")?;
            let Some(author) = policies.get(&name) else {
                continue;
            };
            if !(author.profile_posts
                && author.public_posts
                && author.guest_posts
                && (!ranked || author.recommend_posts)
                && (!media || author.post_media)
                && (!search || author.post_search))
            {
                continue;
            }
            let post = store::decode(row, row_user_ref(row)?, &opener)?;
            if ranked && (post.sensitive || post.content_warning.is_some()) {
                continue;
            }
            page.push(post);
            if !media && page.len() + result.len() >= wanted {
                break;
            }
        }
        if !page.is_empty() {
            enrich(state, viewer, &mut page).await?;
            if ranked {
                page.retain(|p| !p.sensitive && p.content_warning.is_none())
            }
            if media {
                page.retain(|p| p.image.is_some() || p.media.is_some())
            }
            result.extend(page);
        }
        if result.len() >= wanted || rows.len() < 100 {
            break;
        }
    }
    result.truncate(wanted);
    if policy.post_boosts {
        super::reactions::annotate_boosts(state, viewer, &mut result).await?;
    }
    Ok(result)
}
