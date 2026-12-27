//! A timeline entry belongs to its recipient and to its *outer* actor.
//! For an announcement, check the author independently as well. Reuse this
//! selection for reports and again under the account lock for interactions.
use super::*;
use sqlx::any::AnyRow;
use std::collections::HashMap;

impl ApPage {
    fn limit(&self) -> usize {
        usize::from(self.limit.unwrap_or(20).clamp(1, 50))
    }
    fn after(&self, list: &str) -> Result<Option<(i64, String)>, ApiError> {
        let Some(raw) = self.cursor.as_deref() else {
            return Ok(None);
        };
        let bad = || ApiError::invalid("Invalid cursor", "cursor");
        if raw.len() > 8192 {
            return Err(bad());
        }
        let fields = api::decode_cursor(raw, 3)?;
        if fields[0] != list || fields[2].is_empty() || fields[2].contains('\0') {
            return Err(bad());
        }
        Ok(Some((api::cursor_int(&fields[1])?, fields[2].clone())))
    }
}

fn cursor(list: &str, time: i64, key: &str) -> String {
    api::encode_cursor(&[list, &time.to_string(), key])
}

pub(super) async fn host(state: &AppState, host: &str, incoming: bool) -> Result<(), ApiError> {
    if !policy::host_allowed(state, host, incoming).await? {
        return Err(not_found());
    }
    Ok(())
}

fn following(state: &str) -> Result<ApFollowing, ApiError> {
    match state {
        "none" => Ok(ApFollowing::None),
        "pending" => Ok(ApFollowing::Pending),
        "accepted" => Ok(ApFollowing::Accepted),
        _ => Err(invalid()),
    }
}

fn account_row(row: &AnyRow) -> Result<ApAccount, ApiError> {
    Ok(ApAccount {
        id: row.try_get(0)?,
        username: row.try_get(1)?,
        host: row.try_get(2)?,
        name: row.try_get(3)?,
        following: following(row.try_get::<String, _>(4)?.as_str())?,
        muted: row.try_get::<i64, _>(5)? != 0,
        blocked: row.try_get::<i64, _>(6)? != 0,
    })
}

// A direct lookup is only for a known id. The list mode selects the union
// of this account's own settings, never the instance-wide actor cache.
const ACCOUNTS: &str = "SELECT a.id,a.username,a.host,a.name,COALESCE(o.state,'none'),
    CASE WHEN m.remote IS NULL THEN 0 ELSE 1 END,
    CASE WHEN b.remote IS NULL THEN 0 ELSE 1 END
    FROM ap_actors a
    LEFT JOIN ap_follows o ON o.local_uid=$1 AND o.remote=a.id AND o.direction='out'
    LEFT JOIN ap_moderation m ON m.local_uid=$1 AND m.remote=a.id AND m.kind='mute'
    LEFT JOIN ap_moderation b ON b.local_uid=$1 AND b.remote=a.id AND b.kind='block'
    WHERE (($2<>'' AND a.id=$2) OR ($2='' AND a.id>$3
        AND (o.remote IS NOT NULL OR m.remote IS NOT NULL OR b.remote IS NOT NULL)))
    ORDER BY a.id LIMIT $4";

pub(super) async fn account(
    conn: &mut AnyConnection,
    uid: i64,
    id: &str,
) -> Result<ApAccount, ApiError> {
    if id.is_empty() || id.contains('\0') {
        return Err(not_found());
    }
    let row = sqlx::query(ACCOUNTS)
        .bind(uid)
        .bind(id)
        .bind("")
        .bind(1_i64)
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
    account_row(&row)
}

pub(super) async fn accounts(
    state: &AppState,
    me: &User,
    page: ApPage,
) -> Result<ApAccounts, ApiError> {
    let after = page
        .after("accounts")?
        .map(|(_, id)| id)
        .unwrap_or_default();
    let rows = sqlx::query(ACCOUNTS)
        .bind(me.uid)
        .bind("")
        .bind(after)
        .bind(page.limit() as i64 + 1)
        .fetch_all(&state.db)
        .await?;
    let accounts = rows
        .iter()
        .take(page.limit())
        .map(account_row)
        .collect::<Result<Vec<_>, _>>()?;
    let next =
        (rows.len() > page.limit()).then(|| cursor("accounts", 0, &accounts[page.limit() - 1].id));
    Ok(ApAccounts { accounts, next })
}

pub(super) async fn interactions(
    state: &AppState,
    me: &User,
    page: ApPage,
) -> Result<ApInteractions, ApiError> {
    let (at, id) = page
        .after("interactions")?
        .unwrap_or((i64::MAX, String::new()));
    let rows = sqlx::query(
        "SELECT entry,object,remote,kind,created_at FROM (
            SELECT activity AS entry,object,remote,kind,created_at FROM ap_reactions
               WHERE local_uid=$1 AND direction='out'
            UNION ALL SELECT id,object,remote,'Reply',created_at FROM ap_replies WHERE local_uid=$1
         ) AS mine WHERE created_at<$2 OR (created_at=$2 AND entry<$3)
         ORDER BY created_at DESC,entry DESC LIMIT $4",
    )
    .bind(me.uid)
    .bind(at)
    .bind(id)
    .bind(page.limit() as i64 + 1)
    .fetch_all(&state.db)
    .await?;
    let mut interactions = Vec::new();
    for row in rows.iter().take(page.limit()) {
        let kind = match row.try_get::<String, _>(3)?.as_str() {
            "Like" => ApInteractionKind::Like,
            "Announce" => ApInteractionKind::Announce,
            "Reply" => ApInteractionKind::Reply,
            _ => return Err(invalid()),
        };
        interactions.push(ApInteraction {
            id: row.try_get(0)?,
            post: row.try_get(1)?,
            actor: row.try_get(2)?,
            kind,
            created_at: row.try_get(4)?,
        });
    }
    let next = (rows.len() > page.limit()).then(|| {
        let last = &interactions[page.limit() - 1];
        cursor("interactions", last.created_at, &last.id)
    });
    Ok(ApInteractions { interactions, next })
}

const VISIBLE:&str="SELECT p.id,f.activity,p.url,p.body,p.published_at,p.reply_to,
    a.id,a.username,a.host,a.name,COALESCE(af.state,'none'),f.kind,
    b.id,b.username,b.host,b.name,
    CASE WHEN liked.activity IS NULL THEN 0 ELSE 1 END,
    CASE WHEN announced.activity IS NULL THEN 0 ELSE 1 END,f.received_at
    FROM ap_feed f JOIN ap_posts p ON p.id=f.post AND p.deleted_at IS NULL
    JOIN ap_actors a ON a.id=p.actor JOIN ap_actors b ON b.id=f.actor
    JOIN ap_follows o ON o.remote=f.actor AND o.local_uid=f.local_uid AND o.direction='out' AND o.state='accepted'
    LEFT JOIN ap_follows af ON af.remote=p.actor AND af.local_uid=f.local_uid AND af.direction='out'
    LEFT JOIN ap_reactions liked ON liked.local_uid=f.local_uid AND liked.remote=p.actor AND liked.object=p.id
        AND liked.direction='out' AND liked.kind='Like'
    LEFT JOIN ap_reactions announced ON announced.local_uid=f.local_uid AND announced.remote=p.actor AND announced.object=p.id
        AND announced.direction='out' AND announced.kind='Announce'
    WHERE f.local_uid=$1 AND ($2='' OR f.post=$2) AND f.received_at<=$3
        AND ((f.kind='Create' AND f.actor=p.actor) OR (f.kind='Announce' AND $4=1))
        AND (p.reply_to IS NULL OR $5=1)
        AND NOT EXISTS(SELECT 1 FROM ap_moderation m WHERE m.local_uid=f.local_uid AND m.remote IN (p.actor,f.actor))
    ORDER BY f.received_at DESC,f.activity DESC LIMIT $6 OFFSET $7";

fn link(url: &str, host: &str) -> bool {
    Url::parse(url).is_ok_and(|parsed| {
        parsed.scheme() == "https"
            && parsed.authority() == host
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.as_str() == url
    })
}

fn post_row(row: &AnyRow) -> Result<ApPost, ApiError> {
    let author = ApAccount {
        id: row.try_get(6)?,
        username: row.try_get(7)?,
        host: row.try_get(8)?,
        name: row.try_get(9)?,
        following: following(&row.try_get::<String, _>(10)?)?,
        muted: false,
        blocked: false,
    };
    let announced_by = if row.try_get::<String, _>(11)? == "Announce" {
        Some(ApAccount {
            id: row.try_get(12)?,
            username: row.try_get(13)?,
            host: row.try_get(14)?,
            name: row.try_get(15)?,
            following: ApFollowing::Accepted,
            muted: false,
            blocked: false,
        })
    } else {
        None
    };
    let id: String = row.try_get(0)?;
    let mut url: String = row.try_get(2)?;
    if !link(&url, &author.host) {
        url = id.clone();
    }
    if !link(&id, &author.host)
        || !link(&author.id, &author.host)
        || announced_by
            .as_ref()
            .is_some_and(|by| !link(&by.id, &by.host))
    {
        return Err(not_found());
    }
    Ok(ApPost {
        id,
        activity: row.try_get(1)?,
        url,
        author,
        announced_by,
        body: row.try_get(3)?,
        published_at: row.try_get(4)?,
        reply_to: row.try_get(5)?,
        liked: row.try_get::<i64, _>(16)? != 0,
        announced: row.try_get::<i64, _>(17)? != 0,
    })
}

async fn permitted(
    state: &AppState,
    post: &ApPost,
    cache: &mut HashMap<String, bool>,
) -> Result<bool, ApiError> {
    for actor in std::iter::once(&post.author).chain(&post.announced_by) {
        let allowed = if let Some(allowed) = cache.get(&actor.host) {
            *allowed
        } else {
            let allowed = policy::host_allowed(state, &actor.host, true).await?;
            cache.insert(actor.host.clone(), allowed);
            allowed
        };
        if !allowed {
            return Ok(false);
        }
    }
    Ok(true)
}

// Most of the time the query reads a single page. A block on an entire
// host can hide many rows at once. Never put a hidden activity URL into
// the continuation. An offset applies only within one receipt second.
pub(super) async fn feed(state: &AppState, me: &User, page: ApPage) -> Result<ApFeed, ApiError> {
    let (mut at, mut skip) = match page.after("feed")? {
        None => (i64::MAX, 0),
        Some((at, offset)) => {
            let skip = api::cursor_int(&offset)?;
            if !(0..=api::OFFSET_MAX).contains(&skip) {
                return Err(ApiError::invalid("Invalid cursor", "cursor"));
            }
            (at, skip)
        }
    };
    let policy = social_policy::load(state, Some(me)).await?;
    let mut hosts = HashMap::new();
    let mut posts = Vec::new();
    let mut next = None;
    for _ in 0..4 {
        let take = page.limit().max(20);
        let rows = sqlx::query(VISIBLE)
            .bind(me.uid)
            .bind("")
            .bind(at)
            .bind(i64::from(policy.post_boosts))
            .bind(i64::from(policy.post_replies))
            .bind(take as i64 + 1)
            .bind(skip)
            .fetch_all(&state.db)
            .await?;
        let mut used = 0;
        for row in rows.iter().take(take) {
            let post = post_row(row)?;
            let received: i64 = row.try_get(18)?;
            skip = if at == received { skip + 1 } else { 1 };
            at = received;
            used += 1;
            if permitted(state, &post, &mut hosts).await? {
                posts.push(post);
                if posts.len() == page.limit() {
                    break;
                }
            }
        }
        next = (used < rows.len()).then(|| cursor("feed", at, &skip.to_string()));
        if next.is_none() || posts.len() == page.limit() {
            break;
        }
    }
    check(state, me, Need::Feed).await?;
    Ok(ApFeed { posts, next })
}

pub(super) async fn target(state: &AppState, me: &User, id: &str) -> Result<ApPost, ApiError> {
    if id.is_empty() || id.contains('\0') {
        return Err(not_found());
    }
    let policy = social_policy::load(state, Some(me)).await?;
    let rows = sqlx::query(VISIBLE)
        .bind(me.uid)
        .bind(id)
        .bind(i64::MAX)
        .bind(i64::from(policy.post_boosts))
        .bind(i64::from(policy.post_replies))
        .bind(50_i64)
        .bind(0_i64)
        .fetch_all(&state.db)
        .await?;
    let mut hosts = HashMap::new();
    for row in rows {
        let post = post_row(&row)?;
        if permitted(state, &post, &mut hosts).await? {
            return Ok(post);
        }
    }
    Err(not_found())
}

/// Confirm that the exact, previously host-checked item is still eligible.
pub(super) async fn recheck(
    conn: &mut AnyConnection,
    me: &User,
    post: &ApPost,
) -> Result<(), ApiError> {
    let policy = social_policy::author_in(conn, &me.username).await?;
    let row=sqlx::query("SELECT 1 FROM ap_feed f JOIN ap_posts p ON p.id=f.post
            JOIN ap_follows o ON f.actor=o.remote AND f.local_uid=o.local_uid AND o.direction='out'
            WHERE f.local_uid=$1 AND f.activity=$2 AND p.id=$3 AND p.actor=$4 AND f.actor=$5
              AND f.kind=$6 AND o.state='accepted' AND p.deleted_at IS NULL
              AND (p.reply_to IS NULL OR $7=1)
              AND NOT EXISTS(SELECT 1 FROM ap_moderation m WHERE m.local_uid=f.local_uid AND m.remote IN(p.actor,f.actor))")
        .bind(me.uid).bind(&post.activity).bind(&post.id).bind(&post.author.id)
        .bind(&post.announced_by.as_ref().unwrap_or(&post.author).id)
        .bind(if post.announced_by.is_some(){"Announce"}else{"Create"})
        .bind(i64::from(policy.post_replies)).fetch_optional(conn).await?;
    if row.is_none() || (post.announced_by.is_some() && !policy.post_boosts) {
        return Err(not_found());
    }
    Ok(())
}
