//! The facts of an event as they are when its job runs: the member's roles, bits, account age,
//! time as a member and gate, the channel's category, and what the message holds.

use std::collections::BTreeMap;

use rchat_automation::eval::{Content, Event, Id, Member};
use rchat_automation::onboarding::Gate;
use rchat_perms::Mask;
use sqlx::{AnyConnection, Row};

use crate::api::access::plain_member_perms_in;
use crate::crypt::body::{Opened, Parts, Scope as SealScope, open_body_on};
use crate::state::AppState;

/// Fills `ev` with what it promises, read now on `conn`.
pub async fn load(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    ev: &mut Event,
) -> sqlx::Result<()> {
    if let Some(m) = &mut ev.member {
        member(conn, server, m).await?;
    }
    if let Some(Id::Num(channel)) = ev.channel {
        ev.category = sqlx::query("SELECT category_id FROM channels WHERE id = $1 AND server = $2")
            .bind(channel)
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?
            .and_then(|r| r.try_get::<Option<i64>, _>(0).ok().flatten())
            .map(Id::Num);
    }
    let reads = matches!(
        ev.kind.as_str(),
        "message_sent" | "message_edited" | "reaction_added" | "reaction_removed"
    );
    if let (true, Some(Id::Num(id)), Some(Id::Num(channel))) = (reads, &ev.message, &ev.channel) {
        ev.content = Box::pin(message(conn, state, server, *id, *channel)).await?;
    }
    Ok(())
}

/// Fills a sample event of a dry run with what it may read: the category of a channel of
/// `server`, and the facts of a member of `server`. A stored message is never read: the sample
/// holds what its message says, and anyone else is a name only.
pub async fn load_sample(
    conn: &mut AnyConnection,
    server: &str,
    ev: &mut Event,
) -> sqlx::Result<()> {
    ev.message = None;
    ev.cause.clear();
    if let Some(Id::Num(channel)) = ev.channel {
        ev.category = sqlx::query("SELECT category_id FROM channels WHERE id = $1 AND server = $2")
            .bind(channel)
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?
            .and_then(|r| r.try_get::<Option<i64>, _>(0).ok().flatten())
            .map(Id::Num);
    }
    if let Some(m) = &mut ev.member {
        let here = sqlx::query("SELECT 1 FROM members WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(&m.name)
            .fetch_optional(&mut *conn)
            .await?
            .is_some();
        *m = Member {
            name: std::mem::take(&mut m.name),
            ..Member::default()
        };
        if here {
            member(conn, server, m).await?;
        }
    }
    Ok(())
}

async fn member(conn: &mut AnyConnection, server: &str, m: &mut Member) -> sqlx::Result<()> {
    let row = sqlx::query("SELECT u.display_name, u.created_at, m.joined_at, m.gate FROM users u LEFT JOIN members m ON m.server = $1 AND m.username = u.username WHERE u.username = $2")
        .bind(server)
        .bind(&m.name)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else {
        return Ok(());
    };
    m.display = row.try_get(0)?;
    m.created_at = row.try_get(1)?;
    m.joined_at = row.try_get(2)?;
    let gate: Option<i64> = row.try_get(3)?;
    let Some(gate) = gate else {
        m.roles.clear();
        m.bits = 0;
        return Ok(());
    };
    m.gate = u8::try_from(gate)
        .ok()
        .and_then(|g| Gate::try_from(g).ok())
        .unwrap_or(Gate::Held);
    m.roles = sqlx::query(
        "SELECT role_id FROM user_roles WHERE server = $1 AND username = $2 ORDER BY role_id",
    )
    .bind(server)
    .bind(&m.name)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| r.try_get::<i64, _>(0).map(Id::Num))
    .collect::<sqlx::Result<_>>()?;
    m.bits = plain_member_perms_in(&mut *conn, server, &m.name).await? as Mask;
    Ok(())
}

/// What a message of `channel` holds now. An end-to-end encrypted message keeps its text, poll,
/// reply, thread and reactions from the server; one that is gone holds nothing.
async fn message(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    id: i64,
    channel: i64,
) -> sqlx::Result<Option<Content>> {
    let row = sqlx::query("SELECT m.content, m.body, m.author, m.kind, m.media_id, m.reply_to, m.thread_root_id, m.group_mentions, m.media_filename, m.media_alt, EXISTS(SELECT 1 FROM e2ee_bodies e WHERE e.message_id = m.id) FROM messages m WHERE m.id = $1 AND m.channel_id = $2 AND m.expires_at IS NULL")
        .bind(id)
        .bind(channel)
        .fetch_optional(&mut *conn)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let encrypted = row.try_get::<bool, _>(10).unwrap_or(false)
        || row.try_get::<i64, _>(10).is_ok_and(|n| n != 0);
    let groups: Option<String> = row.try_get(7)?;
    let mut mentions: Vec<String> = groups
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let attachments = u32::from(row.try_get::<Option<String>, _>(4)?.is_some());
    if encrypted {
        return Ok(Some(Content {
            encrypted: true,
            mentions,
            attachments,
            ..Content::default()
        }));
    }
    let author: String = row.try_get(2)?;
    let Opened { parts, unreadable } = open_body_on(
        crate::db::ring(&state.db),
        &mut *conn,
        id,
        SealScope::of(Some(channel), None),
        &author,
        row.try_get(1)?,
        Parts {
            content: row.try_get(0)?,
            embeds: None,
            filename: row.try_get(8)?,
            dropped: None,
            alt: row.try_get(9)?,
        },
    )
    .await?;
    if unreadable {
        return Ok(Some(Content {
            encrypted: true,
            mentions,
            attachments,
            ..Content::default()
        }));
    }
    mentions.extend(mentioned(conn, server, &parts.content).await?);
    let reactions: BTreeMap<String, u32> =
        sqlx::query("SELECT emoji, COUNT(*) FROM reactions WHERE message_id = $1 GROUP BY emoji")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| {
                Ok((
                    r.try_get::<String, _>(0)?,
                    u32::try_from(r.try_get::<i64, _>(1)?).unwrap_or(u32::MAX),
                ))
            })
            .collect::<sqlx::Result<_>>()?;
    Ok(Some(Content {
        text: Some(parts.content),
        encrypted: false,
        mentions,
        attachments,
        poll: row.try_get::<String, _>(3)? == "poll",
        reply: row.try_get::<Option<i64>, _>(5)?.is_some(),
        thread: row.try_get::<Option<i64>, _>(6)?.is_some(),
        reactions,
    }))
}

/// The members of `server` a text mentions, once per time each is written.
pub(super) async fn mentioned(
    conn: &mut AnyConnection,
    server: &str,
    text: &str,
) -> sqlx::Result<Vec<String>> {
    let names: Vec<String> = rchat_content::mentions::candidates(text)
        .into_iter()
        .take(MENTIONS_READ)
        .collect();
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let marks: Vec<String> = (0..names.len()).map(|i| format!("${}", i + 2)).collect();
    let sql = format!(
        "SELECT username FROM members WHERE server = $1 AND username IN ({})",
        marks.join(", ")
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for n in &names {
        q = q.bind(n);
    }
    let lower = text.to_lowercase();
    let mut out = Vec::new();
    for r in q.fetch_all(&mut *conn).await? {
        let name: String = r.try_get(0)?;
        let times = lower.matches(&format!("@{name}")).count().max(1);
        out.extend(std::iter::repeat_n(name, times));
    }
    Ok(out)
}

/// The most mention candidates of one message looked up.
const MENTIONS_READ: usize = 50;
