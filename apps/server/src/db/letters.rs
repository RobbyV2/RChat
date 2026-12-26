//! Persistence and routing for hosted Letters.
//!
//! A `letter_box` row is the authorization fact for a recipient.  Queries in this
//! module always carry the recipient username, including remote pull bookkeeping.
//! Remote jobs are keyed by the recipient host.  No client or device address is
//! stored or sent as part of a Letters job.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_fed::pb::Via;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, Row};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

use super::{Db, begin_write};

const ID_TAG: &[u8] = b"rchat-letter2\0";
const MAX_RECIPIENTS: usize = 50;

/// Durable reason used when remote delivery cannot start because the instance
/// has no public transport address. Keeping this text in one place makes the
/// held state explicit to operators and clients.
pub const REMOTE_TRANSPORT_UNAVAILABLE: &str =
    "Remote Letters transport is not configured on this server";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SendInput {
    #[serde(default)]
    /// To recipients visible in the signed core.
    pub to: Vec<String>,
    #[serde(default)]
    /// CC recipients visible in the signed core.
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    /// Subject shown to this recipient.
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[allow(dead_code)]
pub struct ReplyInput {
    pub parent: String,
    #[serde(default)]
    /// To recipients visible in the signed core.
    pub to: Vec<String>,
    #[serde(default)]
    /// CC recipients visible in the signed core.
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    /// Subject shown to this recipient.
    pub subject: String,
    pub body: String,
    #[serde(default)]
    pub files: Vec<String>,
}

/// One Letter row visible to a recipient.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct LetterSummary {
    /// Letter content id.
    pub cid: String,
    /// Author of the latest visible message, qualified for a remote sender.
    #[schema(required = false)]
    pub author: String,
    /// Whether this recipient pinned the Letter.
    #[schema(required = false)]
    pub pinned: bool,
    /// Whether this recipient muted the Letter.
    #[schema(required = false)]
    pub muted: bool,
    /// Subject shown to this recipient.
    pub subject: String,
    /// Short body preview.
    pub snippet: String,
    /// Unix time of the latest visible message.
    pub last_at: i64,
    /// Whether this recipient has unread content.
    pub unread: bool,
    /// Number of visible messages.
    pub count: i64,
    /// Recipient folder.
    pub folder: String,
}

/// One message visible in a recipient's Letter copy.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct LetterMessage {
    /// Content id of the message.
    pub id: String,
    /// Letter content id.
    pub cid: String,
    /// Parent content id for replies.
    pub parent: Option<String>,
    /// Message author address.
    pub author: String,
    /// To recipients visible in the signed core.
    pub to: Vec<String>,
    /// CC recipients visible in the signed core.
    pub cc: Vec<String>,
    /// Subject shown to this recipient.
    pub subject: String,
    /// Body, absent for a removed message.
    pub body: Option<String>,
    /// Unix timestamp.
    pub ts: i64,
    /// Why this recipient holds the message.
    pub reasons: String,
    /// Sender address used for this copy.
    pub from: String,
    /// Whether this copy is read.
    pub read: bool,
    /// Whether this copy is hidden for this recipient.
    pub hidden: bool,
    /// Whether this is a pending request copy.
    pub request: bool,
}

/// A recipient-scoped Letter view.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct LetterThread {
    /// Letter content id.
    pub cid: String,
    /// Subject shown to this recipient.
    pub subject: String,
    /// Recipient folder.
    pub folder: String,
    /// Whether this recipient pinned the Letter.
    pub pinned: bool,
    /// Whether this recipient muted the Letter.
    pub muted: bool,
    /// Whether this recipient left the Letter and stopped receiving replies.
    #[schema(required = false)]
    pub left: bool,
    /// Number of unread visible messages.
    pub unread: i64,
    /// Messages in this recipient's copy.
    pub messages: Vec<LetterMessage>,
}

/// Result of creating a Letter, with local delivery and remote host job states.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct CreatedLetter {
    /// Letter content id.
    pub cid: String,
    /// Content id of the message.
    pub id: String,
    /// Local recipient outcomes.
    pub local: Vec<LocalDelivery>,
    /// Remote origin outcomes.
    pub remote: Vec<RemoteDelivery>,
}

/// Delivery state for one local recipient.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct LocalDelivery {
    /// Recipient username.
    pub to: String,
    /// Delivery state.
    pub status: String,
}

/// Delivery state for one remote origin host.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct RemoteDelivery {
    /// Remote origin host.
    pub host: String,
    /// Host job state.
    pub state: String,
}

#[derive(Clone, Debug, Serialize)]
struct WireCore<'a> {
    v: u8,
    kind: &'a str,
    cid: &'a str,
    parent: Option<&'a str>,
    author: &'a str,
    subject: &'a str,
    body: &'a str,
    to: &'a [String],
    cc: &'a [String],
    share: &'a [String],
    ts: i64,
    files: &'a [String],
}

#[derive(Clone, Debug, Deserialize)]
struct WireCoreOwned {
    #[allow(dead_code)]
    v: u8,
    #[allow(dead_code)]
    kind: String,
    cid: String,
    parent: Option<String>,
    author: String,
    subject: String,
    body: String,
    #[allow(dead_code)]
    to: Vec<String>,
    #[allow(dead_code)]
    cc: Vec<String>,
    ts: i64,
    #[allow(dead_code)]
    files: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct RemoteBundle {
    pub(crate) version: u8,
    pub(crate) host: String,
    pub(crate) sender: String,
    /// Retained for older adapters. New bundles use `recipients`.
    pub(crate) recipient: String,
    pub(crate) recipients: Vec<String>,
    pub(crate) id: String,
    pub(crate) cid: String,
    pub(crate) core: Vec<u8>,
    pub(crate) to: Vec<String>,
    pub(crate) cc: Vec<String>,
    pub(crate) bcc: bool,
}

impl RemoteBundle {
    /// A single destination can contain both visible and blind recipients.
    pub(crate) fn via(&self, address: &str) -> Via {
        if self.to.iter().any(|a| a == address) {
            Via::To
        } else if self.cc.iter().any(|a| a == address) {
            Via::Cc
        } else if self.bcc {
            Via::Bcc
        } else {
            Via::To
        }
    }
}

fn normalize(input: &str) -> String {
    input.trim().to_ascii_lowercase()
}

/// Returns `(local username, remote host)` for an address. An `@` is required
/// for remote delivery and the host is kept exactly as an origin host string.
pub fn address_parts(input: &str) -> Option<(String, Option<String>)> {
    let input = normalize(input);
    if input.is_empty() || input.chars().any(char::is_whitespace) {
        return None;
    }
    match input.split_once('@') {
        None => Some((input, None)),
        Some((user, host)) if !user.is_empty() && !host.is_empty() && !host.contains('@') => {
            Some((user.to_string(), Some(host.to_string())))
        }
        _ => None,
    }
}

fn content_id(core: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(ID_TAG);
    hash.update(core);
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

fn snippet(body: Option<&str>) -> String {
    body.unwrap_or_default().chars().take(200).collect()
}

fn check_input(input: &SendInput) -> Result<(), &'static str> {
    let count = input.to.len() + input.cc.len() + input.bcc.len();
    if count == 0 {
        return Err("no_recipients");
    }
    if count > MAX_RECIPIENTS {
        return Err("too_many");
    }
    if input.subject.chars().count() > 200 {
        return Err("subject_long");
    }
    if input.body.chars().count() > 20_000 {
        return Err("body_long");
    }
    if input.files.len() > 10 {
        return Err("too_many_files");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_object(
    tx: &mut AnyConnection,
    id: &str,
    cid: &str,
    parent: Option<&str>,
    author: &str,
    subject: &str,
    body: &str,
    core: &[u8],
    ts: i64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO letter_objects(id,cid,parent,author,local_author,core,seal,subject,body,size,ts,received_at) VALUES($1,$2,$3,$4,$4,$5,$6,$7,$8,$9,$10,$10) ON CONFLICT(id) DO NOTHING")
        .bind(id)
        .bind(cid)
        .bind(parent)
        .bind(author)
        .bind(core)
        .bind(Vec::<u8>::new())
        .bind(subject)
        .bind(body)
        .bind(core.len() as i64)
        .bind(ts)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

async fn insert_recipients(
    tx: &mut AnyConnection,
    id: &str,
    field: &str,
    recipients: &[String],
) -> sqlx::Result<()> {
    for (ord, recipient) in recipients.iter().enumerate() {
        sqlx::query("INSERT INTO letter_rcpts(id,field,address,ord) VALUES($1,$2,$3,$4) ON CONFLICT(id,field,address) DO NOTHING")
            .bind(id)
            .bind(field)
            .bind(normalize(recipient))
            .bind(ord as i64)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_box(
    tx: &mut AnyConnection,
    username: &str,
    cid: &str,
    id: &str,
    reason: &str,
    from: &str,
    at: i64,
    screen_new: bool,
) -> sqlx::Result<()> {
    let unread = reason != "author";
    let mut request = false;
    if unread {
        let copy =
            sqlx::query("SELECT folder,left_at FROM letter_threads WHERE username=$1 AND cid=$2")
                .bind(username)
                .bind(cid)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some(row) = copy {
            // A pending request exposes only the initial message. A reply or an
            // explicit acceptance resumes delivery. Leaving stops both local and
            // remote deliveries until this recipient rejoins.
            if row.try_get::<Option<i64>, _>("left_at")?.is_some()
                || row.try_get::<String, _>("folder")? == "requests"
            {
                return Ok(());
            }
        } else {
            request = screen_new;
        }
    }
    let inserted = sqlx::query(
        "INSERT INTO letter_box(username,cid,id,reasons,from_addr,at,is_read,request)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(username,cid,id) DO NOTHING",
    )
    .bind(username)
    .bind(cid)
    .bind(id)
    .bind(reason)
    .bind(from)
    .bind(at)
    .bind(i64::from(!unread))
    .bind(i64::from(request))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO letter_threads(username,cid,subject,last_at,unread,count,folder,request_from,request_at)
         VALUES($1,$2,COALESCE((SELECT subject FROM letter_objects WHERE id=$3),''),$4,$5,1,$6,$7,$8)
         ON CONFLICT(username,cid) DO UPDATE SET
            last_at=CASE WHEN excluded.last_at>letter_threads.last_at THEN excluded.last_at ELSE letter_threads.last_at END,
            unread=letter_threads.unread + excluded.unread, count=letter_threads.count + 1,
            folder=CASE WHEN letter_threads.folder='archive' AND letter_threads.muted=0 AND excluded.unread=1
                        THEN 'inbox' ELSE letter_threads.folder END,
            subject=CASE WHEN letter_threads.subject='' THEN excluded.subject ELSE letter_threads.subject END",
    )
        .bind(username)
        .bind(cid)
        .bind(id)
        .bind(at)
        .bind(i64::from(unread))
        .bind(if request { "requests" } else { "inbox" })
        .bind(request.then_some(from))
        .bind(request.then_some(at))
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Create a root or reply and fan it out to local recipients. Remote addresses
/// become one host-keyed outbox row per host. The body of that row is an
/// instance-to-instance bundle and never contains a device IP.
pub async fn create(
    db: &Db,
    sender: &str,
    input: &SendInput,
    parent: Option<&str>,
    now_at: i64,
) -> sqlx::Result<CreatedLetter> {
    check_input(input).map_err(|e| sqlx::Error::Protocol(e.into()))?;
    let sender = normalize(sender);
    let mut to: Vec<String> = input.to.iter().map(|s| normalize(s)).collect();
    let mut cc: Vec<String> = input.cc.iter().map(|s| normalize(s)).collect();
    let mut bcc: Vec<String> = input.bcc.iter().map(|s| normalize(s)).collect();
    to.sort();
    to.dedup();
    cc.retain(|a| !to.contains(a));
    cc.sort();
    cc.dedup();
    bcc.retain(|a| !to.contains(a) && !cc.contains(a));
    bcc.sort();
    bcc.dedup();

    let mut remote_hosts = BTreeSet::new();
    for address in to.iter().chain(cc.iter()).chain(bcc.iter()) {
        let Some((_, host)) = address_parts(address) else {
            return Err(sqlx::Error::Protocol("invalid recipient address".into()));
        };
        if let Some(host) = host {
            remote_hosts.insert(host);
        }
    }
    if remote_hosts.len() > 10 {
        return Err(sqlx::Error::Protocol("too_many_hosts".into()));
    }
    if !remote_hosts.is_empty() && matches!(remote_mode(db).await?.as_str(), "off" | "0") {
        return Err(sqlx::Error::Protocol("remote_off".into()));
    }

    let mut tx = begin_write(db).await?;
    let mut share = Vec::new();
    let parent_cid = if let Some(parent_id) = parent {
        let cid = sqlx::query_scalar::<_, String>(
            "SELECT cid FROM letter_box WHERE id=$1 AND username=$2 AND hidden=0",
        )
        .bind(parent_id)
        .bind(&sender)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| sqlx::Error::Protocol("parent is not held by this recipient".into()))?;
        // Remote copies can have gaps. Share only the path this author actually holds.
        let mut current = Some(parent_id.to_owned());
        let mut seen = BTreeSet::new();
        while let Some(id) = current {
            if !seen.insert(id.clone()) {
                break;
            }
            let Some(next) = sqlx::query_scalar::<_, Option<String>>(
                "SELECT o.parent FROM letter_objects o
                 JOIN letter_box b ON b.id=o.id AND b.cid=o.cid
                 WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.hidden=0",
            )
            .bind(&sender)
            .bind(&cid)
            .bind(&id)
            .fetch_optional(&mut *tx)
            .await?
            else {
                break;
            };
            share.push(id);
            current = next;
        }
        share.reverse();
        accept_in(&mut tx, &sender, &cid).await?;
        rejoin_in(&mut tx, &sender, &cid).await?;
        Some(cid)
    } else {
        None
    };
    let wire = WireCore {
        v: 1,
        kind: "msg",
        cid: parent_cid.as_deref().unwrap_or(""),
        parent,
        author: &sender,
        subject: &input.subject,
        body: &input.body,
        to: &to,
        cc: &cc,
        share: &share,
        ts: now_at,
        files: &input.files,
    };
    let core = serde_json::to_vec(&wire).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    let id = content_id(&core);
    let cid = parent_cid.unwrap_or_else(|| id.clone());
    insert_object(
        &mut tx,
        &id,
        &cid,
        parent,
        &sender,
        &input.subject,
        &input.body,
        &core,
        now_at,
    )
    .await?;
    insert_recipients(&mut tx, &id, "to", &to).await?;
    insert_recipients(&mut tx, &id, "cc", &cc).await?;
    for address in &bcc {
        sqlx::query(
            "INSERT INTO letter_bcc(id,address) VALUES($1,$2) ON CONFLICT(id,address) DO NOTHING",
        )
        .bind(&id)
        .bind(address)
        .execute(&mut *tx)
        .await?;
    }
    insert_box(
        &mut tx, &sender, &cid, &id, "author", &sender, now_at, false,
    )
    .await?;

    let mut local = Vec::new();
    let mut remote: BTreeMap<String, Vec<String>> = Default::default();
    for (field, addresses) in [("to", &to), ("cc", &cc), ("bcc", &bcc)] {
        for address in addresses {
            let Some((name, host)) = address_parts(address) else {
                return Err(sqlx::Error::Protocol("invalid recipient address".into()));
            };
            if let Some(host) = host {
                remote.entry(host).or_default().push(address.clone());
                continue;
            }
            let policy = sqlx::query_scalar::<_, String>(
                "SELECT CASE WHEN p.letters='known'
                    AND NOT EXISTS (SELECT 1 FROM friends WHERE username=$1 AND friend=$2)
                    AND NOT EXISTS (SELECT 1 FROM letter_known WHERE username=$1 AND address=$2)
                    THEN 'requests' ELSE 'inbox' END
                 FROM users u LEFT JOIN privacy p ON p.username=u.username
                 WHERE u.username=$1 AND u.password_hash <> '!purging'",
            )
            .bind(&name)
            .bind(&sender)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| sqlx::Error::Protocol("unknown local recipient".into()))?;
            insert_box(
                &mut tx,
                &name,
                &cid,
                &id,
                field,
                &sender,
                now_at,
                policy == "requests",
            )
            .await?;
            local.push(LocalDelivery {
                to: name,
                status: "delivered".into(),
            });
        }
    }
    let mut remote_result = Vec::new();
    for (host, recipients) in remote {
        let recipient = recipients.first().cloned().unwrap_or_default();
        let bundle = RemoteBundle {
            version: 1,
            host: host.clone(),
            sender: sender.clone(),
            recipient,
            recipients: recipients.clone(),
            id: id.clone(),
            cid: cid.clone(),
            core: core.clone(),
            to: to.clone(),
            cc: cc.clone(),
            bcc: bcc.iter().any(|a| recipients.contains(a)),
        };
        let body = serde_json::to_vec(&bundle).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        sqlx::query("INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at) VALUES($1,'bundle',$2,$3,$4,$5,$6,$7,$7,$8) ON CONFLICT(username,kind,host,cid,msg) DO NOTHING")
            .bind(&sender)
            .bind(&host)
            .bind(&cid)
            .bind(&id)
            .bind(serde_json::to_string(&recipients).unwrap_or_else(|_| "[]".into()))
            .bind(body)
            .bind(now_at)
            .bind(now_at + 7 * 86_400)
            .execute(&mut *tx)
            .await?;
        remote_result.push(RemoteDelivery {
            host,
            state: "queued".into(),
        });
    }
    tx.commit().await?;
    Ok(CreatedLetter {
        cid,
        id,
        local,
        remote: remote_result,
    })
}

pub async fn list(
    db: &Db,
    username: &str,
    folder: Option<&str>,
    limit: i64,
    offset: i64,
) -> sqlx::Result<Vec<LetterSummary>> {
    let folder = folder.unwrap_or("inbox");
    // Pick the sender and preview from the same visible copy, including ties
    // between messages sent during one second. Sent is a view across folders.
    let rows = sqlx::query(
        "SELECT t.cid,t.subject,o.body,t.last_at,t.unread,t.count,t.folder,
                b.from_addr AS author,t.pinned,t.muted
         FROM letter_threads t
         JOIN letter_box b ON b.username=t.username AND b.cid=t.cid
            AND b.id=(SELECT x.id FROM letter_box x
                      WHERE x.username=t.username AND x.cid=t.cid AND x.hidden=0
                      ORDER BY x.at DESC,x.id DESC LIMIT 1)
         JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         WHERE t.username=$1 AND (t.folder=$2 OR ($2='sent' AND EXISTS (
            SELECT 1 FROM letter_box sent WHERE sent.username=t.username AND sent.cid=t.cid
            AND sent.reasons='author' AND sent.hidden=0)))
         ORDER BY t.pinned DESC,t.last_at DESC,t.cid DESC LIMIT $3 OFFSET $4",
    )
    .bind(username)
    .bind(folder)
    .bind(limit.clamp(1, 100))
    .bind(offset.max(0))
    .fetch_all(db)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(LetterSummary {
                cid: r.try_get(0)?,
                author: r.try_get("author")?,
                pinned: r.try_get::<i64, _>("pinned")? != 0,
                muted: r.try_get::<i64, _>("muted")? != 0,
                subject: r.try_get(1)?,
                snippet: snippet(r.try_get::<Option<String>, _>("body")?.as_deref()),
                last_at: r.try_get(3)?,
                unread: r.try_get::<i64, _>(4)? != 0,
                count: r.try_get(5)?,
                folder: r.try_get(6)?,
            })
        })
        .collect()
}

pub async fn counts(db: &Db, username: &str) -> sqlx::Result<(i64, i64)> {
    let row = sqlx::query(
        "SELECT COUNT(CASE WHEN folder='inbox' AND unread>0 AND muted=0 THEN 1 END),
                COUNT(CASE WHEN folder='requests' THEN 1 END)
         FROM letter_threads WHERE username=$1",
    )
    .bind(username)
    .fetch_one(db)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

pub async fn thread(db: &Db, username: &str, cid: &str) -> sqlx::Result<Option<LetterThread>> {
    let state = sqlx::query("SELECT subject,folder,pinned,muted,unread,left_at FROM letter_threads WHERE username=$1 AND cid=$2")
        .bind(username).bind(cid).fetch_optional(db).await?;
    let Some(state) = state else { return Ok(None) };
    let rows = sqlx::query(
        "SELECT o.id,o.cid,o.parent,o.subject,o.body,o.ts,b.reasons,b.from_addr,b.is_read,b.request
         FROM letter_box b JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         WHERE b.username=$1 AND b.cid=$2 AND b.hidden=0 ORDER BY o.ts ASC,o.id ASC",
    )
    .bind(username)
    .bind(cid)
    .fetch_all(db)
    .await?;
    // Load all visible To and Cc fields together instead of two more queries per message.
    let mut recipients = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
    for row in sqlx::query(
        "SELECT r.id,r.field,r.address,b.from_addr
         FROM letter_box b JOIN letter_rcpts r ON r.id=b.id
         WHERE b.username=$1 AND b.cid=$2 AND b.hidden=0 ORDER BY r.id,r.field,r.ord",
    )
    .bind(username)
    .bind(cid)
    .fetch_all(db)
    .await?
    {
        let (to, cc) = recipients.entry(row.try_get("id")?).or_default();
        let mut address: String = row.try_get("address")?;
        let from: String = row.try_get("from_addr")?;
        // A bare address on an incoming Letter is local to the sender's instance.
        if let Some((_, host)) = from.split_once('@')
            && !address.contains('@')
        {
            address = format!("{address}@{host}");
        }
        match row.try_get::<String, _>("field")?.as_str() {
            "to" => to.push(address),
            "cc" => cc.push(address),
            _ => {}
        }
    }
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id")?;
        let (to, cc) = recipients.remove(&id).unwrap_or_default();
        let request = row.try_get::<i64, _>("request")? != 0;
        let mut body: Option<String> = row.try_get("body")?;
        if request
            && let Some(text) = &mut body
            && let Some((end, _)) = text.char_indices().nth(2_000)
        {
            text.truncate(end);
        }
        let from = row.try_get::<String, _>("from_addr")?;
        messages.push(LetterMessage {
            id,
            cid: row.try_get("cid")?,
            parent: row.try_get("parent")?,
            author: from.clone(),
            to,
            cc,
            subject: row.try_get("subject")?,
            body,
            ts: row.try_get("ts")?,
            reasons: row.try_get("reasons")?,
            from,
            read: row.try_get::<i64, _>("is_read")? != 0,
            hidden: false,
            request,
        });
    }
    Ok(Some(LetterThread {
        cid: cid.into(),
        subject: state.try_get("subject")?,
        folder: state.try_get("folder")?,
        pinned: state.try_get::<i64, _>("pinned")? != 0,
        muted: state.try_get::<i64, _>("muted")? != 0,
        left: state.try_get::<Option<i64>, _>("left_at")?.is_some(),
        unread: state.try_get("unread")?,
        messages,
    }))
}

/// Mark every visible message in a recipient's copy as read.
pub async fn mark_read(db: &Db, username: &str, cid: &str) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let exists = sqlx::query("SELECT 1 FROM letter_threads WHERE username=$1 AND cid=$2")
        .bind(username)
        .bind(cid)
        .fetch_optional(&mut *tx)
        .await?
        .is_some();
    if !exists {
        tx.commit().await?;
        return Ok(false);
    }
    sqlx::query("UPDATE letter_box SET is_read=1 WHERE username=$1 AND cid=$2")
        .bind(username)
        .bind(cid)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE letter_threads SET unread=0 WHERE username=$1 AND cid=$2")
        .bind(username)
        .bind(cid)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Move a recipient's copy to a folder. The caller's row is the only row touched.
pub async fn set_folder(
    db: &Db,
    username: &str,
    cid: &str,
    folder: &str,
    at: i64,
) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let changed = sqlx::query(
        "UPDATE letter_threads SET folder=$1,
            trashed_at=CASE WHEN $1='trash' THEN COALESCE(trashed_at,$4) ELSE NULL END
         WHERE username=$2 AND cid=$3 AND folder<>'requests'",
    )
    .bind(folder)
    .bind(username)
    .bind(cid)
    .bind(at)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let result = if changed != 0 {
        true
    } else if folder == "trash" {
        discard_request(&mut tx, username, cid).await?
    } else {
        refuse_pending(&mut tx, username, cid).await?
    };
    tx.commit().await?;
    Ok(result)
}

/// Distinguish a pending request from a missing copy without exposing other recipients.
async fn refuse_pending(tx: &mut AnyConnection, username: &str, cid: &str) -> sqlx::Result<bool> {
    if sqlx::query(
        "SELECT 1 FROM letter_threads WHERE username=$1 AND cid=$2 AND folder='requests'",
    )
    .bind(username)
    .bind(cid)
    .fetch_optional(tx)
    .await?
    .is_some()
    {
        return Err(sqlx::Error::Protocol("pending_request".into()));
    }
    Ok(false)
}

/// Set a per-recipient pin or mute flag.
pub async fn set_flag(
    db: &Db,
    username: &str,
    cid: &str,
    column: &str,
    value: bool,
) -> sqlx::Result<bool> {
    let sql = sqlx::AssertSqlSafe(format!(
        "UPDATE letter_threads SET {column}=$1 WHERE username=$2 AND cid=$3"
    ));
    let changed = sqlx::query(sql)
        .bind(if value { 1_i64 } else { 0_i64 })
        .bind(username)
        .bind(cid)
        .execute(db)
        .await?
        .rows_affected();
    Ok(changed != 0)
}

/// Accept a pending request and put it in the recipient's inbox.
pub async fn accept_request(db: &Db, username: &str, cid: &str) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let result = accept_in(&mut tx, username, cid).await?;
    tx.commit().await?;
    Ok(result)
}

async fn accept_in(tx: &mut AnyConnection, username: &str, cid: &str) -> sqlx::Result<bool> {
    let changed = sqlx::query(
        "UPDATE letter_threads SET folder='inbox', request_from=NULL, request_at=NULL, request_class=NULL
         WHERE username=$1 AND cid=$2 AND folder='requests'",
    )
    .bind(username)
    .bind(cid)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 0 {
        sqlx::query("UPDATE letter_box SET request=0 WHERE username=$1 AND cid=$2")
            .bind(username)
            .bind(cid)
            .execute(tx)
            .await?;
    }
    Ok(changed != 0)
}

/// Ignore and Trash discard just the pending recipient's copy.
pub async fn ignore_request(db: &Db, username: &str, cid: &str) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let result = discard_request(&mut tx, username, cid).await?;
    tx.commit().await?;
    Ok(result)
}

async fn discard_request(tx: &mut AnyConnection, username: &str, cid: &str) -> sqlx::Result<bool> {
    let changed = sqlx::query(
        "DELETE FROM letter_threads WHERE username=$1 AND cid=$2 AND folder='requests'",
    )
    .bind(username)
    .bind(cid)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 0 {
        sqlx::query("DELETE FROM letter_box WHERE username=$1 AND cid=$2")
            .bind(username)
            .bind(cid)
            .execute(tx)
            .await?;
    }
    Ok(changed != 0)
}

/// Leave a letter. New messages are not delivered to this recipient until a
/// reply or an explicit rejoin action clears the marker.
pub async fn leave(db: &Db, username: &str, cid: &str, at: i64) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let changed = sqlx::query(
        "UPDATE letter_threads SET left_at=$1, folder='archive', trashed_at=NULL
         WHERE username=$2 AND cid=$3 AND folder<>'requests'",
    )
    .bind(at)
    .bind(username)
    .bind(cid)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let result = changed != 0 || refuse_pending(&mut tx, username, cid).await?;
    tx.commit().await?;
    Ok(result)
}

pub async fn rejoin(db: &Db, username: &str, cid: &str) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let result = rejoin_in(&mut tx, username, cid).await?;
    tx.commit().await?;
    Ok(result)
}

async fn rejoin_in(tx: &mut AnyConnection, username: &str, cid: &str) -> sqlx::Result<bool> {
    let changed = sqlx::query(
        "UPDATE letter_threads SET left_at=NULL, folder='inbox', trashed_at=NULL
         WHERE username=$1 AND cid=$2 AND left_at IS NOT NULL AND folder<>'requests'",
    )
    .bind(username)
    .bind(cid)
    .execute(tx)
    .await?
    .rows_affected();
    Ok(changed != 0)
}

/// Claim a due remote delivery job. The claim is atomic on both SQLite and
/// Postgres, so multiple job workers cannot expose a duplicate bundle.
#[allow(dead_code)]
pub async fn claim_due(db: &Db, worker: &str, now_at: i64) -> sqlx::Result<Option<AnyRow>> {
    let mut tx = begin_write(db).await?;
    let row = sqlx::query(
        "SELECT id FROM letter_outbox WHERE state='pending' AND next_at <= $1 ORDER BY id LIMIT 1",
    )
    .bind(now_at)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.commit().await?;
        return Ok(None);
    };
    let id: i64 = row.try_get(0)?;
    let changed = sqlx::query("UPDATE letter_outbox SET state='leased',leased_by=$1,lease_until=$2,attempts=attempts+1 WHERE id=$3 AND state='pending'")
        .bind(worker).bind(now_at + 60).bind(id).execute(&mut *tx).await?.rows_affected();
    tx.commit().await?;
    if changed == 0 {
        return Ok(None);
    }
    sqlx::query("SELECT * FROM letter_outbox WHERE id=$1")
        .bind(id)
        .fetch_optional(db)
        .await
}

#[allow(dead_code)]
pub async fn finish_job(
    db: &Db,
    id: i64,
    ok: bool,
    error: Option<&str>,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state=$1,last_error=$2,finished_at=$3,lease_until=0 WHERE id=$4",
    )
    .bind(if ok { "done" } else { "failed" })
    .bind(error)
    .bind(at)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Return a failed attempt to the pending queue with bounded exponential backoff.
pub async fn retry_job(db: &Db, id: i64, error: &str, next_at: i64) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state='pending',last_error=$1,next_at=$2,lease_until=0,leased_by=NULL WHERE id=$3 AND state='leased'",
    )
    .bind(error)
    .bind(next_at)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Move a claimed remote delivery into the durable `held` state. Held jobs do
/// not consume retry attempts and remain available for a future transport
/// worker to resume. The lease is cleared so shutdowns cannot strand the row.
pub async fn hold_job(db: &Db, id: i64, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state='held',last_error=$1,lease_until=0,leased_by=NULL WHERE id=$2 AND state='leased'",
    )
    .bind(reason)
    .bind(id)
    .execute(db)
    .await
    .map(|_| ())
}

/// Claim at most one due remote bundle and hold it when no delivery transport
/// is available. This is intentionally conservative. It preserves the signed
/// bundle and recipient scope while making the missing integration observable.
/// A future instance transport can select held rows and resume them without
/// rebuilding the Letter.
#[allow(dead_code)]
pub async fn hold_due_without_transport(db: &Db, worker: &str, now_at: i64) -> sqlx::Result<bool> {
    let Some(row) = claim_due(db, worker, now_at).await? else {
        return Ok(false);
    };
    let id: i64 = row.try_get("id")?;
    hold_job(db, id, REMOTE_TRANSPORT_UNAVAILABLE).await?;
    Ok(true)
}

#[allow(dead_code)]
pub async fn mark_delivered(
    db: &Db,
    id: &str,
    host: &str,
    username: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO letter_delivered(id,host,username,at) VALUES($1,$2,$3,$4) ON CONFLICT(id,host,username) DO NOTHING")
        .bind(id).bind(host).bind(username).bind(at).execute(db).await.map(|_| ())
}

/// Land a remote object for exactly one local recipient. This deliberately
/// accepts a recipient username, never a client address or a whole-instance
/// visibility query.
#[allow(clippy::too_many_arguments, dead_code)]
pub async fn land_remote(
    db: &Db,
    recipient: &str,
    host: &str,
    id: &str,
    cid: &str,
    author: &str,
    via: Via,
    subject: &str,
    body: &str,
    core: &[u8],
    ts: i64,
) -> sqlx::Result<()> {
    let recipient = normalize(recipient);
    let wire: WireCoreOwned = serde_json::from_slice(core)
        .map_err(|e| sqlx::Error::Protocol(format!("invalid Letter core: {e}")))?;
    let expected_cid = if wire.cid.is_empty() { id } else { &wire.cid };
    if wire.kind != "msg"
        || content_id(core) != id
        || expected_cid != cid
        || (!author.is_empty() && author != wire.author.as_str())
    {
        return Err(sqlx::Error::Protocol("invalid Letter content id".into()));
    }
    if matches!(remote_mode(db).await?.as_str(), "off" | "0") {
        return Ok(());
    }
    let mut tx = begin_write(db).await?;
    let exists =
        sqlx::query("SELECT 1 FROM users WHERE username=$1 AND password_hash <> '!purging'")
            .bind(&recipient)
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
    if !exists {
        tx.commit().await?;
        return Ok(());
    }
    let remote_policy: String = sqlx::query_scalar(
        "SELECT COALESCE((SELECT letters_remote FROM privacy WHERE username=$1),'requests')",
    )
    .bind(&recipient)
    .fetch_one(&mut *tx)
    .await?;
    if remote_policy == "off" {
        tx.commit().await?;
        return Ok(());
    }
    let recorded = sqlx::query(
        "INSERT INTO letter_delivered(id,host,username,at) VALUES($1,$2,$3,$4) ON CONFLICT(id,host,username) DO NOTHING",
    )
    .bind(id)
    .bind(host)
    .bind(&recipient)
    .bind(ts)
    .execute(&mut *tx)
    .await?;
    if recorded.rows_affected() == 0 {
        tx.commit().await?;
        return Ok(());
    }
    let author = if author.is_empty() {
        &wire.author
    } else {
        author
    };
    let subject = if subject.is_empty() {
        &wire.subject
    } else {
        subject
    };
    let body = if body.is_empty() { &wire.body } else { body };
    let ts = if ts == 0 { wire.ts } else { ts };
    insert_object(
        &mut tx,
        id,
        cid,
        wire.parent.as_deref(),
        author,
        subject,
        body,
        core,
        ts,
    )
    .await?;
    insert_recipients(&mut tx, id, "to", &wire.to).await?;
    insert_recipients(&mut tx, id, "cc", &wire.cc).await?;
    insert_box(
        &mut tx,
        &recipient,
        cid,
        id,
        match via {
            Via::Cc => "cc",
            Via::Bcc => "bcc",
            _ => "to",
        },
        &format!("{author}@{host}"),
        ts,
        remote_policy == "requests",
    )
    .await?;
    tx.commit().await
}

/// The settings default remains open on an upgraded instance. Operators can
/// set this value to `allowlist` or `off` without changing recipient storage.
#[allow(dead_code)]
pub async fn remote_mode(db: &Db) -> sqlx::Result<String> {
    sqlx::query_scalar::<_, String>(
        "SELECT COALESCE((SELECT value FROM settings WHERE key='letters_remote'),'open')",
    )
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_routing_keeps_only_the_origin_host() {
        assert_eq!(
            address_parts("Alice@example.test"),
            Some(("alice".into(), Some("example.test".into())))
        );
        assert_eq!(address_parts("bob"), Some(("bob".into(), None)));
        assert!(address_parts("alice @example.test").is_none());
    }

    #[test]
    fn content_ids_are_stable_and_url_safe() {
        let a = content_id(b"core");
        assert_eq!(a, content_id(b"core"));
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        );
    }

    #[test]
    fn remote_bundle_is_host_scoped_and_has_no_device_address() {
        let bundle = RemoteBundle {
            version: 1,
            host: "example.test".into(),
            sender: "alice".into(),
            recipient: "bob@example.test".into(),
            recipients: vec!["bob@example.test".into()],
            id: "id".into(),
            cid: "cid".into(),
            core: vec![1, 2, 3],
            to: vec!["bob@example.test".into()],
            cc: Vec::new(),
            bcc: false,
        };
        let value = serde_json::to_value(bundle).expect("bundle json");
        assert_eq!(value["host"], "example.test");
        assert_eq!(value["recipients"][0], "bob@example.test");
        assert!(value.get("device_ip").is_none());
        assert!(value.get("client_ip").is_none());
    }

    #[tokio::test]
    async fn due_remote_bundle_becomes_held_when_transport_is_missing() {
        let (state, path) =
            crate::api::test_util::temp_state("letters_hold_missing_transport").await;
        sqlx::query("INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at) VALUES('alice','bundle','example.test','cid','msg','[]',X'01',0,0,604800)")
            .execute(&state.db)
            .await
            .expect("outbox row");
        assert!(
            hold_due_without_transport(&state.db, "test-worker", 0)
                .await
                .expect("hold due row")
        );
        let row = sqlx::query("SELECT state,last_error,lease_until,leased_by FROM letter_outbox")
            .fetch_one(&state.db)
            .await
            .expect("held row");
        assert_eq!(row.try_get::<String, _>(0).unwrap(), "held");
        assert_eq!(
            row.try_get::<String, _>(1).unwrap(),
            REMOTE_TRANSPORT_UNAVAILABLE
        );
        assert_eq!(row.try_get::<i64, _>(2).unwrap(), 0);
        assert!(row.try_get::<Option<String>, _>(3).unwrap().is_none());
        crate::api::test_util::done(state, path).await;
    }

    fn draft(to: &str, body: &str) -> SendInput {
        SendInput {
            to: vec![to.into()],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "A letter".into(),
            body: body.into(),
            files: Vec::new(),
        }
    }

    #[tokio::test]
    async fn folders_unread_and_leave_state_follow_the_recipient() {
        let (state, path) = crate::api::test_util::temp_state("letters_folders").await;
        let db = &state.db;
        crate::db::NewUser::plain("alice").add(db).await;
        crate::db::NewUser::plain("bob").add(db).await;
        let root = create(db, "alice", &draft("bob", "Hello"), None, 1)
            .await
            .unwrap();
        let cid = root.cid.as_str();
        let parent = Some(root.id.as_str());
        assert_eq!(
            list(db, "alice", Some("sent"), 10, 0).await.unwrap().len(),
            1
        );
        assert!(
            list(db, "bob", Some("sent"), 10, 0)
                .await
                .unwrap()
                .is_empty()
        );
        set_flag(db, "bob", cid, "pinned", true).await.unwrap();
        set_folder(db, "bob", cid, "archive", 2).await.unwrap();
        create(db, "alice", &draft("bob", "New"), parent, 3)
            .await
            .unwrap();
        let inbox = list(db, "bob", None, 10, 0).await.unwrap();
        assert_eq!(inbox[0].author, "alice");
        assert_eq!(inbox[0].snippet, "New");
        assert!(inbox[0].pinned && !inbox[0].muted);
        assert_eq!(inbox[0].count, 2);
        assert_eq!(counts(db, "bob").await.unwrap(), (1, 0));
        set_flag(db, "bob", cid, "muted", true).await.unwrap();
        assert_eq!(counts(db, "bob").await.unwrap(), (0, 0));
        set_folder(db, "bob", cid, "archive", 4).await.unwrap();
        create(db, "alice", &draft("bob", "Quiet"), parent, 5)
            .await
            .unwrap();
        let archived = list(db, "bob", Some("archive"), 10, 0).await.unwrap();
        assert!(archived[0].muted && archived[0].unread);
        assert_eq!(archived[0].snippet, "Quiet");
        assert!(leave(db, "bob", cid, 6).await.unwrap());
        create(db, "alice", &draft("bob", "Away"), parent, 7)
            .await
            .unwrap();
        let left = thread(db, "bob", cid).await.unwrap().unwrap();
        assert!(left.left);
        assert_eq!(left.messages.len(), 3);
        assert!(rejoin(db, "bob", cid).await.unwrap());
        create(db, "alice", &draft("bob", "Back"), parent, 8)
            .await
            .unwrap();
        let back = thread(db, "bob", cid).await.unwrap().unwrap();
        assert!(!back.left);
        assert_eq!(back.messages.len(), 4);
        assert_eq!(back.messages[3].body.as_deref(), Some("Back"));
        assert!(leave(db, "bob", cid, 9).await.unwrap());
        create(db, "bob", &draft("alice", "Reply"), parent, 10)
            .await
            .unwrap();
        assert!(!thread(db, "bob", cid).await.unwrap().unwrap().left);
        let sent = list(db, "alice", Some("sent"), 10, 0).await.unwrap();
        assert_eq!(sent[0].author, "bob");
        assert_eq!(sent[0].snippet, "Reply");
        assert!(!sent[0].pinned && !sent[0].muted);
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn requests_need_explicit_consent_and_discard_only_the_recipients_copy() {
        let (state, path) = crate::api::test_util::temp_state("letters_requests").await;
        let db = &state.db;
        crate::db::NewUser::plain("alice").add(db).await;
        crate::db::NewUser::plain("bob").add(db).await;
        sqlx::query("INSERT INTO privacy(username,letters) VALUES('bob','known') ON CONFLICT(username) DO UPDATE SET letters='known'")
            .execute(db).await.unwrap();
        let text = "☀".repeat(2_001);
        let root = create(db, "alice", &draft("bob", &text), None, 1)
            .await
            .unwrap();
        let cid = root.cid.as_str();
        let first = thread(db, "bob", cid).await.unwrap().unwrap();
        assert!(first.messages[0].request);
        assert_eq!(
            first.messages[0].body.as_ref().unwrap().chars().count(),
            2_000
        );
        assert_eq!(counts(db, "bob").await.unwrap(), (0, 1));
        for folder in ["archive", "inbox"] {
            assert!(
                matches!(set_folder(db, "bob", cid, folder, 2).await, Err(sqlx::Error::Protocol(reason)) if reason=="pending_request")
            );
        }
        assert!(leave(db, "bob", cid, 2).await.is_err());
        assert!(!rejoin(db, "bob", cid).await.unwrap());
        assert!(accept_request(db, "bob", cid).await.unwrap());
        create(db, "alice", &draft("bob", "Second"), Some(&root.id), 3)
            .await
            .unwrap();
        let accepted = thread(db, "bob", cid).await.unwrap().unwrap();
        assert_eq!(accepted.folder, "inbox");
        assert_eq!(accepted.messages.len(), 2);
        assert_eq!(accepted.messages[0].body.as_ref(), Some(&text));
        assert!(accepted.messages.iter().all(|m| !m.request));
        for time in [4, 5] {
            let request = create(db, "alice", &draft("bob", "Other"), None, time)
                .await
                .unwrap();
            let other = request.cid.as_str();
            if time == 4 {
                assert!(ignore_request(db, "bob", other).await.unwrap());
            } else {
                assert!(set_folder(db, "bob", other, "trash", 6).await.unwrap());
            }
            assert!(thread(db, "bob", other).await.unwrap().is_none());
            assert!(thread(db, "alice", other).await.unwrap().is_some());
        }
        let request = create(db, "alice", &draft("bob", "Reply to accept"), None, 7)
            .await
            .unwrap();
        create(db, "bob", &draft("alice", "Yes"), Some(&request.id), 8)
            .await
            .unwrap();
        let replied = thread(db, "bob", &request.cid).await.unwrap().unwrap();
        assert_eq!(replied.folder, "inbox");
        assert!(replied.messages.iter().all(|m| !m.request));
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn reply_core_keeps_the_parent_path_for_recipient_pulls() {
        let (state, path) = crate::api::test_util::temp_state("letters_share_path").await;
        crate::db::NewUser::plain("alice").add(&state.db).await;
        crate::db::NewUser::plain("bob").add(&state.db).await;
        let root = create(
            &state.db,
            "alice",
            &SendInput {
                to: vec!["bob".into()],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "Root".into(),
                body: "Root body".into(),
                files: Vec::new(),
            },
            None,
            100,
        )
        .await
        .expect("root");
        let reply = create(
            &state.db,
            "alice",
            &SendInput {
                to: vec!["bob".into()],
                cc: Vec::new(),
                bcc: Vec::new(),
                subject: "Reply".into(),
                body: "Reply body".into(),
                files: Vec::new(),
            },
            Some(&root.id),
            101,
        )
        .await
        .expect("reply");
        let core: Vec<u8> = sqlx::query_scalar("SELECT core FROM letter_objects WHERE id=$1")
            .bind(reply.id)
            .fetch_one(&state.db)
            .await
            .expect("reply core");
        let value: serde_json::Value = serde_json::from_slice(&core).expect("wire core");
        assert_eq!(value["share"], serde_json::json!([root.id]));
        crate::api::test_util::done(state, path).await;
    }
}
