//! Persistence and routing for hosted Letters.
//!
//! A `letter_box` row is the authorization fact for a recipient.  Queries in this
//! module always carry the recipient username, including remote pull bookkeeping.
//! Remote jobs are keyed by the recipient host.  No client or device address is
//! stored or sent as part of a Letters job.

pub(crate) mod drafts;
pub(crate) mod forward;
pub(crate) mod mixed;
pub(crate) mod rules;
pub(crate) mod sealed;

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
    /// When this copy returns to the inbox, in Unix seconds.
    #[schema(required = false)]
    pub snooze_until: Option<i64>,
    /// When to flag this copy if nobody replies, in Unix seconds.
    #[schema(required = false)]
    pub follow_up_at: Option<i64>,
    /// Labels applied to this recipient's copy.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub labels: Vec<String>,
    /// Subject shown to this recipient.
    pub subject: String,
    /// Short body preview.
    pub snippet: String,
    /// Unix time of the latest visible message.
    pub last_at: i64,
    /// Whether this recipient has unread content.
    pub unread: bool,
    /// At least one unexpired attachment belongs to a visible, accepted copy.
    #[schema(required = false)]
    pub has_files: bool,
    /// Number of visible messages.
    pub count: i64,
    /// Recipient folder.
    pub folder: String,
}

/// One message visible in a recipient's Letter copy.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct LetterMessage {
    /// Read-only copies included in an accepted plain forward, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub snapshots: Vec<forward::ForwardSnapshot>,
    /// Root salt of a plain mixed letter. Used only for local contact recognition.
    pub mixed_salt: Option<String>,
    /// A missing or uncheckable ancestor of this accepted copy. No hidden message text.
    #[serde(skip_serializing_if = "String::is_empty")]
    #[schema(required = false)]
    pub mixed_gap: String,
    /// Signed plain file metadata, available only on readable and accepted messages.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub mixed_files: Vec<mixed::MixedFile>,
    /// The encrypted object and just this recipient's wrap, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub sealed: Option<sealed::SealedCopy>,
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
    /// The author's own private envelope, omitted for all other holders.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub bcc: Vec<String>,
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
    /// When this copy returns to the inbox, in Unix seconds.
    #[schema(required = false)]
    pub snooze_until: Option<i64>,
    /// When to flag this copy if nobody replies, in Unix seconds.
    #[schema(required = false)]
    pub follow_up_at: Option<i64>,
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
    // Two independent sends can share a second and every visible field. Keep
    // their private envelopes and their remote jobs distinct.
    salt: String,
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

pub(crate) fn content_id(core: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(ID_TAG);
    hash.update(core);
    URL_SAFE_NO_PAD.encode(hash.finalize())
}

fn snippet(body: Option<&str>) -> String {
    body.unwrap_or_default().chars().take(200).collect()
}

pub(crate) fn check_input(input: &SendInput) -> Result<(), &'static str> {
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
            snooze_until=CASE WHEN excluded.unread=1 THEN NULL ELSE letter_threads.snooze_until END,
            follow_up_at=CASE WHEN excluded.unread=1 THEN NULL ELSE letter_threads.follow_up_at END,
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
    if unread && !request {
        rules::apply(tx, username, cid, id, from).await?;
    }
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
    deliver(db, sender, input, parent, now_at, None).await
}

async fn deliver(
    db: &Db,
    sender: &str,
    input: &SendInput,
    parent: Option<&str>,
    now_at: i64,
    scheduled: Option<&drafts::Due>,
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
    if let Some(due) = scheduled {
        due.take(&mut tx, now_at).await?;
    }
    if !crate::api::access_profiles::letters_allowed(
        &mut tx,
        &sender,
        remote_hosts.iter().map(String::as_str),
        !input.files.is_empty(),
    )
    .await?
    {
        return Err(sqlx::Error::Protocol("letters_off".into()));
    }
    let mut share = Vec::new();
    let parent_cid = if let Some(parent_id) = parent {
        let cid = sqlx::query_scalar::<_, String>(
            "SELECT cid FROM letter_box WHERE id=$1 AND username=$2 AND hidden=0 AND mod_removed=0
               AND NOT EXISTS(SELECT 1 FROM letter_sealed WHERE id=$1)
               AND NOT EXISTS(SELECT 1 FROM letter_objects WHERE id=$1 AND salt IS NOT NULL)",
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
                 WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.hidden=0 AND b.mod_removed=0",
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
        salt: URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>()),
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
    for (ord, shared) in share.iter().enumerate() {
        sqlx::query(
            "INSERT INTO letter_share(id,shared,ord) VALUES($1,$2,$3)
             ON CONFLICT(id,shared) DO NOTHING",
        )
        .bind(&id)
        .bind(shared)
        .bind(ord as i64)
        .execute(&mut *tx)
        .await?;
    }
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
            if !crate::api::access_profiles::letters_allowed(
                &mut tx,
                &name,
                [],
                !input.files.is_empty(),
            )
            .await?
            {
                return Err(sqlx::Error::Protocol("letters_blocked".into()));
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
            // A recycled username may join unrelated older correspondence. Refuse
            // only when the shared path explicitly names the previous local account.
            if !share.is_empty()
                && sqlx::query(
                    "SELECT 1 FROM letter_name_holds h JOIN users u ON u.username=h.username
                 JOIN letter_share s ON s.id=$2
                 JOIN letter_objects o ON o.id=s.shared AND o.ts<u.created_at
                 JOIN letter_box b ON b.username=$3 AND b.id=o.id AND b.cid=o.cid
                 WHERE h.username=$1 AND (b.from_addr=h.username OR
                   (b.from_addr NOT LIKE '%@%' AND EXISTS (
                    SELECT 1 FROM letter_rcpts r WHERE r.id=o.id AND r.address=h.username)))
                 LIMIT 1",
                )
                .bind(&name)
                .bind(&id)
                .bind(&sender)
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
            {
                return Err(sqlx::Error::Protocol("new_recipient_account".into()));
            }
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
            if !share.is_empty() {
                copy_plain_path(&mut tx, &name, &cid, Some(&id)).await?;
            }
            local.push(LocalDelivery {
                to: name,
                status: "delivered".into(),
            });
        }
    }
    let mut remote_result = Vec::new();
    for (host, recipients) in remote {
        remember_host(&mut tx, &sender, &host, now_at).await?;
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

// Project deadlines at read time. This works on read replicas and after a restart, without
// scanning everyone's mail or waiting for a cleanup job. A due follow-up stays visible until
// acknowledged, independently of the read receipts on individual messages.
macro_rules! mailbox {
    ($query:literal) => {
        sqlx::query(concat!(
            "WITH mailbox AS (
               SELECT username,cid,subject,last_at,muted,pinned,count,left_at,
                      CASE WHEN snooze_until>$2 THEN snooze_until END AS snooze_until,
                      follow_up_at,
                      CASE WHEN follow_up_at<=$2 THEN 'inbox'
                           WHEN snooze_until>$2 THEN 'snoozed' ELSE folder END AS folder,
                      CASE WHEN follow_up_at<=$2 AND unread=0 THEN 1 ELSE unread END AS unread,
                      CASE WHEN follow_up_at<=$2 AND follow_up_at>last_at THEN follow_up_at
                           WHEN snooze_until<=$2 AND snooze_until>last_at THEN snooze_until
                           ELSE last_at END AS activity
               FROM letter_threads t WHERE username=$1 AND NOT EXISTS(
                  SELECT 1 FROM letter_mixed_holders h WHERE h.username=t.username AND h.cid=t.cid
                  AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=h.username AND u.uid=h.uid))) ",
            $query
        ))
    };
}

pub async fn list(
    db: &Db,
    username: &str,
    folder: Option<&str>,
    limit: i64,
    offset: i64,
    now: i64,
) -> sqlx::Result<Vec<LetterSummary>> {
    let folder = folder.unwrap_or("inbox");
    // Pick the sender and preview from the same visible copy, including ties
    // between messages sent during one second. Sent is a view across folders.
    let rows = mailbox!(
        ", page AS (
         SELECT t.cid,CASE WHEN b.mod_removed<>0 THEN ''
                           WHEN s.id IS NULL THEN t.subject ELSE 'Sealed letter' END AS subject,
                CASE WHEN b.mod_removed=0 THEN o.body END AS body,t.last_at,t.unread,t.count,t.folder,
                b.from_addr AS author,t.pinned,t.muted,t.snooze_until,t.follow_up_at,t.activity
         FROM mailbox t
         JOIN letter_box b ON b.username=t.username AND b.cid=t.cid
            AND b.id=(SELECT x.id FROM letter_box x
                      WHERE x.username=t.username AND x.cid=t.cid AND x.hidden=0
                      ORDER BY x.at DESC,x.id DESC LIMIT 1)
         JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         LEFT JOIN letter_sealed s ON s.id=b.id
         WHERE (t.folder=$3 OR ($3='sent' AND EXISTS (
            SELECT 1 FROM letter_box sent WHERE sent.username=t.username AND sent.cid=t.cid
            AND sent.reasons='author' AND sent.hidden=0)))
         ORDER BY t.pinned DESC,t.activity DESC,t.cid DESC LIMIT $4 OFFSET $5)
         SELECT p.*,l.name AS label_name,
              CAST(CASE WHEN EXISTS(
                 SELECT 1 FROM letter_box h JOIN letter_files f ON f.id=h.id
                 WHERE h.username=$1 AND h.cid=p.cid AND h.files=1
                 AND h.request=0 AND h.hidden=0 AND h.mod_removed=0
                 AND (f.expires_at IS NULL OR f.expires_at>$2)
                 AND (NOT EXISTS(SELECT 1 FROM letter_sealed s WHERE s.id=h.id)
                      OR EXISTS(SELECT 1 FROM letter_wraps w JOIN users u ON u.username=w.username AND u.uid=w.uid
                         WHERE w.username=h.username AND w.cid=h.cid AND w.id=h.id))
              ) THEN 1 ELSE 0 END AS BIGINT) AS has_files
         FROM page p
         LEFT JOIN letter_thread_labels x ON x.username=$1 AND x.cid=p.cid
         LEFT JOIN letter_labels l ON l.username=x.username AND l.id=x.label_id
         ORDER BY p.pinned DESC,p.activity DESC,p.cid DESC,l.position,l.name"
    )
    .bind(username)
    .bind(now)
    .bind(folder)
    .bind(limit.clamp(1, 100))
    .bind(offset.max(0))
    .fetch_all(db)
    .await?;
    // Apply LIMIT before joining labels so the next page never repeats a labelled thread.
    let mut page = Vec::<LetterSummary>::new();
    for r in rows {
        let cid: String = r.try_get("cid")?;
        if page.last().is_none_or(|last| last.cid != cid) {
            page.push(LetterSummary {
                cid,
                labels: Vec::new(),
                author: r.try_get("author")?,
                pinned: r.try_get::<i64, _>("pinned")? != 0,
                muted: r.try_get::<i64, _>("muted")? != 0,
                snooze_until: r.try_get("snooze_until")?,
                follow_up_at: r.try_get("follow_up_at")?,
                subject: r.try_get(1)?,
                snippet: snippet(r.try_get::<Option<String>, _>("body")?.as_deref()),
                last_at: r.try_get(3)?,
                unread: r.try_get::<i64, _>(4)? != 0,
                count: r.try_get(5)?,
                has_files: r.try_get::<i64, _>("has_files")? != 0,
                folder: r.try_get(6)?,
            });
        }
        if let Some(label) = r.try_get::<Option<String>, _>("label_name")?
            && let Some(last) = page.last_mut()
        {
            last.labels.push(label);
        }
    }
    Ok(page)
}

pub async fn counts(db: &Db, username: &str, now: i64) -> sqlx::Result<(i64, i64)> {
    let row = mailbox!(
        "SELECT COUNT(CASE WHEN folder='inbox' AND unread>0 AND muted=0 THEN 1 END),
                COUNT(CASE WHEN folder='requests' THEN 1 END)
         FROM mailbox"
    )
    .bind(username)
    .bind(now)
    .fetch_one(db)
    .await?;
    Ok((row.try_get(0)?, row.try_get(1)?))
}

pub async fn thread(
    db: &Db,
    username: &str,
    cid: &str,
    now: i64,
) -> sqlx::Result<Option<LetterThread>> {
    let state = mailbox!(
        "SELECT CASE WHEN EXISTS (SELECT 1 FROM letter_box bx JOIN letter_sealed sz ON sz.id=bx.id WHERE bx.username=$1 AND bx.cid=$3)
                     THEN 'Sealed letter'
                     WHEN EXISTS (SELECT 1 FROM letter_box bx WHERE bx.username=$1 AND bx.cid=$3 AND bx.id=$3 AND bx.mod_removed<>0)
                     THEN '' ELSE subject END AS subject,
                folder,pinned,muted,unread,left_at,snooze_until,follow_up_at FROM mailbox WHERE cid=$3"
    )
        .bind(username).bind(now).bind(cid).fetch_optional(db).await?;
    let Some(state) = state else { return Ok(None) };
    let rows = sqlx::query(
        "SELECT o.id,o.cid,o.parent,CASE WHEN b.mod_removed=0 THEN o.subject ELSE '' END AS subject,
                CASE WHEN b.mod_removed=0 THEN o.body END AS body,o.ts,b.reasons,b.from_addr,b.is_read,b.request,
                CASE WHEN b.request=0 AND b.mod_removed=0 THEN o.salt END AS mixed_salt,
                CASE WHEN b.request=0 AND b.mod_removed=0 AND o.salt IS NOT NULL THEN (
                  SELECT g.why FROM letter_share a JOIN letter_gaps g ON g.id=a.shared
                  WHERE a.id=b.id AND g.username=b.username AND g.cid=b.cid
                    AND NOT EXISTS(SELECT 1 FROM letter_box held WHERE held.id=g.id AND held.username=g.username AND held.cid=g.cid)
                  ORDER BY a.ord DESC LIMIT 1) END AS mixed_gap,
                CASE WHEN b.files=1 AND b.request=0 AND b.mod_removed=0 AND o.salt IS NOT NULL THEN o.core END AS mixed_core,
                CASE WHEN s.id IS NOT NULL AND b.mod_removed=0 THEN o.core END AS sealed_core,
                w.wrapped,s.snapshot
         FROM letter_box b JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         LEFT JOIN letter_sealed s ON s.id=b.id
         LEFT JOIN letter_wraps w ON w.id=b.id AND w.cid=b.cid AND w.username=b.username
              AND w.uid=(SELECT uid FROM users WHERE username=b.username)
         WHERE b.username=$1 AND b.cid=$2 AND b.hidden=0 ORDER BY o.ts ASC,o.id ASC",
    )
    .bind(username)
    .bind(cid)
    .fetch_all(db)
    .await?;
    // Load all visible To and Cc fields together instead of two more queries per message.
    let mut recipients = BTreeMap::<String, (Vec<String>, Vec<String>)>::new();
    let mut envelopes = BTreeMap::<String, Vec<String>>::new();
    for row in sqlx::query(
        "SELECT b.id,e.address FROM letter_box b JOIN letter_bcc e ON e.id=b.id
         WHERE b.username=$1 AND b.cid=$2 AND b.reasons='author' AND b.hidden=0 AND b.mod_removed=0
         ORDER BY b.id,e.address",
    )
    .bind(username)
    .bind(cid)
    .fetch_all(db)
    .await?
    {
        envelopes
            .entry(row.try_get("id")?)
            .or_default()
            .push(row.try_get("address")?);
    }
    for row in sqlx::query(
        "SELECT r.id,r.field,r.address,b.from_addr
         FROM letter_box b JOIN letter_rcpts r ON r.id=b.id
         WHERE b.username=$1 AND b.cid=$2 AND b.hidden=0 AND b.mod_removed=0 ORDER BY r.id,r.field,r.ord",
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
            && !address.starts_with("p2p~")
        {
            address = format!("{address}@{host}");
        }
        match row.try_get::<String, _>("field")?.as_str() {
            "to" => to.push(address),
            "cc" => cc.push(address),
            _ => {}
        }
    }
    let mut snapshots = forward::visible(db, username, cid).await?;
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
        let sealed = sealed::copy(&row)?;
        if sealed.is_some() {
            body = Some("This letter is sealed. Update the app to read it.".into());
        }
        messages.push(LetterMessage {
            snapshots: snapshots.remove(&id).unwrap_or_default(),
            mixed_files: mixed::metadata(&row)?,
            mixed_gap: row
                .try_get::<Option<String>, _>("mixed_gap")?
                .unwrap_or_default(),
            mixed_salt: row
                .try_get::<Option<Vec<u8>>, _>("mixed_salt")?
                .map(|b| URL_SAFE_NO_PAD.encode(b)),
            sealed,
            bcc: envelopes.remove(&id).unwrap_or_default(),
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
        snooze_until: state.try_get("snooze_until")?,
        follow_up_at: state.try_get("follow_up_at")?,
        left: state.try_get::<Option<i64>, _>("left_at")?.is_some(),
        unread: state.try_get("unread")?,
        messages,
    }))
}

/// Both controls belong to the caller's copy. A new deadline replaces the other reminder,
/// and clearing a stale one cannot cancel a newer timer of a different kind.
pub enum Timer {
    Snooze(Option<i64>),
    FollowUp(Option<i64>),
}

pub async fn set_timer(db: &Db, username: &str, cid: &str, timer: Timer) -> sqlx::Result<bool> {
    let (snooze, at) = match timer {
        Timer::Snooze(at) => (true, at),
        Timer::FollowUp(at) => (false, at),
    };
    let changed = sqlx::query(
        "UPDATE letter_threads SET
            snooze_until=CASE WHEN $3=1 THEN CAST($4 AS BIGINT) WHEN $4 IS NOT NULL THEN NULL ELSE snooze_until END,
            follow_up_at=CASE WHEN $3=0 THEN CAST($4 AS BIGINT) WHEN $4 IS NOT NULL THEN NULL ELSE follow_up_at END,
            folder=CASE WHEN $3=1 AND $4 IS NOT NULL THEN 'inbox' ELSE folder END
         WHERE username=$1 AND cid=$2 AND folder IN ('inbox','archive') AND left_at IS NULL",
    )
    .bind(username)
    .bind(cid)
    .bind(i64::from(snooze))
    .bind(at)
    .execute(db)
    .await?
    .rows_affected();
    Ok(changed != 0)
}

/// Mark every visible message in a recipient's copy as read.
pub async fn mark_read(db: &Db, username: &str, cid: &str, now: i64) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    // Serialize the thread counter before marking individual copies. A concurrent
    // delivery on Postgres will either be read here or increment the counter later.
    let changed = sqlx::query(
        "UPDATE letter_threads SET unread=0,
            folder=CASE WHEN follow_up_at<=$3 THEN 'inbox' ELSE folder END,
            follow_up_at=CASE WHEN follow_up_at<=$3 THEN NULL ELSE follow_up_at END
         WHERE username=$1 AND cid=$2",
    )
    .bind(username)
    .bind(cid)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 0 {
        sqlx::query("UPDATE letter_box SET is_read=1 WHERE username=$1 AND cid=$2 AND is_read=0")
            .bind(username)
            .bind(cid)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(changed != 0)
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
        "UPDATE letter_threads SET folder=$1, snooze_until=NULL,
            follow_up_at=CASE WHEN $1='trash' OR follow_up_at<=$4 THEN NULL ELSE follow_up_at END,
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

// The sender shares only ancestors they actually hold, never siblings or their
// private Bcc envelope. The delivering copy must exist and be accepted first.
// Historical copies are read and do not run rules, notifications or timers.
async fn copy_plain_path(
    tx: &mut AnyConnection,
    username: &str,
    cid: &str,
    direct: Option<&str>,
) -> sqlx::Result<()> {
    let added = sqlx::query(
        "INSERT INTO letter_box(username,cid,id,reasons,from_addr,at,is_read)
         SELECT DISTINCT b.username,b.cid,a.id,'chain',a.from_addr,a.at,1
         FROM letter_box b JOIN letter_share s ON s.id=b.id
         JOIN letter_box a ON a.username=b.from_addr AND a.cid=b.cid AND a.id=s.shared
         WHERE b.username=$1 AND b.cid=$2 AND (b.id=$3 OR $3 IS NULL)
           AND b.reasons IN ('to','cc','bcc') AND b.request=0 AND b.hidden=0 AND b.mod_removed=0
           AND a.hidden=0 AND a.mod_removed=0 AND a.request=0
           AND NOT EXISTS(SELECT 1 FROM letter_sealed z WHERE z.id=b.id OR z.id=a.id)
           AND NOT EXISTS(SELECT 1 FROM letter_objects z WHERE z.salt IS NOT NULL AND (z.id=b.id OR z.id=a.id))
         ON CONFLICT(username,cid,id) DO NOTHING",
    )
    .bind(username)
    .bind(cid)
    .bind(direct)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if added > 0 {
        sqlx::query("UPDATE letter_threads SET count=count+$3 WHERE username=$1 AND cid=$2")
            .bind(username)
            .bind(cid)
            .bind(added as i64)
            .execute(tx)
            .await?;
    }
    Ok(())
}

/// Accept a pending request and put it in the recipient's inbox.
pub async fn accept_request(db: &Db, username: &str, cid: &str) -> sqlx::Result<bool> {
    let mut tx = begin_write(db).await?;
    let result = accept_in(&mut tx, username, cid).await?;
    tx.commit().await?;
    Ok(result)
}

pub(crate) async fn remember_host(
    tx: &mut AnyConnection,
    username: &str,
    host: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO fed_known_hosts(username,host,since,last_local) VALUES($1,$2,$3,$3)
         ON CONFLICT(username,host) DO UPDATE SET last_local=excluded.last_local",
    )
    .bind(username)
    .bind(host)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    Ok(())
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
        if let Some(from) = sqlx::query_scalar::<_, String>(
            "SELECT from_addr FROM letter_box WHERE username=$1 AND cid=$2 AND request<>0 ORDER BY at LIMIT 1",
        )
        .bind(username)
        .bind(cid)
        .fetch_optional(&mut *tx)
        .await?
            && let Some((_, Some(host))) = address_parts(&from)
        {
            remember_host(tx, username, &host, super::now()).await?;
        }
        sqlx::query("UPDATE letter_box SET request=0 WHERE username=$1 AND cid=$2")
            .bind(username)
            .bind(cid)
            .execute(&mut *tx)
            .await?;
        sealed::copy_path(tx, username, cid).await?;
        mixed::copy_path(tx, username, cid, None).await?;
        copy_plain_path(tx, username, cid, None).await?;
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
        "UPDATE letter_threads SET left_at=$1, folder='archive', trashed_at=NULL, snooze_until=NULL, follow_up_at=NULL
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

/// Claim the oldest eligible delivery on its host and thread. Reclaim an expired lease
/// after a worker restart, and resume held work when this instance has a transport again.
/// Every transition compares the claim token, including when the same worker retries.
pub async fn claim_due(
    db: &Db,
    worker: &str,
    now_at: i64,
    transport_ready: bool,
) -> sqlx::Result<Option<AnyRow>> {
    let token = format!("{worker}-{:032x}", rand::random::<u128>());
    let mut tx = begin_write(db).await?;
    let row = sqlx::query(
        "UPDATE letter_outbox SET state='leased',leased_by=$1,lease_until=$2,attempts=attempts+1
         WHERE id=(
            SELECT j.id FROM letter_outbox j
            WHERE ((j.state='pending' AND j.next_at<=$3)
              OR (j.state='leased' AND j.lease_until<=$3)
              OR (j.state='held' AND ($4=1 OR j.expires_at<=$3)))
              AND NOT EXISTS (SELECT 1 FROM letter_outbox first_job
                 WHERE first_job.host=j.host AND first_job.cid=j.cid AND first_job.id<j.id
                 AND first_job.state IN ('pending','leased','held'))
            ORDER BY j.id LIMIT 1)
         AND ((state='pending' AND next_at<=$3) OR (state='leased' AND lease_until<=$3)
              OR (state='held' AND ($4=1 OR expires_at<=$3)))
         RETURNING id,state,host,body,attempts,expires_at,leased_by",
    )
    .bind(token)
    .bind(now_at.saturating_add(60))
    .bind(now_at)
    .bind(i64::from(transport_ready))
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(row)
}

pub async fn finish_job(
    db: &Db,
    claim: &AnyRow,
    ok: bool,
    error: Option<&str>,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state=$1,last_error=$2,finished_at=$3,lease_until=0,leased_by=NULL
         WHERE id=$4 AND state='leased' AND leased_by=$5",
    )
    .bind(if ok { "done" } else { "failed" })
    .bind(error)
    .bind(at)
    .bind(claim.try_get::<i64, _>("id")?)
    .bind(claim.try_get::<String, _>("leased_by")?)
    .execute(db)
    .await
    .map(|_| ())
}

/// Return a failed attempt to the pending queue with bounded exponential backoff.
pub async fn retry_job(db: &Db, claim: &AnyRow, error: &str, next_at: i64) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state='pending',last_error=$1,next_at=$2,lease_until=0,leased_by=NULL
         WHERE id=$3 AND state='leased' AND leased_by=$4",
    )
    .bind(error)
    .bind(next_at)
    .bind(claim.try_get::<i64, _>("id")?)
    .bind(claim.try_get::<String, _>("leased_by")?)
    .execute(db)
    .await
    .map(|_| ())
}

/// A transport hold does not count as a failed attempt.
pub async fn hold_job(db: &Db, claim: &AnyRow, reason: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE letter_outbox SET state='held',last_error=$1,lease_until=0,leased_by=NULL,attempts=attempts-1
         WHERE id=$2 AND state='leased' AND leased_by=$3",
    )
    .bind(reason)
    .bind(claim.try_get::<i64, _>("id")?)
    .bind(claim.try_get::<String, _>("leased_by")?)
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
    let Some(row) = claim_due(db, worker, now_at, false).await? else {
        return Ok(false);
    };
    hold_job(db, &row, REMOTE_TRANSPORT_UNAVAILABLE).await?;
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
    if sqlx::query(
        "SELECT 1 FROM letter_objects o LEFT JOIN letter_sealed s ON s.id=o.id
        WHERE (o.salt IS NOT NULL OR s.id IS NOT NULL) AND (o.cid=$1 OR o.id=$2) LIMIT 1",
    )
    .bind(cid)
    .bind(&wire.parent)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(sqlx::Error::Protocol("invalid Letter core".into()));
    }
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
    if remote_policy == "off"
        || !crate::api::access_profiles::letters_allowed(
            &mut tx,
            &recipient,
            [host],
            !wire.files.is_empty(),
        )
        .await?
    {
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
    async fn remote_leases_recover_after_restart_without_reordering_or_stale_writes() {
        for (state, temp) in crate::api::test_util::each_db("letters_leases").await {
            let db = &state.db;
            for msg in ["root", "reply"] {
                sqlx::query(
                    "INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at)
                     VALUES('alice','bundle','remote.test','thread',$1,'[]',$2,1,1,1000)",
                )
                .bind(msg)
                .bind(vec![1_u8])
                .execute(db)
                .await
                .unwrap();
            }
            let first = claim_due(db, "worker", 1, false).await.unwrap().unwrap();
            hold_job(db, &first, REMOTE_TRANSPORT_UNAVAILABLE)
                .await
                .unwrap();
            assert!(claim_due(db, "worker", 3, false).await.unwrap().is_none());
            let resumed = claim_due(db, "worker", 4, true).await.unwrap().unwrap();
            let root: i64 = resumed.try_get("id").unwrap();
            assert_eq!(root, first.try_get::<i64, _>("id").unwrap());
            assert_eq!(resumed.try_get::<i64, _>("attempts").unwrap(), 1);
            assert!(claim_due(db, "worker", 63, true).await.unwrap().is_none());
            let (a, b) = tokio::join!(
                claim_due(db, "worker", 64, true),
                claim_due(db, "worker", 64, true)
            );
            let claims = [a.unwrap(), b.unwrap()];
            assert_eq!(claims.iter().flatten().count(), 1);
            let current = claims.into_iter().flatten().next().unwrap();
            assert_eq!(current.try_get::<i64, _>("id").unwrap(), root);
            assert_eq!(current.try_get::<i64, _>("attempts").unwrap(), 2);
            retry_job(db, &resumed, "stale", 65).await.unwrap();
            finish_job(db, &first, true, None, 65).await.unwrap();
            hold_job(db, &resumed, "stale").await.unwrap();
            assert!(claim_due(db, "worker", 66, true).await.unwrap().is_none());
            retry_job(db, &current, "later", 75).await.unwrap();
            assert!(claim_due(db, "worker", 74, true).await.unwrap().is_none());
            let final_attempt = claim_due(db, "worker", 75, true).await.unwrap().unwrap();
            assert_eq!(final_attempt.try_get::<i64, _>("id").unwrap(), root);
            finish_job(db, &final_attempt, true, None, 76)
                .await
                .unwrap();
            let next = claim_due(db, "worker", 76, true).await.unwrap().unwrap();
            assert_ne!(next.try_get::<i64, _>("id").unwrap(), root);
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn due_remote_bundle_becomes_held_when_transport_is_missing() {
        let (state, path) =
            crate::api::test_util::temp_state("letters_hold_missing_transport").await;
        sqlx::query("INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at) VALUES('alice','bundle','example.test','cid','msg','[]',$1,0,0,604800)")
            .bind(vec![1_u8])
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
    async fn simultaneous_blind_sends_have_independent_envelopes_and_threads() {
        let (state, path) = crate::api::test_util::temp_state("letters_same_second").await;
        let db = &state.db;
        for name in ["alice", "bob", "carol"] {
            crate::db::NewUser::plain(name).add(db).await;
        }
        let mut blind = draft("bob", "Invitation");
        blind.to.clear();
        blind.bcc.push("bob".into());
        let first = create(db, "alice", &blind, None, 100).await.unwrap();
        blind.bcc = vec!["carol".into()];
        let second = create(db, "alice", &blind, None, 100).await.unwrap();
        assert_ne!(first.id, second.id);
        for (cid, recipient, other) in [(&first.cid, "bob", "carol"), (&second.cid, "carol", "bob")]
        {
            let author = thread(db, "alice", cid, 101).await.unwrap().unwrap();
            assert_eq!(author.messages[0].bcc, [recipient]);
            assert!(thread(db, recipient, cid, 101).await.unwrap().is_some());
            assert!(thread(db, other, cid, 101).await.unwrap().is_none());
        }
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn removal_redacts_only_that_holders_preview_thread_and_reply_path() {
        let (state, path) = crate::api::test_util::temp_state("letter_moderated").await;
        let db = &state.db;
        for name in ["alice", "bob"] {
            crate::db::NewUser::plain(name).add(db).await;
        }
        let mut input = draft("bob", "removed text");
        input.subject = "removed subject".into();
        let sent = create(db, "alice", &input, None, 100).await.unwrap();
        sqlx::query("UPDATE letter_box SET mod_removed=1 WHERE username='bob' AND id=$1")
            .bind(&sent.id)
            .execute(db)
            .await
            .unwrap();
        let view = thread(db, "bob", &sent.cid, 101).await.unwrap().unwrap();
        assert!(view.subject.is_empty());
        assert!(view.messages[0].subject.is_empty());
        assert!(view.messages[0].body.is_none());
        assert!(view.messages[0].to.is_empty());
        let page = list(db, "bob", Some(&view.folder), 10, 0, 101)
            .await
            .unwrap();
        assert!(page[0].snippet.is_empty());
        assert!(page[0].subject.is_empty());
        assert!(
            create(db, "bob", &draft("alice", "reply"), Some(&sent.id), 102)
                .await
                .is_err()
        );
        let own = thread(db, "alice", &sent.cid, 101).await.unwrap().unwrap();
        assert_eq!(own.messages[0].body.as_deref(), Some("removed text"));
        crate::api::test_util::done(state, path).await;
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
            list(db, "alice", Some("sent"), 10, 0, 12)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(
            list(db, "bob", Some("sent"), 10, 0, 12)
                .await
                .unwrap()
                .is_empty()
        );
        set_flag(db, "bob", cid, "pinned", true).await.unwrap();
        set_folder(db, "bob", cid, "archive", 2).await.unwrap();
        create(db, "alice", &draft("bob", "New"), parent, 3)
            .await
            .unwrap();
        let inbox = list(db, "bob", None, 10, 0, 12).await.unwrap();
        assert_eq!(inbox[0].author, "alice");
        assert_eq!(inbox[0].snippet, "New");
        assert!(!inbox[0].has_files);
        sqlx::query("INSERT INTO letter_files(id,ord,sha256,name,mime,size,expires_at) VALUES($1,0,'hash','note.txt','text/plain',5,20)")
            .bind(&root.id).execute(db).await.unwrap();
        assert!(list(db, "bob", None, 10, 0, 12).await.unwrap()[0].has_files);
        assert!(!list(db, "bob", None, 10, 0, 20).await.unwrap()[0].has_files);
        sqlx::query("UPDATE letter_box SET files=0 WHERE username='bob' AND id=$1")
            .bind(&root.id)
            .execute(db)
            .await
            .unwrap();
        assert!(!list(db, "bob", None, 10, 0, 12).await.unwrap()[0].has_files);
        assert!(list(db, "alice", Some("sent"), 10, 0, 12).await.unwrap()[0].has_files);
        assert!(inbox[0].pinned && !inbox[0].muted);
        assert_eq!(inbox[0].count, 2);
        assert_eq!(counts(db, "bob", 12).await.unwrap(), (1, 0));
        set_flag(db, "bob", cid, "muted", true).await.unwrap();
        assert_eq!(counts(db, "bob", 12).await.unwrap(), (0, 0));
        set_folder(db, "bob", cid, "archive", 4).await.unwrap();
        create(db, "alice", &draft("bob", "Quiet"), parent, 5)
            .await
            .unwrap();
        let archived = list(db, "bob", Some("archive"), 10, 0, 12).await.unwrap();
        assert!(archived[0].muted && archived[0].unread);
        assert_eq!(archived[0].snippet, "Quiet");
        assert!(leave(db, "bob", cid, 6).await.unwrap());
        create(db, "alice", &draft("bob", "Away"), parent, 7)
            .await
            .unwrap();
        let left = thread(db, "bob", cid, 12).await.unwrap().unwrap();
        assert!(left.left);
        assert_eq!(left.messages.len(), 3);
        assert!(rejoin(db, "bob", cid).await.unwrap());
        create(db, "alice", &draft("bob", "Back"), parent, 8)
            .await
            .unwrap();
        let back = thread(db, "bob", cid, 12).await.unwrap().unwrap();
        assert!(!back.left);
        assert_eq!(back.messages.len(), 4);
        assert_eq!(back.messages[3].body.as_deref(), Some("Back"));
        assert!(leave(db, "bob", cid, 9).await.unwrap());
        create(db, "bob", &draft("alice", "Reply"), parent, 10)
            .await
            .unwrap();
        assert!(!thread(db, "bob", cid, 12).await.unwrap().unwrap().left);
        let sent = list(db, "alice", Some("sent"), 10, 0, 12).await.unwrap();
        assert_eq!(sent[0].author, "bob");
        assert_eq!(sent[0].snippet, "Reply");
        assert!(!sent[0].pinned && !sent[0].muted);
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn marking_read_during_a_reply_keeps_the_thread_count_in_sync() {
        for (state, temp) in crate::api::test_util::each_db("letters_read_race").await {
            let db = &state.db;
            for name in ["alice", "bob"] {
                crate::db::NewUser::plain(name).add(db).await;
            }
            let start = create(db, "alice", &draft("bob", "Start"), None, 1)
                .await
                .unwrap();
            assert!(!mark_read(db, "carol", &start.cid, 1).await.unwrap());
            for at in 2..=5 {
                let reply = draft("bob", "Reply");
                let (seen, added) = tokio::join!(
                    mark_read(db, "bob", &start.cid, at),
                    create(db, "alice", &reply, Some(&start.id), at)
                );
                assert!(seen.unwrap());
                added.unwrap();
                let view = thread(db, "bob", &start.cid, at).await.unwrap().unwrap();
                assert_eq!(
                    view.unread,
                    view.messages.iter().filter(|m| !m.read).count() as i64
                );
            }
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn reminder_deadlines_and_replies_affect_only_the_holders_copy() {
        let (state, path) = crate::api::test_util::temp_state("letters_timing").await;
        let db = &state.db;
        crate::db::NewUser::plain("alice").add(db).await;
        crate::db::NewUser::plain("bob").add(db).await;
        let root = create(db, "alice", &draft("bob", "Hello"), None, 1)
            .await
            .unwrap();
        let cid = root.cid.as_str();
        let snooze = || Timer::Snooze(Some(50));
        let follow = || Timer::FollowUp(Some(80));
        assert!(!set_timer(db, "carol", cid, snooze()).await.unwrap());
        assert!(set_timer(db, "bob", cid, snooze()).await.unwrap());
        assert!(list(db, "bob", None, 10, 0, 49).await.unwrap().is_empty());
        assert_eq!(counts(db, "bob", 49).await.unwrap(), (0, 0));
        assert_eq!(
            list(db, "bob", Some("snoozed"), 10, 0, 49).await.unwrap()[0].snooze_until,
            Some(50)
        );
        assert_eq!(
            list(db, "alice", None, 10, 0, 49).await.unwrap()[0].snooze_until,
            None
        );
        assert_eq!(counts(db, "bob", 50).await.unwrap(), (1, 0));
        assert_eq!(
            list(db, "bob", None, 10, 0, 50).await.unwrap()[0].snooze_until,
            None
        );
        assert!(
            list(db, "bob", Some("snoozed"), 10, 0, 50)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(mark_read(db, "bob", cid, 51).await.unwrap());
        assert!(set_folder(db, "bob", cid, "archive", 52).await.unwrap());
        assert!(set_timer(db, "bob", cid, follow()).await.unwrap());
        assert!(
            set_timer(db, "bob", cid, Timer::Snooze(None))
                .await
                .unwrap()
        );
        assert_eq!(
            thread(db, "bob", cid, 79).await.unwrap().unwrap().folder,
            "archive"
        );
        assert_eq!(counts(db, "bob", 79).await.unwrap(), (0, 0));
        assert_eq!(counts(db, "bob", 80).await.unwrap(), (1, 0));
        let due = thread(db, "bob", cid, 80).await.unwrap().unwrap();
        assert_eq!(due.folder, "inbox");
        assert_eq!(due.follow_up_at, Some(80));
        assert_eq!(due.unread, 1);
        assert!(due.messages[0].read);
        assert!(mark_read(db, "bob", cid, 81).await.unwrap());
        assert_eq!(counts(db, "bob", 81).await.unwrap(), (0, 0));
        let seen = thread(db, "bob", cid, 81).await.unwrap().unwrap();
        assert_eq!(seen.folder, "inbox");
        assert_eq!(seen.follow_up_at, None);
        assert!(
            set_timer(db, "bob", cid, Timer::FollowUp(Some(110)))
                .await
                .unwrap()
        );
        assert!(
            set_timer(db, "alice", cid, Timer::Snooze(Some(120)))
                .await
                .unwrap()
        );
        create(db, "alice", &draft("bob", "Reply"), Some(&root.id), 90)
            .await
            .unwrap();
        assert_eq!(
            thread(db, "bob", cid, 91)
                .await
                .unwrap()
                .unwrap()
                .follow_up_at,
            None
        );
        assert_eq!(
            thread(db, "alice", cid, 91).await.unwrap().unwrap().folder,
            "snoozed"
        );
        create(db, "bob", &draft("alice", "Thanks"), Some(&root.id), 95)
            .await
            .unwrap();
        assert_eq!(
            thread(db, "alice", cid, 96).await.unwrap().unwrap().folder,
            "inbox"
        );
        assert!(mark_read(db, "bob", cid, 97).await.unwrap());
        assert_eq!(counts(db, "bob", 120).await.unwrap(), (0, 0));
        assert!(
            set_timer(db, "alice", cid, Timer::Snooze(Some(150)))
                .await
                .unwrap()
        );
        assert!(set_folder(db, "alice", cid, "trash", 125).await.unwrap());
        assert!(!set_timer(db, "alice", cid, follow()).await.unwrap());
        assert_eq!(
            thread(db, "alice", cid, 160).await.unwrap().unwrap().folder,
            "trash"
        );
        assert!(leave(db, "bob", cid, 130).await.unwrap());
        assert!(!set_timer(db, "bob", cid, follow()).await.unwrap());
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn a_new_recipient_gets_only_the_replied_to_path_after_consent() {
        for (state, handle) in crate::api::test_util::each_db("letters_shared_path").await {
            let db = &state.db;
            for name in ["alice", "bob", "carol", "dana", "eve"] {
                crate::db::NewUser::plain(name).add(db).await;
            }
            sqlx::query("INSERT INTO privacy(username,letters) VALUES('carol','known') ON CONFLICT(username) DO UPDATE SET letters='known'")
                .execute(db).await.unwrap();
            let mut start = draft("bob", "First");
            start.bcc.push("eve".into());
            let root = create(db, "alice", &start, None, 1).await.unwrap();
            create(
                db,
                "alice",
                &draft("bob", "Private sibling"),
                Some(&root.id),
                2,
            )
            .await
            .unwrap();
            let mut welcome = draft("carol", "Welcome");
            welcome.cc.push("dana".into());
            let shared = create(db, "bob", &welcome, Some(&root.id), 3)
                .await
                .unwrap();
            let request = thread(db, "carol", &root.cid, 4).await.unwrap().unwrap();
            assert_eq!(request.messages.len(), 1);
            assert!(request.messages[0].request);
            assert!(accept_request(db, "carol", &root.cid).await.unwrap());
            for name in ["carol", "dana"] {
                let view = thread(db, name, &root.cid, 5).await.unwrap().unwrap();
                assert_eq!(view.messages.len(), 2);
                assert_eq!(view.messages[0].id, root.id);
                assert_eq!(view.messages[0].reasons, "chain");
                assert!(view.messages[0].read && view.messages[0].bcc.is_empty());
                assert_eq!(view.messages[1].id, shared.id);
                assert_eq!(view.unread, 1);
                assert_eq!(list(db, name, None, 10, 0, 5).await.unwrap()[0].count, 2);
            }
            handle.done(state).await;
        }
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
        let first = thread(db, "bob", cid, 12).await.unwrap().unwrap();
        assert!(first.messages[0].request);
        assert_eq!(
            first.messages[0].body.as_ref().unwrap().chars().count(),
            2_000
        );
        assert_eq!(counts(db, "bob", 12).await.unwrap(), (0, 1));
        assert!(
            !set_timer(db, "bob", cid, Timer::Snooze(Some(30)))
                .await
                .unwrap()
        );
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
        let accepted = thread(db, "bob", cid, 12).await.unwrap().unwrap();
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
            assert!(thread(db, "bob", other, 12).await.unwrap().is_none());
            assert!(thread(db, "alice", other, 12).await.unwrap().is_some());
        }
        let request = create(db, "alice", &draft("bob", "Reply to accept"), None, 7)
            .await
            .unwrap();
        create(db, "bob", &draft("alice", "Yes"), Some(&request.id), 8)
            .await
            .unwrap();
        let replied = thread(db, "bob", &request.cid, 12).await.unwrap().unwrap();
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
