//! A public object is rendered from its current hosted post for each GET
//! and each delivery attempt. A queue record is never a visibility grant.
use super::*;
use crate::api::profile_posts::{self, ProfilePostAudience};

pub(super) async fn post(
    state: &AppState,
    username: &str,
    id: i64,
) -> Result<Option<LocalPost>, ApiError> {
    if id <= 0 || !policy::actor_allowed(state, username).await? {
        return Ok(None);
    }
    // The presentation model hides consent flags from anonymous readers.
    // The publication resolver checks the durable per-post grant directly.
    let primary = state.clone().with_reader(state.db.clone());
    let Some(post) = profile_posts::publication(&primary, username, id).await? else {
        return Ok(None);
    };
    if post.id != id
        || post.author.username != username
        || !matches!(post.audience, ProfilePostAudience::Public)
        || post.reply_to.is_some()
        || post.boosted_by.is_some()
        || post.parent_unavailable
    {
        return Ok(None);
    }
    let attachment = if let Some((rev, mime, alt)) =
        profile_posts::media::public_attachment(&primary, &post).await?
    {
        let origin = origin(state)?;
        let mut link = Url::parse(&format!(
            "{origin}/api/v1/users/{}/posts/{id}/media",
            segment(username)
        ))
        .map_err(|_| invalid())?;
        link.query_pairs_mut().append_pair("revision", &rev);
        let mut file = json!({"type":"Document","mediaType":mime,"url":link.as_str()});
        if let Some(alt) = alt {
            file["name"] = json!(alt);
        }
        Some(file)
    } else {
        None
    };
    Ok(Some(LocalPost {
        id,
        text: post.body,
        created_at: post.created_at,
        updated_at: post.edited_at,
        attachment,
        sensitive: post.sensitive,
        summary: post.content_warning,
    }))
}
