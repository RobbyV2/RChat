//! Account names are foreign keys for purge and rename. Immutable account
//! numbers bind reads, writes and subscriptions across name reuse.

use std::collections::HashMap;

use rchat_access_policy::Switch;
use sqlx::any::AnyRow;
use sqlx::{Any, AnyConnection, Row, Transaction};

use super::{
    EditProfilePost, FollowedAccounts, FollowedAccountsQuery, FollowingPosts, NewProfilePost,
    ProfileAccess, ProfilePost, ProfilePostAudience, ProfilePostQuery, enrichment, media, notices,
    polls, publications::Grants, reactions, replies, social_policy,
};
use crate::api::access::{Caller, not_found, seen_among};
use crate::api::{
    ApiError, ProfanityTarget, Settings, SettingsExt, UserRef, access_profiles, check_len,
    decode_cursor, encode_cursor, friends, placeholders, row_user_ref, seal,
};
use crate::crypt::copies;
use crate::db::{self, Db, User};
use crate::state::AppState;

impl ProfilePostAudience {
    pub(super) fn stored(self) -> &'static str {
        match self {
            Self::Profile => "profile",
            Self::Private => "private",
            Self::Public => "public",
        }
    }

    fn parse(raw: &str) -> Result<Self, ApiError> {
        match raw {
            "profile" => Ok(Self::Profile),
            "private" => Ok(Self::Private),
            "public" => Ok(Self::Public),
            _ => Err(ApiError::internal("Invalid profile post audience")),
        }
    }
}

fn text(raw: &str, settings: &Settings) -> Result<String, ApiError> {
    let body = raw.trim();
    check_len(body, 500, "Body")?;
    if body.is_empty() || !body.chars().all(super::syndication::xml_char) {
        return Err(ApiError::invalid("Enter valid post text", "body"));
    }
    if settings.blocks(ProfanityTarget::Messages, body) {
        return Err(ApiError::invalid(
            "Content blocked by profanity filter",
            "body",
        ));
    }
    Ok(body.to_owned())
}

/// Serialize changes for the account, including simultaneous partial edits.
/// Recheck its live id before using the current profile edit policy.
async fn writer(db: &Db, me: &User) -> Result<Transaction<'static, Any>, ApiError> {
    let mut tx = db::begin_write(db).await?;
    let live = sqlx::query(
        "UPDATE users SET username = username WHERE uid = $1 AND username = $2
         AND password_hash <> '!purging' AND suspended_at IS NULL",
    )
    .bind(me.uid)
    .bind(&me.username)
    .execute(&mut *tx)
    .await?;
    if live.rows_affected() != 1 {
        return Err(not_found());
    }
    if !access_profiles::enabled_in(&mut tx, &me.username, Switch::ProfileEdits, true).await? {
        return Err(ApiError::profile_off(
            "Your account can't change its profile here.",
            "profile_edits",
        ));
    }
    Ok(tx)
}

async fn write_body(
    db: &Db,
    conn: &mut AnyConnection,
    uid: i64,
    post: &ProfilePost,
) -> Result<(), ApiError> {
    let body = polls::encode(post)?;
    let sealer = seal::copy_sealer_of(&db::ring(db), conn, seal::Source::Site).await?;
    let sealed =
        sealer.map(|key| key.seal(copies::PROFILE_POSTS, &post.id.to_string(), body.as_bytes()));
    let plain = sealed.is_none().then_some(body.as_str());
    let written = sqlx::query(
        "UPDATE profile_posts SET body=$1, body_sealed=$2, audience=$3, edited_at=$4
         WHERE id=$5 AND author_uid=$6",
    )
    .bind(plain)
    .bind(sealed)
    .bind(post.audience.stored())
    .bind(post.edited_at)
    .bind(post.id)
    .bind(uid)
    .execute(conn)
    .await?;
    if written.rows_affected() != 1 {
        return Err(not_found());
    }
    Ok(())
}

pub(super) async fn create(
    state: &AppState,
    me: &User,
    new: NewProfilePost,
) -> Result<ProfilePost, ApiError> {
    let rules = access_profiles::content::profile(&state.db, &me.username, true, false).await?;
    let body = text(&new.body, &rules)?;
    let parent = replies::validate(state, me, new.reply_to, new.audience).await?;
    let grants = Grants {
        recommend: new.recommend.unwrap_or(false),
        activitypub: new.activitypub.unwrap_or(false),
        remote: new.remote.unwrap_or(false),
    };
    if grants.activitypub && parent.is_some() {
        return Err(ApiError::invalid(
            "ActivityPub export is unavailable for replies",
            "activitypub",
        ));
    }
    if grants.activitypub || grants.remote || grants.recommend {
        super::require_guest_ok(&state.db, None).await?;
        let checked = super::check_profile(state, Some(me), &me.username, None).await?;
        if checked.author.user().uid != me.uid {
            return Err(not_found());
        }
    }
    let image = media::prepare(
        state,
        me,
        new.image_upload,
        new.media_upload,
        new.media_alt,
        new.media_captions,
        new.poster_upload,
    )
    .await?;
    let settings = Settings::cached(&state.db).await;
    let mut tx = writer(&state.db, me).await?;
    let created_at = state.clock.unix();
    // Reserve the immutable binding without ever writing plaintext to a sealed site.
    let id = sqlx::query_scalar(
        "INSERT INTO profile_posts(author,author_uid,audience,created_at)
         VALUES($1,$2,$3,$4) RETURNING id",
    )
    .bind(&me.username)
    .bind(me.uid)
    .bind(new.audience.stored())
    .bind(created_at)
    .fetch_one(&mut *tx)
    .await?;
    let mut post = ProfilePost {
        id,
        author: UserRef::from(me),
        body,
        audience: new.audience,
        created_at,
        edited_at: None,
        image: None,
        media: None,
        poll: None,
        stats: Default::default(),
        tags: Vec::new(),
        mentions: Vec::new(),
        reply_to: None,
        thread_root: None,
        parent_unavailable: false,
        boosted_by: None,
        boosted_at: None,
        content_warning: None,
        sensitive: false,
        activitypub: false,
        remote: false,
        recommend: false,
        recommendation: None,
    };
    replies::attach(&mut tx, me, &mut post, parent).await?;
    polls::create(
        &mut tx,
        &mut post,
        new.poll,
        new.content_warning,
        new.sensitive,
        &rules,
    )
    .await?;
    write_body(&state.db, &mut tx, me.uid, &post).await?;
    grants
        .apply(&mut tx, me, &mut post, None, true, created_at)
        .await?;
    enrichment::mentions(&mut tx, me, &post, None, created_at).await?;
    let later = media::apply(state, &mut tx, me, &mut post, image, false, &settings).await?;
    tx.commit().await?;
    for file in later {
        crate::api::media::sealed::seal_later(state, file);
    }
    Ok(post)
}

pub(super) fn decode(
    row: &AnyRow,
    author: UserRef,
    opener: &copies::Opener,
) -> Result<ProfilePost, ApiError> {
    let id: i64 = row.try_get("id")?;
    let body = copies::text_or(
        opener,
        copies::PROFILE_POSTS,
        &id.to_string(),
        row.try_get::<Option<Vec<u8>>, _>("body_sealed")?.as_deref(),
        row.try_get("body")?,
    )
    .ok_or_else(|| ApiError::keys("Cannot read this profile post"))?;
    let mut post = ProfilePost {
        id,
        author,
        body,
        audience: ProfilePostAudience::parse(&row.try_get::<String, _>("audience")?)?,
        created_at: row.try_get("created_at")?,
        edited_at: row.try_get("edited_at")?,
        image: None,
        media: None,
        poll: None,
        stats: Default::default(),
        tags: Vec::new(),
        mentions: Vec::new(),
        reply_to: None,
        thread_root: None,
        parent_unavailable: false,
        boosted_by: None,
        boosted_at: None,
        content_warning: None,
        sensitive: false,
        activitypub: false,
        remote: false,
        recommend: false,
        recommendation: None,
    };
    polls::decode(&mut post)?;
    Ok(post)
}

pub(super) async fn edit(
    state: &AppState,
    me: &User,
    id: i64,
    changes: EditProfilePost,
) -> Result<ProfilePost, ApiError> {
    if changes.remove_image && (changes.image_upload.is_some() || changes.media_upload.is_some()) {
        return Err(ApiError::invalid(
            "Either remove or replace the image",
            "image_upload",
        ));
    }
    if changes.body.is_none()
        && changes.audience.is_none()
        && !changes.remove_image
        && changes.image_upload.is_none()
        && changes.media_upload.is_none()
        && changes.content_warning.is_none()
        && changes.sensitive.is_none()
        && changes.activitypub.is_none()
        && changes.recommend.is_none()
        && changes.remote.is_none()
    {
        return Err(ApiError::invalid(
            "Choose a new body, audience or image",
            "body",
        ));
    }
    if changes.image_upload.is_some() || changes.media_upload.is_some() {
        sqlx::query("SELECT 1 FROM profile_posts WHERE id=$1 AND author_uid=$2")
            .bind(id)
            .bind(me.uid)
            .fetch_optional(&state.db)
            .await?
            .ok_or_else(not_found)?;
    }
    let rules = access_profiles::content::profile(&state.db, &me.username, true, false).await?;
    let image = media::prepare(
        state,
        me,
        changes.image_upload,
        changes.media_upload,
        changes.media_alt,
        changes.media_captions,
        changes.poster_upload,
    )
    .await?;
    let settings = Settings::cached(&state.db).await;
    let mut tx = writer(&state.db, me).await?;
    let row = sqlx::query("SELECT * FROM profile_posts WHERE id=$1 AND author_uid=$2")
        .bind(id)
        .bind(me.uid)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    let sealed: Option<Vec<u8>> = row.try_get("body_sealed")?;
    let opener = copies::Opener::on(db::ring(&state.db), &mut tx, sealed.as_deref()).await?;
    let mut post = decode(&row, UserRef::from(me), &opener)?;
    let old_body = post.body.clone();
    let old_audience = post.audience;
    post.body = text(changes.body.as_deref().unwrap_or(&post.body), &rules)?;
    post.audience = changes.audience.unwrap_or(post.audience);
    let now = state.clock.unix();
    post.edited_at = Some(now);
    if old_audience != post.audience {
        replies::check_edit(&mut tx, me, id, post.audience).await?;
    }
    let previous = Grants::previous(&mut tx, id).await?;
    let old = previous.unwrap_or_default();
    let public = post.audience == ProfilePostAudience::Public;
    let grants = Grants {
        recommend: public && changes.recommend.unwrap_or(old.recommend),
        activitypub: public && changes.activitypub.unwrap_or(old.activitypub),
        remote: public && changes.remote.unwrap_or(old.remote),
    };
    polls::edit(
        &mut post,
        changes.content_warning,
        changes.sensitive,
        &rules,
    )?;
    write_body(&state.db, &mut tx, me.uid, &post).await?;
    grants
        .apply(&mut tx, me, &mut post, previous, false, now)
        .await?;
    enrichment::mentions(&mut tx, me, &post, Some((&old_body, old_audience)), now).await?;
    let later = media::apply(
        state,
        &mut tx,
        me,
        &mut post,
        image,
        changes.remove_image,
        &settings,
    )
    .await?;
    tx.commit().await?;
    for file in later {
        crate::api::media::sealed::seal_later(state, file);
    }
    Ok(post)
}

pub(super) async fn delete(db: &Db, me: &User, id: i64) -> Result<(), ApiError> {
    let mut tx = writer(db, me).await?;
    if Grants::previous(&mut tx, id)
        .await?
        .is_some_and(|g| g.activitypub)
    {
        crate::activitypub::changed(&mut tx, &me.username, id, "delete", db::now()).await?;
    }
    media::remove(&mut tx, me.uid, id).await?;
    let deleted = sqlx::query("DELETE FROM profile_posts WHERE id=$1 AND author_uid=$2")
        .bind(id)
        .bind(me.uid)
        .execute(&mut *tx)
        .await?;
    if deleted.rows_affected() != 1 {
        return Err(not_found());
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn follows(db: &Db, me: i64, author: i64) -> Result<bool, ApiError> {
    Ok(
        sqlx::query("SELECT 1 FROM profile_follows WHERE follower_uid=$1 AND author_uid=$2")
            .bind(me)
            .bind(author)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
}

pub(super) async fn follow(db: &Db, me: &User, author: &User) -> Result<(), ApiError> {
    if me.uid == author.uid {
        return Err(ApiError::invalid("You cannot follow yourself", "username"));
    }
    let mut tx = db::begin_write(db).await?;
    friends::lock_users(&mut tx, db, &[&me.username, &author.username]).await?;
    // Check again under the same locks as block_user. A replacement account
    // must not receive a follow requested against its predecessor.
    if db::friends::either_blocked(&mut tx, &me.username, &author.username).await? {
        return Err(not_found());
    }
    for name in [&me.username, &author.username] {
        let policy = social_policy::author_in(&mut tx, name).await?;
        if !policy.profile_posts || !policy.post_follows {
            return Err(ApiError::profile_off(
                "Follows are disabled",
                "post_follows",
            ));
        }
    }
    let saved = sqlx::query(
        "INSERT INTO profile_follows(follower,follower_uid,author,author_uid)
         SELECT m.username,m.uid,a.username,a.uid FROM users m CROSS JOIN users a
         WHERE m.uid=$1 AND a.uid=$2 AND m.username=$3 AND a.username=$4
         AND m.password_hash <> '!purging' AND a.password_hash <> '!purging'
         AND m.suspended_at IS NULL
         ON CONFLICT(follower_uid,author_uid) DO UPDATE SET author=excluded.author",
    )
    .bind(me.uid)
    .bind(author.uid)
    .bind(&me.username)
    .bind(&author.username)
    .execute(&mut *tx)
    .await?;
    if saved.rows_affected() != 1 {
        return Err(not_found());
    }
    notices::record(
        &mut tx,
        author.uid,
        me.uid,
        notices::Kind::Follow,
        None,
        db::now(),
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

pub(super) async fn unfollow(db: &Db, me: i64, author: i64) -> Result<(), ApiError> {
    let mut tx = db::begin_write(db).await?;
    sqlx::query("DELETE FROM profile_follows WHERE follower_uid=$1 AND author_uid=$2")
        .bind(me)
        .bind(author)
        .execute(&mut *tx)
        .await?;
    notices::remove(&mut tx, author, me, notices::Kind::Follow, None).await?;
    tx.commit().await?;
    Ok(())
}

/// Select only visible posts before applying the cursor and page size. The
/// only caller allowed to pass an author's own id as reader is that account.
/// The public feed always uses a guest reader, even for the author.
async fn read(
    db: &Db,
    authors: &HashMap<i64, UserRef>,
    viewer_uid: Option<i64>,
    query: &ProfilePostQuery,
    id: Option<i64>,
) -> Result<Vec<ProfilePost>, ApiError> {
    if authors.is_empty() {
        return Ok(Vec::new());
    }
    // A direct link is a one-id range, so even an absent id is an index seek.
    let (start, end) = match id {
        Some(id) => (id, id),
        None => (
            1,
            query
                .before
                .map_or(i64::MAX, |before| before.saturating_sub(1)),
        ),
    };
    let sql = format!(
        "SELECT id,author_uid,body,body_sealed,audience,created_at,edited_at
         FROM profile_posts WHERE id BETWEEN $1 AND $2
         AND (author_uid=$3 OR audience='public' OR (audience='profile' AND $3 IS NOT NULL))
         AND author_uid IN ({})
         ORDER BY id DESC LIMIT $4",
        placeholders(5, authors.len()),
    );
    let mut statement = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(start)
        .bind(end)
        .bind(viewer_uid)
        .bind(query.size() as i64 + 1);
    for uid in authors.keys() {
        statement = statement.bind(*uid);
    }
    let rows = statement.fetch_all(db).await?;
    let opener = copies::Opener::of_rows(db, &rows, 3).await?;
    rows.iter()
        .map(|row| {
            let uid: i64 = row.try_get("author_uid")?;
            let author = authors.get(&uid).ok_or_else(not_found)?;
            decode(row, author.clone(), &opener)
        })
        .collect()
}

fn finish(mut posts: Vec<ProfilePost>, size: usize) -> FollowingPosts {
    let more = posts.len() > size;
    posts.truncate(size);
    let next_before = posts.last().filter(|_| more).map(|post| post.id);
    FollowingPosts { posts, next_before }
}

pub(super) async fn page(
    db: &Db,
    access: &ProfileAccess,
    query: &ProfilePostQuery,
    id: Option<i64>,
) -> Result<FollowingPosts, ApiError> {
    let author = access.author.user();
    let authors = HashMap::from([(author.uid, UserRef::from(author))]);
    Ok(finish(
        read(db, &authors, access.viewer_uid, query, id).await?,
        query.size(),
    ))
}

/// The feed walks the subscription key. The account list uses the public name
/// as a stable cursor so no internal account number leaves the server.
enum Position<'a> {
    Feed(i64),
    Accounts(&'a str),
}

struct Batch {
    visible: Vec<(i64, UserRef)>,
    // An internal position can cross invisible rows. Only visible usernames
    // are ever used in a continuation sent to the reader.
    next: Option<(i64, String)>,
}

/// The account picker and the news feed share the exact same decision. A
/// follow only contributes a candidate for the normal profile access check.
async fn batch(
    state: &AppState,
    caller: &Caller<'_>,
    position: Position<'_>,
) -> Result<Batch, ApiError> {
    let me = caller.user.ok_or_else(not_found)?;
    let muted = match position {
        Position::Feed(_) => {
            "AND NOT EXISTS (SELECT 1 FROM profile_post_mutes x WHERE x.viewer_uid=f.follower_uid AND x.author_uid=f.author_uid)"
        }
        Position::Accounts(_) => "",
    };
    let key = match position {
        Position::Feed(_) => "f.author_uid",
        Position::Accounts(_) => "f.author",
    };
    let sql = format!(
        "SELECT u.username,u.display_name,u.avatar_kind,u.avatar_color,u.avatar_image,
                u.reply_preference,u.uid
         FROM profile_follows f JOIN users u ON u.uid=f.author_uid AND u.username=f.author
         WHERE f.follower_uid=$1 AND f.follower=$2 AND {key}>$3 AND u.password_hash <> '!purging' {muted}
         AND NOT EXISTS (SELECT 1 FROM blocks b
             WHERE (b.blocker=f.follower AND b.blocked=f.author)
                OR (b.blocker=f.author AND b.blocked=f.follower))
         ORDER BY {key} LIMIT 100",
    );
    let statement = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(me.uid)
        .bind(&me.username);
    let rows = match position {
        Position::Feed(after) => statement.bind(after),
        Position::Accounts(after) => statement.bind(after),
    }
    .fetch_all(&state.db)
    .await?;
    let next = match rows.get(99) {
        Some(last) => Some((last.try_get("uid")?, last.try_get("username")?)),
        None => None,
    };
    let names = rows
        .iter()
        .map(|row| row.try_get("username"))
        .collect::<sqlx::Result<Vec<String>>>()?;
    let seen = seen_among(state, caller, &names).await?;
    let policies = social_policy::authors(state, &names).await?;
    let mut visible = Vec::with_capacity(seen.len());
    for (row, name) in rows.iter().zip(names) {
        if seen.contains_key(&name) {
            let Some(policy) = policies.get(&name) else {
                continue;
            };
            if !(policy.profile_posts && policy.post_follows) {
                continue;
            }
            visible.push((row.try_get("uid")?, row_user_ref(row)?));
        }
    }
    Ok(Batch { visible, next })
}

pub(super) async fn followed_accounts(
    state: &AppState,
    caller: &Caller<'_>,
    query: &FollowedAccountsQuery,
) -> Result<FollowedAccounts, ApiError> {
    let mut after = match query.before.as_deref() {
        None | Some("") => String::new(),
        Some(cursor) => {
            let parts = decode_cursor(cursor, 2)?;
            if parts[0] != "following" || !crate::api::names::could_be_username(&parts[1]) {
                return Err(ApiError::invalid("Invalid continuation", "before"));
            }
            parts[1].clone()
        }
    };
    let limit = query.limit.unwrap_or(20).clamp(1, 50) as usize;
    let mut accounts: Vec<UserRef> = Vec::with_capacity(limit);
    loop {
        let Batch { visible, next } = batch(state, caller, Position::Accounts(&after)).await?;
        for (_, user) in visible {
            if accounts.len() == limit {
                let next_before =
                    Some(encode_cursor(&["following", &accounts[limit - 1].username]));
                return Ok(FollowedAccounts {
                    accounts,
                    next_before,
                });
            }
            accounts.push(user);
        }
        let Some((_, name)) = next else { break };
        after = name;
    }
    Ok(FollowedAccounts {
        accounts,
        next_before: None,
    })
}

/// Merge only the newest visible page from each batch. Hidden authors cannot
/// displace a visible update or supply the id of a continuation.
pub(super) async fn following(
    state: &AppState,
    caller: &Caller<'_>,
    query: &ProfilePostQuery,
) -> Result<FollowingPosts, ApiError> {
    let me = caller.user.ok_or_else(not_found)?;
    let mut after = 0_i64;
    let mut posts = Vec::new();
    loop {
        let Batch { visible, next } = batch(state, caller, Position::Feed(after)).await?;
        let authors = visible.into_iter().collect();
        posts.extend(read(&state.db, &authors, Some(me.uid), query, None).await?);
        posts.sort_unstable_by_key(|post| std::cmp::Reverse(post.id));
        posts.truncate(query.size() + 1);
        let Some((uid, _)) = next else { break };
        after = uid;
    }
    let mut boosted = reactions::boosts(state, me, query.before, query.size() + 1).await?;
    boosted.extend(posts);
    boosted.sort_by_key(|post| std::cmp::Reverse(post.id));
    boosted.dedup_by_key(|post| post.id);
    Ok(finish(boosted, query.size()))
}
