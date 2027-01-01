//! The publication row identifies a specific revision. Content is always
//! obtained from the hosted post, never a queued payload or a saved body.
use super::*;
use crate::server::branded::escape_html;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn date(at: i64) -> Option<String> {
    OffsetDateTime::from_unix_timestamp(at)
        .ok()?
        .format(&Rfc3339)
        .ok()
}

pub(in crate::activitypub) fn note(base: &str, username: &str, post: &LocalPost) -> Value {
    let sender = actor(base, username);
    let text = escape_html(&post.text)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "<br>");
    let mut value = json!({
        "@context":AS,
        "type":"Note","id":object(base,post.id),
        "url":format!("{}posts/{}/",web_profile(base,username),post.id),
        "attributedTo":sender,"to":[PUBLIC],"cc":[format!("{sender}/followers")],
        "mediaType":"text/html","content":format!("<p>{text}</p>"),
        "sensitive":post.sensitive
    });
    if let Some(at) = date(post.created_at) {
        value["published"] = json!(at);
    }
    if let Some(updated) = post.updated_at.and_then(date) {
        value["updated"] = json!(updated);
    }
    if let Some(summary) = &post.summary {
        value["summary"] = json!(summary);
    }
    if let Some(file) = &post.attachment {
        value["attachment"] = json!([file]);
    }
    value
}

/// Only the original Create can enroll an item. Grant, identity and source
/// are checked here as well as in local::post, including the final reread.
/// A Delete retains the old public object id, with no surviving content.
macro_rules! published {
    ($clause:literal) => {
        concat!(
            "SELECT p.post,p.username,p.uid,p.activity,p.kind,p.updated_at
          FROM ap_publications p JOIN users u ON u.uid=p.uid AND u.username=p.username
          WHERE u.password_hash<>'!purging' AND u.suspended_at IS NULL
            AND (p.kind='Delete' OR EXISTS(
              SELECT 1 FROM profile_posts s JOIN profile_post_publications g ON g.post_id=s.id
              WHERE s.id=p.post AND s.author_uid=p.uid AND s.author=p.username
                AND s.audience='public' AND g.activitypub=1
                AND NOT EXISTS(SELECT 1 FROM profile_post_replies r WHERE r.post_id=s.id))) ",
            $clause
        )
    };
}

fn token(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(PartialEq, Eq)]
struct Publication {
    post: i64,
    username: String,
    uid: i64,
    activity: String,
    kind: String,
    at: i64,
}

impl Publication {
    fn from_row(row: sqlx::any::AnyRow) -> Result<Self, ApiError> {
        let record = Self {
            post: row.try_get("post")?,
            username: row.try_get("username")?,
            uid: row.try_get("uid")?,
            activity: row.try_get("activity")?,
            kind: row.try_get("kind")?,
            at: row.try_get("updated_at")?,
        };
        if record.post <= 0
            || !token(&record.activity)
            || !matches!(record.kind.as_str(), "Create" | "Update" | "Delete")
        {
            return Err(not_found());
        }
        Ok(record)
    }

    async fn find(db: &Db, id: &str) -> Result<Option<Self>, ApiError> {
        if !token(id) {
            return Ok(None);
        }
        sqlx::query(published!("AND p.activity=$1"))
            .bind(id)
            .fetch_optional(db)
            .await?
            .map(Self::from_row)
            .transpose()
    }

    async fn render(&self, state: &AppState, base: &str) -> Result<Option<Value>, ApiError> {
        let sender = actor(base, &self.username);
        let target = if self.kind == "Delete" {
            json!({"type":"Tombstone","id":object(base,self.post),"formerType":"Note","deleted":date(self.at)})
        } else {
            let Some(post) = local::post(state, &self.username, self.post).await? else {
                return Ok(None);
            };
            if post.id != self.post {
                return Ok(None);
            }
            note(base, &self.username, &post)
        };
        Ok(Some(json!({
            "@context":AS, "id":format!("{sender}/activities/{}",self.activity),
            "type":self.kind,"actor":sender,"published":date(self.at),
            "to":[PUBLIC],"cc":[format!("{sender}/followers")],"object":target,
        })))
    }
}

/// Render only the current activity for its token. Fetching an earlier
/// activity after an edit must not return the replacement under the old id.
pub(in crate::activitypub) async fn activity(
    state: &AppState,
    id: &str,
) -> Result<Option<Value>, ApiError> {
    let Some(row) = Publication::find(&state.db, id).await? else {
        return Ok(None);
    };
    let primary = state.clone().with_reader(state.db.clone());
    let Some(author) = api::allowed(Author::load(&primary, &row.username).await)? else {
        return Ok(None);
    };
    if author.uid != row.uid || author.username != row.username {
        return Ok(None);
    }
    let result = row.render(&primary, &origin(state)?).await?;
    if result.is_none()
        || api::allowed(author.refresh(&primary).await)?.is_none()
        || Publication::find(&state.db, id).await?.as_ref() != Some(&row)
    {
        return Ok(None);
    }
    Ok(result)
}

pub(super) async fn by_id(
    State(state): State<AppState>,
    Path((name, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let body = read(&state, async {
        let revision = id.strip_suffix(queue::CREATE_SUFFIX);
        let mut value = super::activity(&state, revision.unwrap_or(&id))
            .await?
            .ok_or_else(not_found)?;
        let sender = actor(&origin(&state)?, &name);
        if value["actor"] != sender {
            return Err(not_found());
        }
        if revision.is_some() {
            if value["type"] != "Update" {
                return Err(not_found());
            }
            value["type"] = json!("Create");
            value["id"] = json!(format!("{sender}/activities/{id}"));
        }
        Ok(value)
    })
    .await?;
    Ok(respond(&headers, body))
}

pub(super) async fn by_post(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let body = read(&state, async {
        let post = id
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0 && n.to_string() == id)
            .ok_or_else(not_found)?;
        let token: String = sqlx::query_scalar(
            "SELECT activity FROM ap_publications WHERE post=$1 AND kind<>'Delete'",
        )
        .bind(post)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
        let mut value = super::activity(&state, &token)
            .await?
            .ok_or_else(not_found)?;
        if value["object"]["id"] != object(&origin(&state)?, post)
            || value["object"]["type"] != "Note"
        {
            return Err(not_found());
        }
        Ok(value["object"].take())
    })
    .await?;
    Ok(respond(&headers, body))
}

const PAGE: usize = 20;

#[derive(Deserialize)]
pub(super) struct Page {
    page: Option<bool>,
    before: Option<String>,
}

async fn window(
    db: &Db,
    author: &Author,
    before: Option<&str>,
) -> Result<Vec<Publication>, ApiError> {
    let (at, post) = if let Some(before) = before {
        let row = Publication::find(db, before).await?.ok_or_else(not_found)?;
        if row.uid != author.uid || row.username != author.username || row.kind == "Delete" {
            return Err(not_found());
        }
        (row.at, row.post)
    } else {
        (i64::MAX, i64::MAX)
    };
    sqlx::query(published!(
        "AND p.uid=$1 AND p.username=$2 AND p.kind<>'Delete'
        AND (p.updated_at,p.post)<($3,$4) ORDER BY p.updated_at DESC,p.post DESC LIMIT $5"
    ))
    .bind(author.uid)
    .bind(&author.username)
    .bind(at)
    .bind(post)
    .bind(PAGE as i64 + 1)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(Publication::from_row)
    .collect()
}

async fn collection(state: &AppState, name: &str, page: &Page) -> Result<Value, ApiError> {
    let author = Author::load(state, name).await?;
    let base = origin(state)?;
    let id = format!("{}/outbox", actor(&base, &author.username));
    let first = format!("{id}?page=true");
    if !page.page.unwrap_or(false) && page.before.is_none() {
        // A raw count of stored rows would include revoked or hidden posts.
        return Ok(json!({"@context":AS,"type":"OrderedCollection","id":id,"first":first}));
    }
    let cursor = page.before.as_deref();
    let rows = window(&state.db, &author, cursor).await?;
    let primary = state.clone().with_reader(state.db.clone());
    let mut items = Vec::new();
    for row in rows.iter().take(PAGE) {
        if let Some(value) = row.render(&primary, &base).await? {
            items.push((row, value));
        }
    }
    // Check the entire selected window once more after opening media and
    // sealed bodies. Discard items that changed while the page was loading.
    author.refresh(&primary).await?;
    let current = window(&state.db, &author, cursor).await?;
    items.retain(|(row, _)| current.contains(row));
    let link = |token: &str| format!("{first}&before={token}");
    let mut collection = json!({
        "@context":AS,"type":"OrderedCollectionPage","partOf":id,
        "id":cursor.map_or_else(||first.clone(),link),
    });
    if rows.len() > PAGE
        && let Some((last, _)) = items.last()
    {
        collection["next"] = json!(link(&last.activity));
    }
    collection["orderedItems"] = Value::Array(items.into_iter().map(|(_, value)| value).collect());
    Ok(collection)
}

pub(super) async fn outbox(
    State(state): State<AppState>,
    Path(name): Path<String>,
    Query(query): Query<Page>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    Ok(respond(
        &headers,
        read(&state, collection(&state, &name, &query)).await?,
    ))
}
