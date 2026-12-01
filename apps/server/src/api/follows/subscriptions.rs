use rchat_content::follows::{End, Inputs, OwnerSees, Pause, State as FollowState};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::super::access::{Proof, ResolvedChannel, resolve_channel};
use super::super::server_about::IconKind;
use super::super::{ApiError, Reason, ReasonKind, Settings, UserRef, allowed};
use crate::db::{Db, User, get_user};

/// Stored state of this subscription as reported to its managers.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowStatus {
    /// New publications and edits are delivered.
    Live,
    /// Deliveries are suspended until a switch or the owner's access changes.
    Paused,
    /// The subscription has ended permanently.
    Ended,
}

/// The delivery state and its reason.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowStateView {
    /// Whether this channel is receiving new publications.
    pub state: FollowStatus,
    /// The switch, missing permission or permanent end behind this state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type=Reason,required=false)]
    pub reason: Option<Reason>,
}

impl From<FollowState> for FollowStateView {
    fn from(state: FollowState) -> Self {
        let (state, why) = match state {
            FollowState::Live => (FollowStatus::Live, None),
            FollowState::Paused(pause) => (
                FollowStatus::Paused,
                Some(match pause {
                    Pause::SiteOff => (ReasonKind::OffSite, "following"),
                    Pause::SourceOff => (ReasonKind::OffServer, "follow_out"),
                    Pause::DestinationOff => (ReasonKind::OffServer, "follow_in"),
                    Pause::ChannelOff => (ReasonKind::OffChannel, "follow_in"),
                    Pause::NoOwner | Pause::OwnerCantSee => (ReasonKind::Perm, "owner"),
                    Pause::SourceRemoved => (ReasonKind::Perm, "source"),
                }),
            ),
            FollowState::Ended(end) => (
                FollowStatus::Ended,
                Some((
                    ReasonKind::Ended,
                    match end {
                        End::NotAnnouncement => "not_announcement",
                        End::SourceDeleted => "source_deleted",
                        End::RemovedBySource => "removed_by_source",
                    },
                )),
            ),
        };
        Self {
            state,
            reason: why.map(|(kind, control)| Reason::by(kind, control)),
        }
    }
}

/// Public source names retained by the destination channel.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowSource {
    /// Last known name of the announcement server.
    pub server: String,
    /// Last known name of the announcement channel.
    pub channel: String,
    /// Source channel id when the requesting account can open the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type=i64,required=false)]
    pub channel_id: Option<i64>,
}

/// A channel subscription as its destination managers see it.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Follow {
    /// The destination webhook id.
    pub id: i64,
    /// The destination text channel.
    pub channel_id: i64,
    /// The channel whose announcements are copied.
    pub source: FollowSource,
    /// The account whose source permissions deliveries use. Absent if the account has gone.
    pub owner: Option<UserRef>,
    /// Whether this subscription currently delivers publications.
    pub state: FollowStateView,
    /// When the subscription was created, in Unix seconds.
    pub created_at: i64,
    /// Unix seconds of the latest successful delivery, when present.
    pub last_delivered_at: Option<i64>,
    /// The most recent delivery failure, if any.
    pub last_error: Option<String>,
}

/// The appearance the destination server shows to source channel managers.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FollowerLook {
    /// Display name of the destination server.
    pub display_name: String,
    /// How to draw the destination server's icon when no uploaded image is shown.
    pub icon_kind: IconKind,
    /// Color of the destination server's header.
    pub banner_color: Option<String>,
    /// The destination server's uploaded icon, if any.
    pub icon_image: Option<String>,
}

/// A destination server following an announcement channel.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Follower {
    /// The subscription id used to remove this follower.
    pub id: i64,
    /// The destination server name.
    pub server: String,
    /// The destination server's display name and icon.
    pub icon: FollowerLook,
    /// When this subscription began, in Unix seconds.
    pub created_at: i64,
    /// Whether new messages currently reach this destination.
    pub state: FollowStateView,
}

/// Subscription counts shown only to managers of a destination channel.
#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct FollowCounts {
    /// Subscriptions currently delivering new publications.
    pub live: i64,
    /// Subscriptions waiting for a switch or for their owner's access.
    pub paused: i64,
    /// Subscriptions permanently stopped and retained until removal.
    pub ended: i64,
}

/// One page of subscriptions owned by a destination text channel.
#[derive(Serialize, ToSchema)]
pub struct FollowPage {
    /// At most fifty subscriptions, sorted by id.
    pub items: Vec<Follow>,
    /// Id to supply as after to request the next page.
    pub next: Option<i64>,
}

/// One page of destination servers following a source channel.
#[derive(Serialize, ToSchema)]
pub struct FollowerPage {
    /// Number of current subscriptions, including temporarily paused ones.
    pub count: i64,
    /// At most fifty current destination records, sorted by id.
    pub items: Vec<Follower>,
    /// Id to supply as after to request the next page.
    pub next: Option<i64>,
}

pub(super) struct RowData {
    pub id: i64,
    pub server: String,
    pub dest: i64,
    pub source: Option<i64>,
    pub source_key: Option<String>,
    pub owner: Option<String>,
    pub(super) source_server: String,
    pub(super) source_channel: String,
    pub(super) ended: Option<End>,
    source_off: bool,
    dest_off: bool,
    channel_off: bool,
    pub created: i64,
    last: Option<i64>,
    error: Option<String>,
    look: FollowerLook,
}

const SELECT: &str = "SELECT f.hook_id, f.server, h.channel_id, f.source_channel_id, u.username,
    f.source_server_name, f.source_channel_name, f.ended_reason,
    COALESCE(src.enabled,1), COALESCE(dst.enabled,1), COALESCE(ch.enabled,1),
    f.created_at, f.last_delivered_at, f.last_error,
    s.display_name, s.icon_kind, s.banner_color, s.icon_image, c.announce, c.server
    FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id AND h.kind='follow'
    JOIN servers s ON s.name=f.server
    LEFT JOIN channels c ON c.id=f.source_channel_id
    LEFT JOIN users u ON u.username=h.creator AND u.password_hash <> '!purging'
    LEFT JOIN server_features src ON src.server=c.server AND src.feature='follow_out'
    LEFT JOIN server_features dst ON dst.server=f.server AND dst.feature='follow_in'
    LEFT JOIN channel_features ch ON ch.channel_id=h.channel_id AND ch.feature='follow_in'";

pub(super) enum Selection {
    Id,
    Destination,
    Source,
}

impl RowData {
    fn read(row: &sqlx::any::AnyRow) -> sqlx::Result<Self> {
        let reason: Option<String> = row.try_get(7)?;
        let announce: Option<i64> = row.try_get(18)?;
        let ended = match reason.as_deref() {
            Some("not_announcement") => Some(End::NotAnnouncement),
            Some("removed_by_source") => Some(End::RemovedBySource),
            Some(_) => Some(End::SourceDeleted),
            None => match announce {
                None => Some(End::SourceDeleted),
                Some(0) => Some(End::NotAnnouncement),
                _ => None,
            },
        };
        let icon_kind: Option<String> = row.try_get(15)?;
        Ok(Self {
            id: row.try_get(0)?,
            server: row.try_get(1)?,
            dest: row.try_get(2)?,
            source: row.try_get(3)?,
            source_key: row.try_get(19)?,
            owner: row.try_get(4)?,
            source_server: row.try_get(5)?,
            source_channel: row.try_get(6)?,
            ended,
            source_off: row.try_get::<i64, _>(8)? == 0,
            dest_off: row.try_get::<i64, _>(9)? == 0,
            channel_off: row.try_get::<i64, _>(10)? == 0,
            created: row.try_get(11)?,
            last: row.try_get(12)?,
            error: row.try_get(13)?,
            look: FollowerLook {
                display_name: row.try_get(14)?,
                icon_kind: IconKind::stored(icon_kind.as_deref()),
                banner_color: row.try_get(16)?,
                icon_image: row.try_get(17)?,
            },
        })
    }

    pub(super) async fn read_page(
        db: &Db,
        select: Selection,
        key: i64,
        after: i64,
    ) -> Result<Vec<Self>, ApiError> {
        let condition = match select {
            Selection::Id => "f.hook_id=$1",
            Selection::Destination => "h.channel_id=$1",
            Selection::Source => "f.source_channel_id=$1 AND f.ended_at IS NULL",
        };
        let sql = sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE {condition} AND f.hook_id>$2 ORDER BY f.hook_id LIMIT 51"
        ));
        Ok(sqlx::query(sql)
            .bind(key)
            .bind(after)
            .fetch_all(db)
            .await?
            .iter()
            .map(Self::read)
            .collect::<Result<_, _>>()?)
    }

    pub(super) async fn see(
        db: &Db,
        source: Option<i64>,
        user: &User,
    ) -> Result<Option<ResolvedChannel>, ApiError> {
        let Some(id) = source else { return Ok(None) };
        allowed(resolve_channel(db, id, Some(user), &Proof::none()).await)
    }

    /// The owner's account as a regular reader. Staff access is never used for deliveries.
    pub(super) async fn owner(&self, db: &Db) -> Result<Option<User>, ApiError> {
        let Some(owner) = &self.owner else {
            return Ok(None);
        };
        Ok(get_user(db, owner).await?.map(|user| user.plain()))
    }

    pub(super) fn with_owner(&self, settings: &Settings, owner: OwnerSees) -> FollowState {
        rchat_content::follows::state(&Inputs {
            ended: self.ended,
            site: settings.following,
            follow_out: !self.source_off,
            follow_in_server: !self.dest_off,
            follow_in_channel: !self.channel_off,
            owner,
            source_live: true,
        })
    }

    pub(super) async fn state(
        &self,
        db: &Db,
        settings: &Settings,
    ) -> Result<FollowState, ApiError> {
        let switches = self.with_owner(settings, OwnerSees::Yes);
        if switches != FollowState::Live {
            return Ok(switches);
        }
        let owner = match self.owner(db).await? {
            None => OwnerSees::Gone,
            Some(user) if Self::see(db, self.source, &user).await?.is_some() => OwnerSees::Yes,
            Some(_) => OwnerSees::No,
        };
        Ok(self.with_owner(settings, owner))
    }

    pub(super) async fn follow(
        &self,
        db: &Db,
        settings: &Settings,
        viewer: &User,
        users: &std::collections::HashMap<String, UserRef>,
    ) -> Result<Follow, ApiError> {
        let viewed = Self::see(db, self.source, viewer).await?.map(|c| c.id());
        Ok(Follow {
            id: self.id,
            channel_id: self.dest,
            source: FollowSource {
                server: self.source_server.clone(),
                channel: self.source_channel.clone(),
                channel_id: viewed,
            },
            owner: self
                .owner
                .as_ref()
                .and_then(|name| users.get(name))
                .cloned(),
            state: self.state(db, settings).await?.into(),
            created_at: self.created,
            last_delivered_at: self.last,
            last_error: self.error.clone(),
        })
    }

    pub(super) async fn follower(self, db: &Db, settings: &Settings) -> Result<Follower, ApiError> {
        let state = self.state(db, settings).await?.into();
        Ok(Follower {
            id: self.id,
            server: self.server,
            icon: self.look,
            created_at: self.created,
            state,
        })
    }
}

pub(super) async fn follower_count(conn: &mut AnyConnection, source: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM channel_follows WHERE source_channel_id=$1 AND ended_at IS NULL",
    )
    .bind(source)
    .fetch_one(conn)
    .await
}
