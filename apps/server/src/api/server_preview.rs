use axum::http::StatusCode;
use rchat_place::preview::{CheckedPreview, PreviewLayout};
use serde::{Deserialize, Serialize};
use sqlx::{Row, any::AnyRow};
use utoipa::ToSchema;

use super::access::{
    ChannelRights, ServerAccess,
    grants::{Granted, ManageServer, ServerEdit},
    not_found,
};
use super::{ApiError, ProfanityTarget, check_profanity};
use crate::db::Db;

/// Changes to the preview shown on a server card.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewChange {
    /// Revision in the server detail, or zero if unset.
    revision: i64,
    /// An empty block list shows only the server and the viewer's own activity.
    layout: PreviewLayout,
}

/// A server card for a current member. The membership list omits all channel references.
/// Open the server detail to get the references this member can see.
#[derive(Clone, Serialize, ToSchema)]
pub struct MemberPreview {
    /// Current revision to supply when editing the card.
    revision: i64,
    /// Visible sections in display order. The server list omits channel references.
    layout: PreviewLayout,
}

/// A card for an invite link. It cannot contain a member-only block.
#[derive(Serialize, ToSchema)]
#[serde(transparent)]
pub struct InviteCard(PreviewLayout);

fn read(raw: &str) -> Option<CheckedPreview> {
    if raw.len() > 8192 {
        return None;
    }
    serde_json::from_str::<PreviewLayout>(raw).ok()?.check()
}

fn channel_id(text: &str) -> Option<i64> {
    text.parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == text)
}

impl MemberPreview {
    fn project(row: &AnyRow, rights: Option<&ChannelRights>) -> sqlx::Result<Option<Self>> {
        let Some(raw) = row.try_get::<Option<String>, _>("preview_layout")? else {
            return Ok(None);
        };
        let Some(card) = read(&raw) else {
            return Ok(None);
        };
        Ok(Some(Self {
            revision: row.try_get("preview_revision")?,
            layout: card.for_member(|id| {
                rights.is_some_and(|allowed| channel_id(id).is_some_and(|id| allowed.shows(id)))
            }),
        }))
    }

    pub(super) fn listed(row: &AnyRow) -> sqlx::Result<Option<Self>> {
        Self::project(row, None)
    }

    pub(super) async fn detail(
        db: &Db,
        access: &ServerAccess,
        rights: &ChannelRights,
    ) -> Result<Option<Self>, ApiError> {
        if !access.is_member() {
            return Ok(None);
        }
        let row = sqlx::query("SELECT revision AS preview_revision, layout AS preview_layout FROM server_previews WHERE server = $1")
            .bind(access.name())
            .fetch_optional(db)
            .await?;
        Ok(row
            .as_ref()
            .map(|r| Self::project(r, Some(rights)))
            .transpose()?
            .flatten())
    }
}

pub(super) async fn invite(db: &Db, access: &ServerAccess) -> Result<Option<InviteCard>, ApiError> {
    let raw =
        sqlx::query_scalar::<_, String>("SELECT layout FROM server_previews WHERE server = $1")
            .bind(access.name())
            .fetch_optional(db)
            .await?;
    Ok(raw
        .as_deref()
        .and_then(read)
        .map(|card| InviteCard(card.for_invite())))
}

fn changed() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "Reload the server preview before saving",
    )
}

pub(super) struct Edit<'a> {
    server: &'a str,
    revision: i64,
    card: CheckedPreview,
}

impl PreviewChange {
    pub(super) async fn prepare<'a>(
        self,
        db: &Db,
        grant: &Granted<'a, ManageServer>,
    ) -> Result<Edit<'a>, ApiError> {
        let Self { revision, layout } = self;
        let invalid = || ApiError::invalid("Invalid server preview", "preview");
        if !(0..9_007_199_254_740_991).contains(&revision) {
            return Err(invalid());
        }
        let card = layout.check().ok_or_else(invalid)?;
        for text in card.text() {
            check_profanity(db, ProfanityTarget::ServerNames, text).await?;
        }
        if !grant.access().is_member() {
            return Err(not_found());
        }
        Ok(Edit {
            server: grant.server(),
            revision,
            card,
        })
    }
}

impl Edit<'_> {
    pub(super) async fn apply(self, edit: &mut ServerEdit<'_>) -> Result<i64, ApiError> {
        let Self {
            server,
            revision,
            card,
        } = self;
        if edit.server() != server {
            return Err(not_found());
        }
        let previous = if revision == 0 {
            None
        } else {
            let raw = sqlx::query_scalar::<_, String>(
                "SELECT layout FROM server_previews WHERE server = $1 AND revision = $2",
            )
            .bind(server)
            .bind(revision)
            .fetch_optional(edit.conn())
            .await?;
            Some(raw.as_deref().and_then(read).ok_or_else(changed)?)
        };
        let links_channels = |card: &CheckedPreview| card.channels().next().is_some();
        if links_channels(&card) || previous.as_ref().is_some_and(links_channels) {
            let rights = edit.plain_channel_rights().await?;
            for id in card.channels() {
                let id = channel_id(id)
                    .ok_or_else(|| ApiError::invalid("Invalid server preview", "preview"))?;
                if !rights.shows(id) {
                    return Err(not_found());
                }
            }
            for id in previous.iter().flat_map(|old| old.channels()) {
                if rights.hidden(channel_id(id).ok_or_else(changed)?) {
                    return Err(changed());
                }
            }
        }
        let layout = serde_json::to_string(card.layout()).map_err(ApiError::internal)?;
        let conn = edit.conn();
        let result = if revision == 0 {
            sqlx::query("INSERT INTO server_previews(server, revision, layout) VALUES($1, 1, $2) ON CONFLICT(server) DO NOTHING")
                .bind(server).bind(layout).execute(conn).await?
        } else {
            sqlx::query("UPDATE server_previews SET layout = $1, revision = revision + 1 WHERE server = $2 AND revision = $3")
                .bind(layout).bind(server).bind(revision).execute(conn).await?
        };
        if result.rows_affected() != 1 {
            return Err(changed());
        }
        Ok(revision + 1)
    }
}
