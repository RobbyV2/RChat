//! Franking: a reader reveals an encrypted message's signed plaintext and its franking key,
//! and the server checks them against the commitment it stored with the row, so a report or a
//! plain forward shows exactly what the author sent.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::codec::verify_stored;
use rchat_e2ee::envelope::{Aad, Envelope, Row, frank, sig_input, sig_len};
use serde_json::Value;
use sqlx::Row as _;

use crate::api::ApiError;
use crate::db::Db;

/// What a reveal is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrankTarget {
    Message(i64),
    Annotation(i64),
    /// A superseded edit, by its annotation id.
    Trail(i64),
}

/// What the check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrankCheck {
    /// The plaintext is what the stored row committed to, signed by the stored device.
    pub verified: bool,
    /// The message the row is, or is about.
    pub message_id: i64,
    pub author: String,
    pub device: String,
    pub created_at: i64,
    /// The plaintext names another account or device as its sender.
    pub author_mismatch: bool,
    /// The row's clear reply, which pings, is not the one the plaintext names.
    pub ping_mismatch: bool,
    /// The revealed plaintext, as JSON.
    pub inner: Option<Value>,
}

/// The stored facts a reveal is checked against.
struct Stored {
    group: String,
    epoch: i64,
    sender_leaf: i64,
    timer: i64,
    /// The stored envelope; `None` for a superseded edit, which keeps none.
    env: Option<Envelope>,
    window: Option<u32>,
    row: Row,
    scope: String,
    channel: Option<i64>,
    dm: Option<i64>,
    thread_root: i64,
    target: i64,
    message: i64,
    device: String,
    author: String,
    created_at: i64,
    frank: String,
    /// The clear reply of a message row; `None` for annotations.
    reply_to: Option<Option<i64>>,
}

async fn stored(db: &Db, target: FrankTarget) -> Result<Option<Stored>, ApiError> {
    let scope_of = |channel: Option<i64>, dm: Option<i64>| match (channel, dm) {
        (Some(c), _) => format!("c:{c}"),
        (None, Some(d)) => format!("d:{d}"),
        (None, None) => String::new(),
    };
    let env = |bytes: Vec<u8>| Envelope::decode(&bytes).ok();
    Ok(match target {
        FrankTarget::Message(id) => sqlx::query("SELECT b.group_id, b.epoch, b.sender_leaf, b.timer, b.env, m.channel_id, m.dm_id, m.thread_root_id, b.device_id, m.author, m.created_at, b.frank, m.reply_to FROM e2ee_bodies b JOIN messages m ON m.id = b.message_id WHERE b.message_id = $1")
            .bind(id)
            .fetch_optional(db)
            .await?
            .map(|r| -> sqlx::Result<Stored> {
                Ok(Stored {
                    group: r.try_get(0)?,
                    epoch: r.try_get(1)?,
                    sender_leaf: r.try_get(2)?,
                    timer: r.try_get(3)?,
                    env: env(r.try_get(4)?),
                    window: None,
                    row: Row::Message,
                    scope: scope_of(r.try_get(5)?, r.try_get(6)?),
                    channel: r.try_get(5)?,
                    dm: r.try_get(6)?,
                    thread_root: r.try_get::<Option<i64>, _>(7)?.unwrap_or(0),
                    target: 0,
                    message: id,
                    device: r.try_get(8)?,
                    author: r.try_get(9)?,
                    created_at: r.try_get(10)?,
                    frank: r.try_get(11)?,
                    reply_to: Some(r.try_get(12)?),
                })
            })
            .transpose()?,
        FrankTarget::Annotation(aid) => sqlx::query("SELECT a.group_id, a.epoch, a.sender_leaf, b.timer, a.env, m.channel_id, m.dm_id, m.thread_root_id, a.device_id, a.author, a.created_at, a.frank, a.kind, a.message_id FROM e2ee_annotations a JOIN messages m ON m.id = a.message_id JOIN e2ee_bodies b ON b.message_id = a.message_id WHERE a.id = $1")
            .bind(aid)
            .fetch_optional(db)
            .await?
            .map(|r| -> sqlx::Result<Stored> {
                let row = match r.try_get::<String, _>(12)?.as_str() {
                    "edit" => Row::Edit,
                    "react" => Row::React,
                    "vote" => Row::Vote,
                    _ => Row::PollClose,
                };
                Ok(Stored {
                    group: r.try_get(0)?,
                    epoch: r.try_get(1)?,
                    sender_leaf: r.try_get(2)?,
                    timer: r.try_get(3)?,
                    env: env(r.try_get(4)?),
                    window: None,
                    row,
                    scope: scope_of(r.try_get(5)?, r.try_get(6)?),
                    channel: r.try_get(5)?,
                    dm: r.try_get(6)?,
                    thread_root: r.try_get::<Option<i64>, _>(7)?.unwrap_or(0),
                    target: r.try_get(13)?,
                    message: r.try_get(13)?,
                    device: r.try_get(8)?,
                    author: r.try_get(9)?,
                    created_at: r.try_get(10)?,
                    frank: r.try_get(11)?,
                    reply_to: None,
                })
            })
            .transpose()?,
        FrankTarget::Trail(aid) => sqlx::query("SELECT t.group_id, t.epoch, t.sender_leaf, b.timer, m.channel_id, m.dm_id, m.thread_root_id, t.device_id, m.author, t.created_at, t.frank, t.message_id FROM e2ee_edit_trail t JOIN messages m ON m.id = t.message_id JOIN e2ee_bodies b ON b.message_id = t.message_id WHERE t.annotation_id = $1")
            .bind(aid)
            .fetch_optional(db)
            .await?
            .map(|r| -> sqlx::Result<Stored> {
                let timer: i64 = r.try_get(3)?;
                Ok(Stored {
                    group: r.try_get(0)?,
                    epoch: r.try_get(1)?,
                    sender_leaf: r.try_get(2)?,
                    timer,
                    env: None,
                    window: (timer == 0).then_some(0),
                    row: Row::Edit,
                    scope: scope_of(r.try_get(4)?, r.try_get(5)?),
                    channel: r.try_get(4)?,
                    dm: r.try_get(5)?,
                    thread_root: r.try_get::<Option<i64>, _>(6)?.unwrap_or(0),
                    target: r.try_get(11)?,
                    message: r.try_get(11)?,
                    device: r.try_get(7)?,
                    author: r.try_get(8)?,
                    created_at: r.try_get(9)?,
                    frank: r.try_get(10)?,
                    reply_to: None,
                })
            })
            .transpose()?,
    }
    .map(|mut s| {
        if let Some(env) = &s.env {
            s.window = Some(env.window);
        }
        s
    }))
}

impl Stored {
    /// The AAD the row's envelope was sealed under, rebuilt from what is stored.
    fn aad(&self) -> Option<Vec<u8>> {
        let group = hex::decode(&self.group).ok()?;
        Some(
            Aad {
                group_id: &group,
                epoch: u64::try_from(self.epoch).ok()?,
                sender_leaf: u32::try_from(self.sender_leaf).ok()?,
                timer: u32::try_from(self.timer).ok()?,
                window: self.window?,
                row: self.row,
                scope: &self.scope,
                thread_root: u64::try_from(self.thread_root).ok()?,
                target: u64::try_from(self.target).ok()?,
            }
            .encode(),
        )
    }
}

/// An encrypted row as stored, with the AAD its envelope was sealed under.
pub(crate) struct SealedRow {
    pub aad: Vec<u8>,
    pub env: Envelope,
    pub row: Row,
    pub scope: String,
    pub channel: Option<i64>,
    pub dm: Option<i64>,
    /// The message the row is, or is about.
    pub message: i64,
    pub author: String,
    pub device: String,
}

/// The message or annotation `target` as stored; `None` when there is no such encrypted row
/// with an envelope.
pub(crate) async fn sealed_row(
    db: &Db,
    target: FrankTarget,
) -> Result<Option<SealedRow>, ApiError> {
    let Some(stored) = stored(db, target).await? else {
        return Ok(None);
    };
    let Some(aad) = stored.aad() else {
        return Ok(None);
    };
    let Stored {
        env,
        row,
        scope,
        channel,
        dm,
        message,
        author,
        device,
        ..
    } = stored;
    Ok(env.map(|env| SealedRow {
        aad,
        env,
        row,
        scope,
        channel,
        dm,
        message,
        author,
        device,
    }))
}

/// Splits a revealed plaintext `u32(len) || inner || sig[64]`.
/// The content and the signature of a reveal, the signature `sig_len` bytes long.
fn split(revealed: &[u8], sig_len: usize) -> Option<(&[u8], &[u8])> {
    let (len, rest) = revealed.split_first_chunk::<4>()?;
    let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
    let (inner, rest) = rest.split_at_checked(len)?;
    Some((inner, rest.get(..sig_len)?))
}

/// Checks a reveal of `target`: `revealed` is base64url of `u32(len) || inner || sig`, `fk`
/// the franking key (base64url). It rebuilds the AAD from the stored row, checks the HMAC
/// against the stored commitment, that `inner.fk` is `fk`, the signature by the stored
/// device's key (revoked devices included), and whether `inner.from` names that device and its
/// account, and that `inner.exp` is the row's timer. `None` when there is no such encrypted row.
pub async fn frank_ok(
    db: &Db,
    target: FrankTarget,
    revealed: &str,
    fk: &str,
) -> Result<Option<FrankCheck>, ApiError> {
    let Some(stored) = stored(db, target).await? else {
        return Ok(None);
    };
    let mut check = FrankCheck {
        verified: false,
        message_id: stored.message,
        author: stored.author.clone(),
        device: stored.device.clone(),
        created_at: stored.created_at,
        author_mismatch: false,
        ping_mismatch: false,
        inner: None,
    };
    let bytes = URL_SAFE_NO_PAD.decode(revealed).ok();
    let key = URL_SAFE_NO_PAD
        .decode(fk)
        .ok()
        .and_then(|k| <[u8; 32]>::try_from(k.as_slice()).ok());
    let (Some(bytes), Some(key), Some(aad)) = (bytes, key, stored.aad()) else {
        return Ok(Some(check));
    };
    let signature_pub: Option<String> =
        sqlx::query_scalar("SELECT signature_pub FROM e2ee_devices WHERE id = $1")
            .bind(&stored.device)
            .fetch_optional(db)
            .await?;
    let Some(signature_pub) = signature_pub.and_then(|k| URL_SAFE_NO_PAD.decode(k).ok()) else {
        return Ok(Some(check));
    };
    let Some((inner, sig)) = split(&bytes, sig_len(&signature_pub)) else {
        return Ok(Some(check));
    };
    let parsed: Option<Value> = serde_json::from_slice(inner).ok();
    // A report may reveal content a device sent before the profile's keys became hybrid; its
    // signature is checked under the key the directory keeps for it.
    let signed = verify_stored(&signature_pub, &sig_input(&aad, inner), sig);
    let committed = frank(&key, &aad, inner) == stored.frank;
    let field = |name: &str| parsed.as_ref().and_then(|v| v.get(name));
    let fk_named = field("fk").and_then(Value::as_str) == Some(fk)
        && field("exp").and_then(Value::as_i64) == Some(stored.timer);
    let from = field("from");
    let named = from.and_then(|f| f.get("u")).and_then(Value::as_str)
        == Some(stored.author.as_str())
        && from.and_then(|f| f.get("d")).and_then(Value::as_str) == Some(stored.device.as_str());
    check.verified = signed && committed && fk_named;
    check.author_mismatch = check.verified && !named;
    check.ping_mismatch = check.verified
        && stored
            .reply_to
            .is_some_and(|clear| clear != field("reply_to").and_then(Value::as_i64));
    check.inner = parsed.filter(|_| check.verified);
    Ok(Some(check))
}

/// The text of an encrypted message, revealed by a reader and verified against the stored
/// row: a plain forward carries it. Only `reveal` makes one.
pub struct Revealed {
    message_id: i64,
    text: String,
    author: String,
    created_at: i64,
}

impl Revealed {
    pub fn message_id(&self) -> i64 {
        self.message_id
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn author(&self) -> &str {
        &self.author
    }

    pub fn created_at(&self) -> i64 {
        self.created_at
    }
}

pub const UNVERIFIED: &str = "Can't verify that message";

/// Reveals the text of the encrypted message `message`, which the access gate let the caller
/// read: `frank_ok` must verify it, name its author, and hold a `msg` payload with text.
pub async fn reveal(
    db: &Db,
    message: &crate::api::access::ResolvedMessage,
    revealed: &str,
    fk: &str,
) -> Result<Revealed, ApiError> {
    let id = message.sealed()?.scope().id();
    let unverified = || ApiError::invalid(UNVERIFIED, "inner");
    let check = frank_ok(db, FrankTarget::Message(id), revealed, fk)
        .await?
        .filter(|c| c.verified && !c.author_mismatch)
        .ok_or_else(unverified)?;
    let inner = check.inner.as_ref().ok_or_else(unverified)?;
    let text = match (
        inner.get("k").and_then(Value::as_str),
        inner.get("text").and_then(Value::as_str),
    ) {
        (Some("msg"), Some(text)) => text.to_string(),
        (_, _) => return Err(unverified()),
    };
    Ok(Revealed {
        message_id: id,
        text,
        author: check.author,
        created_at: check.created_at,
    })
}
