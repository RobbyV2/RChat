//! End-to-end encrypted messages as the API serves them.

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::{ApiError, MediaRef, Message, placeholders};
use crate::db::Db;

/// The text an encrypted message stores in `content`, for apps that can't open it.
pub const PLACEHOLDER: &str = "This message is end-to-end encrypted. Update the app to read it.";
/// The text of an encryption notice row, for apps that can't read the notice.
pub const NOTICE_PLACEHOLDER: &str =
    "End-to-end encryption settings changed. Update the app to see them.";
/// The refusal of a plain write where only an encrypted one fits.
pub const UPDATE_TO_POST: &str = "This space is end-to-end encrypted. Update the app to post here.";
/// The refusal of a call join by an app that can't take part in an encrypted call.
pub const UPDATE_TO_JOIN_CALL: &str = "This call is end-to-end encrypted. Update the app to join.";

/// 400 `UPDATE_TO_POST`: a plain write on an encrypted message or in an encrypted space.
pub fn update_to_post() -> ApiError {
    ApiError::invalid(UPDATE_TO_POST, "e2ee")
}

/// What an end-to-end encrypted message carries for apps that open it.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct MessageE2ee {
    /// The encryption group it was sent in, 32 lowercase hex characters.
    #[schema(example = "6f1c0e3a9b2d4f5a8c7e1d0b3a2f4e5d")]
    pub group: String,
    /// The group epoch it was sealed under.
    pub epoch: i64,
    /// The sender's leaf in the group at that epoch.
    pub sender_leaf: i64,
    /// The sending device, 32 lowercase hex characters.
    pub device: String,
    /// Seconds until it disappears, from the timer set; 0 when it does not.
    pub timer: i64,
    /// The envelope, base64url without padding.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
    /// Unix seconds when the server deletes it; `null` without a timer.
    pub expires_at: Option<i64>,
    /// The encrypted file, whose key and name are inside the envelope; `null` without one.
    #[serde(default)]
    pub media: Option<MediaRef>,
}

/// An encrypted edit, reaction, vote or poll close of an encrypted message.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Annotation {
    /// Annotation id, increasing over time.
    pub id: i64,
    /// `edit`, `react`, `vote` or `poll_close`.
    #[schema(example = "react")]
    pub kind: String,
    /// Username of the account that wrote it.
    pub author: String,
    /// The writing device, 32 lowercase hex characters.
    pub device: String,
    /// The encryption group it was sealed in.
    pub group: String,
    /// The group epoch it was sealed under.
    pub epoch: i64,
    /// The writer's leaf in the group at that epoch.
    pub sender_leaf: i64,
    /// The envelope, base64url without padding.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
    /// Unix seconds when it was written.
    pub created_at: i64,
}

/// Fills `e2ee` of the messages whose row is marked encrypted (`encrypted`, in the same
/// order) from their stored bodies, and moves their file into it: `media` stays `null` for
/// them, so apps that can't open them show only `content`, the placeholder.
pub(crate) async fn attach(
    db: &Db,
    msgs: &mut [Message],
    encrypted: &[bool],
) -> Result<(), ApiError> {
    let ids: Vec<i64> = msgs
        .iter()
        .zip(encrypted)
        .filter(|(_, e)| **e)
        .map(|(m, _)| m.id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "SELECT message_id, group_id, epoch, sender_leaf, device_id, timer, env, frank, expires_at FROM e2ee_bodies WHERE message_id IN ({})",
        placeholders(1, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in &ids {
        query = query.bind(*id);
    }
    let mut bodies = HashMap::with_capacity(ids.len());
    for r in query.fetch_all(db).await? {
        let env: Vec<u8> = r.try_get(6)?;
        bodies.insert(
            r.try_get::<i64, _>(0)?,
            MessageE2ee {
                group: r.try_get(1)?,
                epoch: r.try_get(2)?,
                sender_leaf: r.try_get(3)?,
                device: r.try_get(4)?,
                timer: r.try_get(5)?,
                env: URL_SAFE_NO_PAD.encode(env),
                frank: r.try_get(7)?,
                expires_at: r.try_get(8)?,
                media: None,
            },
        );
    }
    let mut carried = crate::api::e2ee::annotations::carried(db, &ids).await?;
    for (m, _) in msgs.iter_mut().zip(encrypted).filter(|(_, e)| **e) {
        let media = m.media.take();
        m.e2ee = bodies
            .remove(&m.id)
            .map(|body| MessageE2ee { media, ..body });
        if let Some((list, more)) = carried.remove(&m.id) {
            m.annotations = list;
            m.annotations_more = more;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
