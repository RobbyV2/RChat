//! Follow notifications are a read-time projection. No reply writes to its followers.
use axum::{
    Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use super::interactions::FOLLOWING;
use crate::{
    api::{
        ApiError, Authed, Paged, cursor_int, decode_cursor, encode_cursor,
        inbox::{Gate, INBOX_PAGE, InboxItem, InboxKind, InboxSource, not_blocked},
        pings::excerpt,
        user_from, user_refs,
    },
    crypt::body::{Opener, Parts, Scope},
    db::{Db, LIVE_MESSAGE, User},
    state::AppState,
};

#[derive(Deserialize, IntoParams)]
pub struct FollowQuery {
    /// Only follows on this server.
    pub server: Option<String>,
    /// Opaque cursor from the previous X-Next-Cursor header.
    pub cursor: Option<String>,
}

/// A thread the authenticated reader follows and may still open.
#[derive(Serialize, ToSchema)]
pub struct ThreadFollow {
    /// Opening message of the thread.
    pub root_id: i64,
    /// Channel that holds the thread.
    pub channel_id: i64,
    /// Server name.
    pub server: String,
    /// All replies (all) or only personal mentions (mentions).
    pub level: String,
    /// Whether a reply is waiting in Following.
    pub unread: bool,
}

/// Unread activity in visible followed threads.
#[derive(Serialize, ToSchema)]
pub struct FollowUnread {
    /// Number of followed threads with unread activity.
    pub count: i64,
    /// Time of the latest unread reply in Unix seconds.
    pub latest_at: Option<i64>,
}

// Bind the reader, account creation time and optional server on all three paths.
// Look up the last eligible reply with the thread index. A personal mention or
// reply keeps its own ping, including after that ping was marked read.
fn activity(gate: &Gate) -> String {
    let hidden = Gate::not_in("c.id", &gate.hidden);
    let history = Gate::not_in("c.id", &gate.no_history);
    let floor = if history.is_empty() {
        "CAST(NULL AS BIGINT)".to_owned()
    } else {
        format!("CASE WHEN 1=1{history} THEN NULL ELSE mem.joined_at END")
    };
    let blocked = not_blocked("m.author");
    let replies = replies();
    format!(
        "WITH roots AS (
            SELECT f.root_id, f.level, c.id AS channel_id, c.server, c.name AS channel_name,
                   s.display_name, p.title, m.expires_at, COALESCE(rs.last_read,0) AS watermark,
                   {floor} AS since
            FROM thread_follows f JOIN messages m ON m.id=f.root_id
            JOIN channels c ON c.id=m.channel_id JOIN servers s ON s.name=c.server
            JOIN members mem ON mem.server=c.server AND mem.username=f.username
            LEFT JOIN forum_posts p ON p.message_id=f.root_id AND p.channel_id=c.id
            LEFT JOIN read_state rs ON rs.username=f.username AND rs.scope='t'||f.root_id
            WHERE f.username=$1 AND f.created_at>=$2 AND {FOLLOWING} AND ($3='' OR c.server=$3)
              AND c.kind='text' AND (COALESCE(c.subkind,'')<>'forum' OR p.message_id IS NOT NULL)
              AND m.thread_root_id IS NULL AND m.kind IN ('user','poll') AND {LIVE_MESSAGE}
              {hidden}{blocked} AND ({floor} IS NULL OR m.created_at>=mem.joined_at)
        ), activity AS (
            SELECT r.*, (SELECT m.id FROM messages m WHERE {replies}
                         ORDER BY m.id DESC LIMIT 1) AS latest
            FROM roots r
        )"
    )
}

fn replies() -> String {
    format!(
        "m.thread_root_id=r.root_id AND m.channel_id=r.channel_id AND m.author<>$1
         AND (r.since IS NULL OR m.created_at>=r.since) AND {LIVE_MESSAGE}{blocked}
         AND NOT EXISTS (SELECT 1 FROM pings pp WHERE pp.username=$1 AND pp.message_id=m.id
                         AND pp.kind IN ('mention','reply') AND pp.seen IN (0,1))",
        blocked = not_blocked("m.author")
    )
}

const UNREAD: &str = "r.level='all' AND COALESCE(r.latest,0)>r.watermark";

#[utoipa::path(get, path="/api/v1/me/follows", operation_id="forum_follows", tag="Forums",
    summary="List followed posts and threads", description="Up to 50 visible follows of the signed-in account, newest root first.",
    params(FollowQuery), responses((status=200,description="Visible follows",body=Vec<ThreadFollow>,
        headers(("x-next-cursor"=String,description="Cursor for the next page, absent on the last page")))),
    security(("bearer"=[])))]
pub async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<FollowQuery>,
) -> Result<Paged<ThreadFollow>, ApiError> {
    let db = state.read();
    let gate = Gate::load(&db, &user).await?;
    let server = q.server.unwrap_or_default().trim().to_lowercase();
    if server.contains('\0') {
        return Err(ApiError::invalid("Invalid server", "server"));
    }
    let before = match q.cursor.as_deref().filter(|v| !v.is_empty()) {
        Some(raw) => cursor_int(&decode_cursor(raw, 1)?[0])?,
        None => i64::MAX,
    };
    let sql = format!(
        "{} SELECT r.root_id, r.channel_id, r.server, r.level,
            CAST(CASE WHEN {UNREAD} THEN 1 ELSE 0 END AS BIGINT)
         FROM activity r WHERE r.root_id<$4 ORDER BY r.root_id DESC LIMIT 51",
        activity(&gate)
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&user.username)
        .bind(user.created_at)
        .bind(server)
        .bind(before)
        .fetch_all(&db)
        .await?;
    let mut items = Vec::new();
    for row in rows.iter().take(INBOX_PAGE as usize) {
        items.push(ThreadFollow {
            root_id: row.try_get(0)?,
            channel_id: row.try_get(1)?,
            server: row.try_get(2)?,
            level: row.try_get(3)?,
            unread: row.try_get::<i64, _>(4)? != 0,
        });
    }
    let next = items
        .last()
        .filter(|_| rows.len() > items.len())
        .map(|v| encode_cursor(&[&v.root_id.to_string()]));
    Ok(Paged(items, next))
}

#[utoipa::path(get, path="/api/v1/me/follows/unread", operation_id="forum_follows_unread", tag="Forums",
    summary="Count unread follows", description="Count visible threads with unread replies, excluding personal pings.",
    responses((status=200,description="Unread follow count and latest reply time",body=FollowUnread)),
    security(("bearer"=[])))]
pub async fn unread(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<FollowUnread>, ApiError> {
    let db = state.read();
    let gate = Gate::load(&db, &user).await?;
    let sql = format!(
        "{} SELECT COUNT(*), MAX(z.created_at) FROM activity r JOIN messages z ON z.id=r.latest
         WHERE {UNREAD}",
        activity(&gate)
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&user.username)
        .bind(user.created_at)
        .bind("")
        .fetch_one(&db)
        .await?;
    Ok(Json(FollowUnread {
        count: row.try_get(0)?,
        latest_at: row.try_get(1)?,
    }))
}

pub(in crate::api) async fn items(
    db: &Db,
    user: &User,
    gate: &Gate,
    server: Option<&str>,
    unread_only: bool,
    before: (i64, i64),
    limit: i64,
) -> Result<Vec<InboxItem>, ApiError> {
    // Limit read history before applying the cursor. Otherwise each page
    // would add another 50 old, already-read follows.
    let history = if unread_only {
        ""
    } else {
        " UNION ALL SELECT * FROM (SELECT * FROM listed WHERE unseen=0
          ORDER BY at_time DESC, root_id DESC LIMIT 50) recent"
    };
    let sql = format!(
        "{}, listed AS (
            SELECT r.*, z.created_at AS at_time, z.author, z.expires_at AS reply_expiry,
                   CASE WHEN {UNREAD} THEN 1 ELSE 0 END AS unseen
            FROM activity r JOIN messages z ON z.id=COALESCE(r.latest,r.root_id)
        ), eligible AS (SELECT * FROM listed WHERE unseen=1{history})
        SELECT r.root_id, r.channel_id, r.server, r.display_name, r.channel_name, r.title,
               r.latest, r.at_time, r.author, r.expires_at, r.reply_expiry,
               CASE WHEN r.unseen=1 THEN (SELECT COUNT(*) FROM messages m WHERE {}
                   AND m.id>r.watermark AND m.id<=r.latest) ELSE 0 END AS replies,
               opening.author, opening.content, opening.body
        FROM eligible r JOIN messages opening ON opening.id=r.root_id WHERE (r.at_time,r.root_id)<($4,$5)
        ORDER BY r.at_time DESC,r.root_id DESC LIMIT $6",
        activity(gate),
        replies()
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&user.username)
        .bind(user.created_at)
        .bind(server.unwrap_or_default())
        .bind(before.0)
        .bind(before.1)
        .bind(limit)
        .fetch_all(db)
        .await?;
    let actors = rows
        .iter()
        .map(|row| row.try_get::<String, _>(8))
        .collect::<sqlx::Result<Vec<_>>>()?;
    let refs = user_refs(db, &actors).await;
    let opener = Opener::of_rows(db, &rows, 14).await?;
    let mut out = Vec::new();
    for (row, actor) in rows.iter().zip(actors) {
        let root = row.try_get(0)?;
        let count: i64 = row.try_get(11)?;
        let expires_at = [row.try_get::<Option<i64>, _>(9)?, row.try_get(10)?]
            .into_iter()
            .flatten()
            .min();
        let channel = row.try_get::<i64, _>(1)?;
        let content = if expires_at.is_some() {
            None
        } else if let Some(title) = row.try_get::<Option<String>, _>(5)? {
            Some(title)
        } else {
            let text = opener
                .message(
                    root,
                    Scope::of(Some(channel), None),
                    &row.try_get::<String, _>(12)?,
                    row.try_get::<Option<Vec<u8>>, _>(14)?.as_deref(),
                    Parts::text(row.try_get::<String, _>(13)?),
                )
                .parts
                .content;
            Some(excerpt(&text))
        };
        out.push(InboxItem {
            source: InboxSource::Follow,
            id: root,
            kind: InboxKind::Following,
            unread: count > 0,
            created_at: row.try_get(7)?,
            expires_at,
            actor: user_from(&refs, &actor),
            emoji: None,
            role: None,
            group_kinds: vec![],
            scope: Some(format!("c{channel}")),
            server: Some(row.try_get(2)?),
            server_name: row.try_get(3)?,
            channel_name: Some(row.try_get(4)?),
            message_id: Some(row.try_get::<Option<i64>, _>(6)?.unwrap_or(root)),
            thread_root_id: Some(root),
            content,
            new_replies: Some(count),
            media_filename: None,
            media_spoiler: false,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        forum::interactions::{self, ForumFollow},
        inbox::list_inbox,
        messages::mark_read_batch,
        test_util::{add_member, done, mem_user, restrict_ruled, temp_state},
    };
    use axum::extract::Path;
    use serde_json::json;

    #[tokio::test]
    async fn following_is_opt_in_coalesced_and_rechecks_visibility() {
        let (state, path) = temp_state("forum_follow_notifications").await;
        let db = &state.db;
        for name in ["reader", "author"] {
            crate::db::NewUser::plain(name)
                .hash("x")
                .at(1)
                .add(db)
                .await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let reader = || {
            let mut user = mem_user("reader", false);
            user.created_at = 1;
            Authed(user)
        };
        let channel: i64 = sqlx::query_scalar("INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('rchat','help','text','forum',1) RETURNING id")
            .fetch_one(db).await.unwrap();
        let root: i64 = sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'author','Title',2) RETURNING id")
            .bind(channel).fetch_one(db).await.unwrap();
        sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,post_type,created_at,last_activity_at) VALUES($1,$2,'author','Opening hours','question',2,2)")
            .bind(root).bind(channel).execute(db).await.unwrap();
        let follow = |level: &str| {
            interactions::follow(
                State(state.clone()),
                reader(),
                Path(root),
                Json(ForumFollow {
                    level: level.to_owned(),
                }),
            )
        };
        let _ = follow("all").await.unwrap();
        let reply = |at: i64| async move {
            sqlx::query_scalar::<_,i64>("INSERT INTO messages(channel_id,thread_root_id,author,content,created_at) VALUES($1,$2,'author','Reply',$3) RETURNING id")
                .bind(channel).bind(root).bind(at).fetch_one(db).await.unwrap()
        };
        reply(3).await;
        let last = reply(4).await;
        let mention = reply(5).await;
        sqlx::query("INSERT INTO pings(username,kind,scope,server,message_id,thread_root_id,actor,created_at) VALUES('reader','mention',$1,'rchat',$2,$3,'author',5)")
            .bind(format!("c{channel}")).bind(mention).bind(root).execute(db).await.unwrap();
        let page = |query| {
            list_inbox(
                State(state.clone()),
                reader(),
                Query(serde_json::from_value(query).unwrap()),
            )
        };
        let badge = || unread(State(state.clone()), reader());
        let before = page(json!({})).await.unwrap();
        assert_eq!(before.items.len(), 1);
        assert_eq!(before.items[0].kind, InboxKind::Mention);
        let mixed = page(json!({"include":"follows","limit":1})).await.unwrap();
        assert_eq!(mixed.items[0].kind, InboxKind::Mention);
        let next = page(json!({"include":"follows","cursor":mixed.next}))
            .await
            .unwrap();
        assert_eq!(next.items.len(), 1);
        let item = &next.items[0];
        assert_eq!(item.source, InboxSource::Follow);
        assert_eq!(item.thread_root_id, Some(root));
        assert_eq!(item.message_id, Some(last));
        assert_eq!(item.new_replies, Some(2));
        assert_eq!(item.content.as_deref(), Some("Opening hours"));
        let counts = badge().await.unwrap();
        assert_eq!((counts.count, counts.latest_at), (1, Some(4)));
        let _ = follow("mentions").await.unwrap();
        assert_eq!(badge().await.unwrap().count, 0);
        let _ = follow("all").await.unwrap();
        let req = serde_json::from_value(json!({"scopes":[format!("t{root}")]})).unwrap();
        let _ = mark_read_batch(State(state.clone()), reader(), Json(req))
            .await
            .unwrap();
        assert_eq!(badge().await.unwrap().count, 0);
        let following =
            |unread| page(json!({"include":"follows","kind":"following","unread":unread}));
        assert!(following(true).await.unwrap().items.is_empty());
        assert!(!following(false).await.unwrap().items[0].unread);
        reply(6).await;
        assert_eq!(following(true).await.unwrap().items[0].new_replies, Some(1));
        sqlx::query("INSERT INTO channel_perms(channel_id,subject,can_view,can_send,can_read_history) VALUES($1,'u:author',1,1,1)")
            .bind(channel).execute(db).await.unwrap();
        restrict_ruled(db).await;
        assert_eq!(badge().await.unwrap().count, 0);
        assert!(following(false).await.unwrap().items.is_empty());
        let follows = list(
            State(state.clone()),
            reader(),
            Query(FollowQuery {
                server: Some("rchat".into()),
                cursor: None,
            }),
        )
        .await
        .unwrap();
        assert!(follows.0.is_empty());
        done(state, path).await;
    }
}
