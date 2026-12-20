use crate::api::access::HistoryFloor;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::any::AnyRow;
use utoipa::ToSchema;

use crate::api::{ApiError, ServerSummaryLite};
use crate::crypt::body::{Opener, Parts, Scope};
use crate::db::{Db, LIVE_MESSAGE, User};
use crate::e2ee::frank::{FrankCheck, FrankTarget, frank_ok};

/// A person as a report keeps them: the names they had when the report was sent. Once the
/// account is deleted only `deleted` is left.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct SnapUser {
    /// The username.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// The display name at the time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// The account was deleted after the report.
    #[serde(skip_serializing_if = "is_false")]
    pub deleted: bool,
}

fn is_false(on: &bool) -> bool {
    !*on
}

impl SnapUser {
    pub fn of(user: &User) -> SnapUser {
        SnapUser::named(&user.username, &user.display_name)
    }

    pub fn named(username: &str, display_name: &str) -> SnapUser {
        SnapUser {
            username: Some(username.to_string()),
            display_name: Some(display_name.to_string()),
            deleted: false,
        }
    }
}

/// The file a reported message carried: its name, type and size, never its content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SnapFile {
    /// The file's name.
    pub filename: String,
    /// Its media type.
    pub mime: Option<String>,
    /// Bytes.
    pub size: Option<i64>,
}

/// A message as it was when the report was sent. Later edits and deletes don't change it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SnapMessage {
    /// The message id.
    pub id: i64,
    /// Who wrote it; `null` for a webhook's post.
    pub author: Option<SnapUser>,
    /// The name a webhook posted it under.
    pub webhook: Option<String>,
    /// `user` or `poll`.
    pub kind: String,
    /// The text.
    pub content: String,
    /// When it was sent, unix seconds.
    pub created_at: i64,
    /// When it was last edited before the report, unix seconds.
    pub edited_at: Option<i64>,
    /// The thread it is a reply in.
    pub thread_root_id: Option<i64>,
    /// The file it carried.
    pub file: Option<SnapFile>,
    /// For an end-to-end encrypted message the reporter revealed: what the check found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub franked: Option<Franked>,
}

/// What the server found when a reporter revealed an end-to-end encrypted message. `content`
/// holds the revealed text only when it verified.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Franked {
    /// The revealed plaintext is what the stored row committed to, signed by its author's
    /// device.
    pub verified: bool,
    /// The plaintext names another sender than the row's author and device.
    pub author_mismatch: bool,
    /// The row's clear reply, which pings, is not the one the plaintext names.
    pub ping_mismatch: bool,
    /// The edit or reaction revealed in place of the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotation_id: Option<i64>,
}

/// The reporter's reveal of an end-to-end encrypted message and its context.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Evidence {
    /// The reported message.
    pub message_id: i64,
    /// An edit or reaction of it to reveal instead, by its annotation id; a replaced edit
    /// too.
    #[serde(default)]
    pub annotation_id: Option<i64>,
    /// The opened plaintext `u32(len) || inner || signature`, base64url without padding.
    pub inner: String,
    /// The franking key inside it, base64url without padding.
    pub fk: String,
    /// Context messages revealed the same way, at most 10.
    #[serde(default)]
    pub context: Vec<EvidenceContext>,
}

/// One context message's reveal.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct EvidenceContext {
    /// A message of the report's context.
    pub message_id: i64,
    /// As `Evidence.inner`.
    pub inner: String,
    /// As `Evidence.fk`.
    pub fk: String,
}

/// A reported server as it was when the report was sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SnapServer {
    /// The server's name, its key.
    pub name: String,
    /// The name in its original casing.
    pub display_name: String,
    /// Username of its creator.
    pub creator: Option<String>,
    /// How many members it had.
    pub member_count: i64,
    /// Whether joining it needed a password.
    #[serde(default)]
    pub has_password: bool,
    /// Its "Anyone can read this server" option: `null` followed the instance.
    #[serde(default)]
    pub public_read: Option<bool>,
    /// Its description, when it had one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// What a report keeps of its target, taken when it was sent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(default)]
pub struct Snapshot {
    /// Application name when the person filed this report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// Name of the automation that filed the report, as it was then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automation: Option<String>,
    /// The attempted text of a message a rule blocked before storage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
    /// The reported message.
    pub message: Option<SnapMessage>,
    /// Up to 10 messages before it from the same channel, thread or direct conversation,
    /// oldest first, when the reporter chose to include them.
    pub context: Vec<SnapMessage>,
    /// The reported account.
    pub user: Option<SnapUser>,
    /// The reported server.
    pub server: Option<SnapServer>,
    /// The name of the channel the message was in.
    pub channel: Option<String>,
}

const MESSAGE: &str = "SELECT m.id, m.author, m.kind, m.content, m.created_at, m.edited_at, m.thread_root_id, m.media_filename, COALESCE(m.media_mime, md.mime), COALESCE(m.media_size, md.size), m.media_removed, m.webhook_id, m.webhook_name, u.display_name, m.channel_id, m.dm_id, m.body FROM messages m LEFT JOIN users u ON u.username = m.author LEFT JOIN media md ON md.id = m.media_id";

/// Where `MESSAGE` has `m.body`.
const BODY: usize = 16;

fn message_of(r: &AnyRow, opener: &Opener) -> sqlx::Result<SnapMessage> {
    let author: String = r.try_get(1)?;
    let Parts {
        content,
        embeds: _,
        filename,
        dropped: _,
        alt: _,
    } = opener
        .message(
            r.try_get(0)?,
            Scope::of(r.try_get(14)?, r.try_get(15)?),
            &author,
            r.try_get::<Option<Vec<u8>>, _>(BODY)?.as_deref(),
            Parts {
                filename: r.try_get(7)?,
                ..Parts::text(r.try_get::<String, _>(3)?)
            },
        )
        .parts;
    let webhook = r.try_get::<Option<i64>, _>(11)?.is_some();
    let removed = r.try_get::<i64, _>(10)? != 0;
    let file = match (filename, removed) {
        (Some(filename), false) => Some(SnapFile {
            filename,
            mime: r.try_get(8)?,
            size: r.try_get(9)?,
        }),
        (_, _) => None,
    };
    Ok(SnapMessage {
        id: r.try_get(0)?,
        author: match webhook {
            true => None,
            false => {
                let display: Option<String> = r.try_get(13)?;
                Some(SnapUser::named(
                    &author,
                    display.as_deref().unwrap_or(&author),
                ))
            }
        },
        webhook: match webhook {
            true => r.try_get(12)?,
            false => None,
        },
        kind: r.try_get(2)?,
        content,
        created_at: r.try_get(4)?,
        edited_at: r.try_get(5)?,
        thread_root_id: r.try_get(6)?,
        file,
        franked: None,
    })
}

/// Where a reported message is, for its context.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Place {
    /// The top level of a channel.
    Channel(i64),
    /// A thread, by its first message.
    Thread(i64),
    Dm(i64),
}

/// The message `id` as it is now.
pub(crate) async fn message(db: &Db, id: i64) -> Result<Option<SnapMessage>, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{MESSAGE} WHERE m.id = $1 AND {LIVE_MESSAGE}"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?;
    let opener = Opener::of_rows(db, row.as_slice(), BODY).await?;
    Ok(row.as_ref().map(|r| message_of(r, &opener)).transpose()?)
}

/// The `count` newest messages before `id` in `place`, oldest first: only what people wrote
/// (`user` and `poll`), by accounts that are not being deleted, and only what `since` admits
/// for the reporter there. A timed post can be explicitly reported, but is
/// never archived as incidental context for somebody else's report.
pub(crate) async fn context(
    db: &Db,
    id: i64,
    place: Place,
    since: &HistoryFloor,
    count: u8,
) -> Result<Vec<SnapMessage>, ApiError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let (clause, key) = match place {
        Place::Channel(channel) => ("m.channel_id = $2 AND m.thread_root_id IS NULL", channel),
        Place::Thread(root) => ("(m.thread_root_id = $2 OR m.id = $2)", root),
        Place::Dm(dm) => ("m.dm_id = $2 AND m.thread_root_id IS NULL", dm),
    };
    let readable = HistoryFloor::sql("m.created_at", "m.author", 3);
    let sql = format!(
        "{MESSAGE} WHERE m.id < $1 AND {clause} AND m.kind IN ('user', 'poll') AND m.expires_at IS NULL AND {readable} AND {LIVE_MESSAGE} ORDER BY m.id DESC LIMIT $5"
    );
    let rows = since
        .bind(sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id).bind(key))
        .bind(i64::from(count))
        .fetch_all(db)
        .await?;
    let opener = Opener::of_rows(db, &rows, BODY).await?;
    let mut out = rows
        .iter()
        .map(|r| message_of(r, &opener))
        .collect::<sqlx::Result<Vec<_>>>()?;
    out.reverse();
    Ok(out)
}

/// The server `lite` as a report about it keeps it.
pub(crate) async fn server(db: &Db, lite: &ServerSummaryLite) -> Result<SnapServer, ApiError> {
    let member_count: i64 = sqlx::query("SELECT member_count FROM servers WHERE name = $1")
        .bind(&lite.name)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()?
        .unwrap_or(0);
    Ok(SnapServer {
        name: lite.name.clone(),
        display_name: lite.display_name.clone(),
        creator: lite.creator.clone(),
        member_count,
        has_password: lite.has_password,
        public_read: lite.public_read,
        description: lite.description.clone(),
    })
}

fn franked(
    message: &mut SnapMessage,
    check: Option<FrankCheck>,
    annotation_id: Option<i64>,
) -> bool {
    let Some(check) = check.filter(|c| c.message_id == message.id) else {
        return false;
    };
    let shown = check.inner.as_ref().and_then(|inner| {
        ["text", "emoji"]
            .iter()
            .find_map(|field| inner.get(*field).and_then(serde_json::Value::as_str))
    });
    if let Some(text) = shown {
        message.content = text.to_string();
    }
    message.franked = Some(Franked {
        verified: check.verified,
        author_mismatch: check.author_mismatch,
        ping_mismatch: check.ping_mismatch,
        annotation_id,
    });
    true
}

/// Puts what `evidence` reveals into `snapshot`: the reported message, or its edit or reaction,
/// and the context messages it covers, each checked by `frank_ok`. Plain messages are left as
/// they are. Returns the proof to keep with the report when the reported message was
/// encrypted.
pub(crate) async fn reveal(
    db: &Db,
    snapshot: &mut Snapshot,
    evidence: &Evidence,
) -> Result<Option<String>, ApiError> {
    let Some(message) = snapshot.message.as_mut() else {
        return Ok(None);
    };
    if message.id != evidence.message_id {
        return Err(ApiError::invalid(
            "The evidence is for another message",
            "evidence",
        ));
    }
    let check = match evidence.annotation_id {
        None => {
            frank_ok(
                db,
                FrankTarget::Message(message.id),
                &evidence.inner,
                &evidence.fk,
            )
            .await?
        }
        Some(aid) => match frank_ok(
            db,
            FrankTarget::Annotation(aid),
            &evidence.inner,
            &evidence.fk,
        )
        .await?
        {
            Some(check) => Some(check),
            None => frank_ok(db, FrankTarget::Trail(aid), &evidence.inner, &evidence.fk).await?,
        },
    };
    if !franked(message, check, evidence.annotation_id) {
        return Ok(None);
    }
    for entry in &evidence.context {
        let Some(shown) = snapshot
            .context
            .iter_mut()
            .find(|m| m.id == entry.message_id)
        else {
            continue;
        };
        let check = frank_ok(db, FrankTarget::Message(shown.id), &entry.inner, &entry.fk).await?;
        franked(shown, check, None);
    }
    serde_json::to_string(evidence)
        .map(Some)
        .map_err(ApiError::internal)
}
