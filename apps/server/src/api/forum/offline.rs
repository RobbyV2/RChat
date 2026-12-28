//! Extra fields for the same readable messages admitted by the bulk history gate.

use std::collections::HashMap;

use hmac::{Hmac, KeyInit, Mac};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::Row;
use utoipa::ToSchema;

use super::{
    config::{self, ForumConfig},
    interactions::FOLLOWING,
    listing::answer_join,
    posts::{PostSummary, SUMMARY_COLUMNS},
};
use crate::{
    api::{ApiError, Message, access::ResolvedChannel},
    db::{Db, User},
};

/// Forum metadata for one page of a channel download.
#[derive(Serialize, ToSchema)]
pub struct BulkForum {
    /// Channel settings and tag definitions, including on an empty page.
    pub config: ForumConfig,
    /// Post state and the requesting account's choices, keyed by message id.
    pub entries: Vec<BulkForumEntry>,
}

/// Private download data for one opening post or reply. No voter keys are sent.
#[derive(Serialize, ToSchema)]
pub struct BulkForumEntry {
    /// A message in this page.
    pub id: i64,
    /// Opening post only. Its FAQ and pin positions are zero-based.
    pub post: Option<PostSummary>,
    /// Custom FAQ label. Without one, use the post title.
    pub faq_question: Option<String>,
    /// The caller's vote on this post or reply, +1 or -1.
    pub vote: Option<i64>,
    /// The caller's follow level on this thread, all or mentions.
    pub follow: Option<String>,
}

pub(crate) fn voter_key(pepper: &[u8], username: &str, since: i64, server: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(pepper).expect("HMAC accepts any key");
    mac.update(format!("forum-voter\0{username}\0{since}\0{server}").as_bytes());
    let fp = hex::encode(&Sha256::digest(pepper)[..4]);
    format!("v1:{fp}:{}", hex::encode(mac.finalize().into_bytes()))
}

pub(crate) struct ForumDownload<'a> {
    channel: &'a ResolvedChannel,
    voter: String,
    pub page: BulkForum,
}

impl<'a> ForumDownload<'a> {
    pub async fn new(
        db: &Db,
        channel: &'a ResolvedChannel,
        viewer: &User,
    ) -> Result<Self, ApiError> {
        let pepper = crate::db::pepper(db).await?;
        Ok(Self {
            channel,
            voter: voter_key(
                &pepper,
                &viewer.username,
                viewer.created_at,
                channel.server().name(),
            ),
            page: BulkForum {
                config: config::load(db, channel.id()).await?,
                entries: Vec::new(),
            },
        })
    }

    // The bulk reader supplies at most 200 messages, already scoped to this channel and
    // history floor. A vote on a reply is included even when its root is on a later page.
    pub async fn entries(
        &self,
        db: &Db,
        viewer: &User,
        messages: &[Message],
    ) -> Result<HashMap<i64, BulkForumEntry>, ApiError> {
        let mut entries = HashMap::<i64, BulkForumEntry>::new();
        let ids = messages
            .iter()
            .filter(|m| m.channel_id == Some(self.channel.id()) && m.e2ee.is_none())
            .map(|m| m.id.to_string())
            .collect::<Vec<_>>()
            .join(",");
        if ids.is_empty() {
            return Ok(entries);
        }
        let answer = answer_join(6);
        let floor = self.channel.history_floor(db).await?;
        let sql = format!(
            "SELECT {SUMMARY_COLUMNS}, m.id, v.value, f.level, t.tag_id
             FROM messages m
             LEFT JOIN forum_posts p ON p.message_id=m.id AND p.channel_id=m.channel_id AND m.thread_root_id IS NULL
             {answer}
             LEFT JOIN forum_post_tags t ON t.message_id=p.message_id
             LEFT JOIN votes v ON v.message_id=m.id AND v.voter=$2 AND v.server=$3
             LEFT JOIN thread_follows f ON f.root_id=p.message_id AND f.username=$4 AND f.created_at >= $5 AND {FOLLOWING}
             WHERE m.channel_id=$1 AND m.id IN ({ids}) AND m.expires_at IS NULL AND m.e2ee=0
             AND (p.message_id IS NOT NULL OR v.value IS NOT NULL)
             ORDER BY m.id, t.tag_id"
        );
        let request = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.channel.key())
            .bind(&self.voter)
            .bind(self.channel.server().key())
            .bind(&viewer.username)
            .bind(viewer.created_at);
        let rows = floor.bind(request).fetch_all(db).await?;
        let now = crate::db::now();
        for row in rows {
            let id = row.try_get(22)?;
            let entry = match entries.entry(id) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let post = row
                        .try_get::<Option<i64>, _>(0)?
                        .map(|_| PostSummary::from_row(&row, vec![], &self.page.config, now))
                        .transpose()?;
                    entry.insert(BulkForumEntry {
                        id,
                        post,
                        faq_question: row.try_get(19)?,
                        vote: row.try_get(23)?,
                        follow: row.try_get(24)?,
                    })
                }
            };
            if let (Some(post), Some(tag)) = (&mut entry.post, row.try_get::<Option<i64>, _>(25)?) {
                post.tags.push(tag);
            }
        }
        Ok(entries)
    }
}
