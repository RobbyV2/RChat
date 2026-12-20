//! End-to-end encrypted messages as the API serves them.

use std::collections::HashMap;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sqlx::Row;

use crate::api::{ApiError, Message, placeholders};
use crate::db::{Db, User};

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

pub use rchat_wire::{Annotation, MessageE2ee};

/// Internal event construction precedes filtering for each socket. REST pages
/// are assembled for a particular viewer, including the credentials they used.
pub(crate) enum Reader<'a> {
    Internal,
    Viewer(Option<&'a User>),
}

/// Fills `e2ee` of the messages whose row is marked encrypted (`encrypted`, in the same
/// order) from their stored bodies, and moves their file into it: `media` stays `null` for
/// them, so apps that can't open them show only `content`, the placeholder.
pub(crate) async fn attach(
    db: &Db,
    reader: Reader<'_>,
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
    let access = match reader {
        Reader::Internal => None,
        Reader::Viewer(Some(viewer)) if viewer.principal.grant().is_none() => None,
        Reader::Viewer(viewer) => {
            let Some(access) = viewer
                .and_then(|u| u.principal.grant())
                .and_then(|g| g.encryption.as_ref())
            else {
                for (message, _) in msgs.iter_mut().zip(encrypted).filter(|(_, e)| **e) {
                    message.media = None;
                }
                return Ok(());
            };
            Some(access)
        }
    };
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
    let visible: Vec<_> = msgs
        .iter()
        .filter(|m| {
            bodies.get(&m.id).is_some_and(|body| {
                access.is_none_or(|a| a.reads(&body.group, body.epoch, m.dm_id))
            })
        })
        .map(|m| m.id)
        .collect();
    let mut carried = crate::api::e2ee::annotations::carried(db, &visible).await?;
    for (m, _) in msgs.iter_mut().zip(encrypted).filter(|(_, e)| **e) {
        let media = m.media.take();
        m.e2ee = bodies
            .remove(&m.id)
            .filter(|body| access.is_none_or(|a| a.reads(&body.group, body.epoch, m.dm_id)))
            .map(|body| MessageE2ee { media, ..body });
        if let Some((list, more)) = carried.remove(&m.id) {
            m.annotations = list
                .into_iter()
                .filter(|a| access.is_none_or(|access| access.reads(&a.group, a.epoch, m.dm_id)))
                .collect();
            m.annotations_more = more;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
