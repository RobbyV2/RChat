//! Keep authored text in the post's existing sealed record. Only deadlines,
//! the early close and per-account option numbers live outside that record.
use std::collections::{HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{post, put},
};
use rchat_content::polls::{self, PollKind, ShowResults};
use rchat_settings::features::Polls;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{ProfilePost, store, visible_summary};
use crate::{
    api::{
        ApiError, ApiErrorBody, Authed, ProfanityTarget, Settings, SettingsExt, UserRef,
        access::{not_found, switches::Switches},
        disappearing::history,
        friends, lookup,
        lookup::LookupClass,
        placeholders, social_policy,
    },
    crypt::copies,
    db::{self, User},
    state::AppState,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/profile-posts/{id}/poll/vote", history(put(vote)))
        .route("/profile-posts/{id}/poll/close", history(post(close)))
}

fn after_vote() -> ShowResults {
    ShowResults::AfterVote
}

/// The post text asks the question. The choices and deadline are fixed at publication.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfilePollInput {
    /// Two to twenty distinct options, each up to 100 characters.
    #[schema(min_items = 2, max_items = 20)]
    options: Vec<String>,
    /// Permit selecting more than one option.
    #[serde(default)]
    multiple: bool,
    /// Duration in seconds, one minute to thirty days.
    #[schema(minimum = 60, maximum = 2592000)]
    expires_in: i64,
    /// Defaults to after_vote. Everyone with access can see the final results.
    #[serde(default = "after_vote")]
    results: ShowResults,
}

/// A complete ballot. A new ballot replaces the previous one while open.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfilePollVote {
    /// Distinct zero-based positions in the options array.
    #[schema(min_items = 1, max_items = 20)]
    choices: Vec<i64>,
}

/// Only the current reader's selections can appear here, even for the author.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ProfilePoll {
    /// The author's choices in their original order.
    pub(crate) options: Vec<String>,
    /// Whether one ballot can select more than one option.
    pub(crate) multiple: bool,
    /// Scheduled closing time in Unix seconds.
    pub(crate) expires_at: i64,
    /// When readers can see voter and option counts.
    pub(crate) results: ShowResults,
    /// True after the deadline or when the author has ended voting.
    pub(crate) closed: bool,
    /// Empty for guests or before voting.
    pub(crate) choices: Vec<i64>,
    /// Distinct voters. Omitted while results are hidden.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) voters: Option<i64>,
    /// Counts in option order. Omitted while results are hidden.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) counts: Option<Vec<i64>>,
}

fn valid_line(text: &str) -> bool {
    // The Unicode line and paragraph separators are not C0 or C1 controls.
    text.chars().all(|c| {
        super::syndication::xml_char(c) && !c.is_control() && !matches!(c as u32, 0x2028 | 0x2029)
    })
}

impl ProfilePollInput {
    fn prepare(self, created: i64) -> Result<ProfilePoll, ApiError> {
        if !(polls::OPTIONS_MIN..=polls::OPTIONS_MAX).contains(&self.options.len()) {
            return Err(ApiError::invalid("A poll needs 2 to 20 options", "options"));
        }
        if !(polls::DURATION_MIN..=polls::DURATION_MAX).contains(&self.expires_in) {
            return Err(ApiError::invalid(
                "Choose a duration from 1 minute to 30 days",
                "expires_in",
            ));
        }
        let mut seen = HashSet::new();
        let mut options = Vec::with_capacity(self.options.len());
        for raw in self.options {
            let text =
                polls::option_text(&raw).map_err(|e| ApiError::invalid(e.message, "options"))?;
            if !valid_line(text) || !seen.insert(text.to_lowercase()) {
                return Err(ApiError::invalid(
                    "Enter distinct, single-line options",
                    "options",
                ));
            }
            options.push(text.to_owned());
        }
        Ok(ProfilePoll {
            options,
            multiple: self.multiple,
            expires_at: created
                .checked_add(self.expires_in)
                .ok_or_else(unreadable)?,
            results: self.results,
            closed: false,
            choices: Vec::new(),
            voters: None,
            counts: None,
        })
    }
}

fn unreadable() -> ApiError {
    ApiError::internal("Invalid profile post details")
}

// Record separator cannot occur in an older, XML-compatible post. Unexpected
// versions fail the whole read or edit so warning text cannot become a preview.
const FORMAT: &str = "\u{1e}1:";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Details {
    body: String,
    warning: Option<String>,
    sensitive: bool,
    poll: Option<ProfilePollInput>,
}

pub(super) fn encode(post: &ProfilePost) -> Result<String, ApiError> {
    if post.poll.is_none() && post.content_warning.is_none() && !post.sensitive {
        return Ok(post.body.clone());
    }
    // Never serialize a viewer's ballot or a cached result into the post.
    let details = Details {
        body: post.body.clone(),
        warning: post.content_warning.clone(),
        sensitive: post.sensitive,
        poll: post.poll.as_ref().map(|poll| ProfilePollInput {
            options: poll.options.clone(),
            multiple: poll.multiple,
            expires_in: poll.expires_at - post.created_at,
            results: poll.results,
        }),
    };
    let data = serde_json::to_string(&details).map_err(ApiError::internal)?;
    Ok(format!("{FORMAT}{data}"))
}

pub(super) fn decode(post: &mut ProfilePost) -> Result<(), ApiError> {
    if !post.body.starts_with('\u{1e}') {
        return Ok(());
    }
    let raw = post.body.strip_prefix(FORMAT).ok_or_else(unreadable)?;
    let details: Details = serde_json::from_str(raw).map_err(|_| unreadable())?;
    if details
        .warning
        .as_deref()
        .is_some_and(|s| s.trim().is_empty() || !valid_line(s) || s.chars().count() > 200)
    {
        return Err(unreadable());
    }
    post.poll = details
        .poll
        .map(|input| input.prepare(post.created_at))
        .transpose()
        .map_err(|_| unreadable())?;
    post.body = details.body;
    post.content_warning = details.warning;
    post.sensitive = details.sensitive;
    Ok(())
}

pub(super) fn edit(
    post: &mut ProfilePost,
    warning: Option<String>,
    sensitive: Option<bool>,
    settings: &Settings,
) -> Result<(), ApiError> {
    if let Some(raw) = warning {
        let text = raw.trim();
        if text.chars().count() > 200 || !valid_line(text) {
            return Err(ApiError::invalid(
                "Use a single line of up to 200 characters",
                "content_warning",
            ));
        }
        settings.check_profanity(ProfanityTarget::Messages, text)?;
        post.content_warning = (!text.is_empty()).then(|| text.to_owned());
    }
    if let Some(value) = sensitive {
        post.sensitive = value;
    }
    Ok(())
}

async fn allowed(conn: &mut AnyConnection, name: &str) -> Result<(), ApiError> {
    let policy = social_policy::author_in(conn, name).await?;
    if !policy.profile_posts {
        return Err(not_found());
    }
    if !policy.post_polls {
        return Err(ApiError::profile_off(
            "Polls on profile posts are disabled",
            "post_polls",
        ));
    }
    Ok(())
}

pub(super) async fn create(
    conn: &mut AnyConnection,
    post: &mut ProfilePost,
    input: Option<ProfilePollInput>,
    warning: Option<String>,
    sensitive: Option<bool>,
    settings: &Settings,
) -> Result<(), ApiError> {
    edit(post, warning, sensitive, settings)?;
    let Some(input) = input else { return Ok(()) };
    Switches::site(settings).on::<Polls>()?;
    allowed(conn, &post.author.username).await?;
    let mut poll = input.prepare(post.created_at)?;
    for option in &poll.options {
        settings.check_profanity(ProfanityTarget::Messages, option)?;
    }
    sqlx::query("INSERT INTO profile_post_polls(post_id,expires_at) VALUES($1,$2)")
        .bind(post.id)
        .bind(poll.expires_at)
        .execute(conn)
        .await?;
    if poll.results == ShowResults::Always {
        poll.voters = Some(0);
        poll.counts = Some(vec![0; poll.options.len()]);
    }
    post.poll = Some(poll);
    Ok(())
}

pub(super) async fn fill(
    state: &AppState,
    viewer_uid: Option<i64>,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    if !posts.iter().any(|post| post.poll.is_some()) {
        return Ok(());
    }
    fill_on(
        &mut *state.db.acquire().await?,
        viewer_uid,
        posts,
        state.clock.unix(),
    )
    .await
}

#[derive(Default)]
struct Tally {
    expires_at: Option<i64>,
    closed: bool,
    voters: i64,
    counts: Vec<i64>,
    choices: Vec<i64>,
}

// One snapshot for the entire page. Count the first selection of each ballot
// once for the denominator. Never fetch any other reader's individual ballot.
async fn fill_on(
    conn: &mut AnyConnection,
    viewer_uid: Option<i64>,
    posts: &mut [ProfilePost],
    now: i64,
) -> Result<(), ApiError> {
    let mut tallies = HashMap::new();
    for post in posts.iter() {
        if let Some(poll) = &post.poll {
            tallies.insert(
                post.id,
                Tally {
                    counts: vec![0; poll.options.len()],
                    ..Default::default()
                },
            );
        }
    }
    let sql = format!(
        "SELECT p.post_id,p.expires_at,p.closed_at,v.choice,
            COUNT(v.choice) AS votes,
            COUNT(CASE WHEN v.first_choice=1 THEN 1 END) AS voters,
            COUNT(CASE WHEN v.voter_uid=$1 THEN 1 END) AS mine
         FROM profile_post_polls p LEFT JOIN profile_post_votes v ON v.post_id=p.post_id
         WHERE p.post_id IN ({})
         GROUP BY p.post_id,p.expires_at,p.closed_at,v.choice
         ORDER BY p.post_id,v.choice",
        placeholders(2, tallies.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer_uid);
    for id in tallies.keys() {
        query = query.bind(*id);
    }
    for row in query.fetch_all(conn).await? {
        let id: i64 = row.try_get("post_id")?;
        let tally = tallies.get_mut(&id).ok_or_else(unreadable)?;
        let expires_at: i64 = row.try_get("expires_at")?;
        tally.expires_at = Some(expires_at);
        tally.closed = now >= expires_at || row.try_get::<Option<i64>, _>("closed_at")?.is_some();
        if let Some(choice) = row.try_get::<Option<i64>, _>("choice")? {
            *tally
                .counts
                .get_mut(choice as usize)
                .ok_or_else(unreadable)? = row.try_get("votes")?;
            tally.voters += row.try_get::<i64, _>("voters")?;
            if row.try_get::<i64, _>("mine")? > 0 {
                tally.choices.push(choice);
            }
        }
    }
    for post in posts {
        let Some(poll) = &mut post.poll else { continue };
        let tally = tallies.get(&post.id).ok_or_else(unreadable)?;
        if tally.expires_at != Some(poll.expires_at) {
            return Err(not_found());
        }
        poll.closed = tally.closed;
        poll.choices.clone_from(&tally.choices);
        let show = polls::results_visible(poll.results, poll.closed, !poll.choices.is_empty());
        poll.voters = show.then_some(tally.voters);
        poll.counts = show.then(|| tally.counts.clone());
    }
    Ok(())
}

async fn answer(
    conn: &mut AnyConnection,
    mut post: ProfilePost,
    me: &User,
    now: i64,
) -> Result<Json<ProfilePoll>, ApiError> {
    fill_on(conn, Some(me.uid), std::slice::from_mut(&mut post), now).await?;
    Ok(Json(post.poll.ok_or_else(not_found)?))
}

fn account(me: &User) -> Result<(), ApiError> {
    if me.uid <= 0 || me.principal.grant().is_some() {
        return Err(not_found());
    }
    Ok(())
}

/// Vote on a profile poll
///
/// Replaces this account's whole ballot. The author and other readers never
/// receive voter names or individual selections.
#[utoipa::path(put, path = "/api/v1/profile-posts/{id}/poll/vote", tag = "Users",
    operation_id = "profile_posts_poll_vote",
    params(("id" = i64, Path, description = "Post id")), request_body = ProfilePollVote,
    responses((status = 200, description = "Poll as seen by the voter", body = ProfilePoll),
        (status = 400, description = "Invalid ballot or closed poll", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Polls disabled", body = ApiErrorBody),
        (status = 404, description = "Unavailable poll", body = ApiErrorBody),
        (status = 422, description = "Invalid request body", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn vote(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(id): Path<i64>,
    Json(ballot): Json<ProfilePollVote>,
) -> Result<Json<ProfilePoll>, ApiError> {
    account(&me)?;
    Switches::site(&Settings::cached(&state.db).await).on::<Polls>()?;
    let held = lookup::unmissed(&state, Some(&me))?;
    lookup::take_for(&state, LookupClass::Profile, Some(&me)).await?;
    let post = lookup::counted(held, visible_summary(&state, Some(&me), id).await)?;
    let mut tx = db::begin_write(&state.db).await?;
    let author = &post.author.username;
    // Serialize with account deletion, blocks, audience edits and early close.
    friends::lock_users(&mut tx, &state.db, &[&me.username, author]).await?;
    if db::friends::either_blocked(&mut tx, &me.username, author).await? {
        return Err(not_found());
    }
    allowed(&mut tx, &me.username).await?;
    if author != &me.username {
        allowed(&mut tx, author).await?;
    }
    let poll = post.poll.as_ref().ok_or_else(not_found)?;
    let (expires, closed): (i64, Option<i64>) = sqlx::query_as(
        "SELECT q.expires_at,q.closed_at FROM profile_post_polls q
         JOIN profile_posts p ON p.id=q.post_id
         JOIN users a ON a.username=p.author AND a.uid=p.author_uid
         JOIN users m ON m.uid=$1 AND m.username=$2
         WHERE p.id=$3 AND p.author=$4 AND p.audience=$5
           AND (p.audience<>'private' OR p.author_uid=m.uid)
           AND a.suspended_at IS NULL AND a.password_hash<>'!purging'
           AND m.suspended_at IS NULL AND m.password_hash<>'!purging'",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(id)
    .bind(author)
    .bind(post.audience.stored())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if poll.expires_at != expires {
        return Err(not_found());
    }
    if closed.is_some() || state.clock.unix() >= expires {
        return Err(ApiError::invalid("This poll is closed", "choices"));
    }
    let kind = if poll.multiple {
        PollKind::Multiple
    } else {
        PollKind::Single
    };
    let size = poll.options.len() as i64;
    let options: Vec<_> = (0..size).collect();
    if polls::check_ballot(kind, 1, size, None, &options, &ballot.choices, None).is_none() {
        return Err(ApiError::invalid(
            "Choose valid, distinct poll options",
            "choices",
        ));
    }
    sqlx::query("DELETE FROM profile_post_votes WHERE post_id=$1 AND voter_uid=$2")
        .bind(id)
        .bind(me.uid)
        .execute(&mut *tx)
        .await?;
    // Multiple selection is unordered. Do not retain the order of clicks.
    let mut choices = ballot.choices;
    choices.sort_unstable();
    for (i, choice) in choices.into_iter().enumerate() {
        sqlx::query(
            "INSERT INTO profile_post_votes(post_id,voter_uid,voter,choice,first_choice)
                     VALUES($1,$2,$3,$4,$5)",
        )
        .bind(id)
        .bind(me.uid)
        .bind(&me.username)
        .bind(choice)
        .bind(i64::from(i == 0))
        .execute(&mut *tx)
        .await?;
    }
    let response = answer(&mut tx, post, &me, state.clock.unix()).await?;
    tx.commit().await?;
    Ok(response)
}

/// Close a profile poll
///
/// The publishing account can end its poll early, even if creation or voting
/// has since been disabled. Repeating the operation preserves the first close.
#[utoipa::path(post, path = "/api/v1/profile-posts/{id}/poll/close", tag = "Users",
    operation_id = "profile_posts_poll_close",
    params(("id" = i64, Path, description = "Own post id")),
    responses((status = 200, description = "Closed poll", body = ProfilePoll),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 404, description = "Unavailable poll", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn close(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(id): Path<i64>,
) -> Result<Json<ProfilePoll>, ApiError> {
    account(&me)?;
    let mut tx = db::begin_write(&state.db).await?;
    friends::lock_users(&mut tx, &state.db, &[&me.username]).await?;
    let row = sqlx::query(
        "SELECT p.* FROM profile_posts p JOIN users u ON u.uid=p.author_uid AND u.username=p.author
         WHERE p.id=$1 AND p.author_uid=$2 AND p.author=$3
           AND u.suspended_at IS NULL AND u.password_hash<>'!purging'",
    )
    .bind(id)
    .bind(me.uid)
    .bind(&me.username)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let sealed: Option<Vec<u8>> = row.try_get("body_sealed")?;
    let opener = copies::Opener::on(db::ring(&state.db), &mut tx, sealed.as_deref()).await?;
    let post = store::decode(&row, UserRef::from(&me), &opener)?;
    if post.poll.is_none() {
        return Err(not_found());
    }
    let now = state.clock.unix();
    sqlx::query(
        "UPDATE profile_post_polls SET closed_at=$1
         WHERE post_id=$2 AND closed_at IS NULL AND expires_at>$1",
    )
    .bind(now)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let response = answer(&mut tx, post, &me, now).await?;
    tx.commit().await?;
    Ok(response)
}
