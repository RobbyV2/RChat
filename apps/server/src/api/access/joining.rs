//! A member's gate: let in, waiting to be let in, or locked until they agree to the rules. The
//! stored value is `members.gate`; `Joined` is how it applies now, and everything that asks
//! what a member may do or see takes one.

use crate::api::SettingsExt as _;
use rchat_automation::onboarding::{Gate, Onboarding, PendingView, effective_gate};
use rchat_perms::{Mask, masks};
use sqlx::Row;

use super::perms::held;
use crate::api::features::Feature;
use crate::api::{ApiError, Settings};

pub const FINISH_JOINING: &str = "Finish joining this server first";
pub const AGREE_TO_RULES: &str = "Agree to the updated rules to keep talking";

/// How a member's stored gate applies now: with server onboarding off for the site, only a
/// hold applies. Only `applied` makes one from a stored value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Joined(Gate);

impl Joined {
    /// Someone the gate lets act: a member who is in, and anyone who is not a member.
    pub const IN: Joined = Joined(Gate::In);

    /// The stored gate `stored` under the site's settings. A value no version wrote reads as a
    /// hold.
    pub(in crate::api::access) fn applied(stored: i64, settings: &Settings) -> Joined {
        let stored = u8::try_from(stored)
            .ok()
            .and_then(|v| Gate::try_from(v).ok())
            .unwrap_or(Gate::Held);
        Joined(effective_gate(
            stored,
            settings.on(Feature::ServerOnboarding),
        ))
    }

    pub fn gate(self) -> Gate {
        self.0
    }

    /// Not let in yet: pending or held. They hold no permission and see the pending view.
    pub fn waits(self) -> bool {
        matches!(self.0, Gate::Pending | Gate::Held)
    }

    /// Locked until they agree to the rules: every view is kept, acting is not.
    pub fn locked(self) -> bool {
        self.0 == Gate::RulesLock
    }

    /// Whether the member acts freely.
    pub fn acts(self) -> bool {
        self.0 == Gate::In
    }

    /// The refusal of something a member does, when the gate stops it.
    pub fn refusal(self) -> Option<ApiError> {
        match self.0 {
            Gate::In => None,
            Gate::Pending | Gate::Held => {
                Some(ApiError::locked_by(FINISH_JOINING, "joining", None))
            }
            Gate::RulesLock => Some(ApiError::locked_by(AGREE_TO_RULES, "rules", None)),
        }
    }

    /// `Ok` when the member acts freely.
    pub fn check(self) -> Result<(), ApiError> {
        match self.refusal() {
            Some(refused) => Err(refused),
            None => Ok(()),
        }
    }

    /// The stored gates that wait under `settings`, as an SQL list.
    pub fn waiting_sql(settings: &Settings) -> &'static str {
        match settings.on(Feature::ServerOnboarding) {
            true => "(1, 2)",
            false => "(2)",
        }
    }

    /// A relationship through a common server requires two visible memberships.
    /// The caller aliases the two rows as `a` and `b`.
    pub(crate) fn shared_sql(settings: &Settings) -> String {
        let waiting = Self::waiting_sql(settings);
        format!(
            "a.gate NOT IN {waiting} AND b.gate NOT IN {waiting} AND {} AND {}",
            crate::db::room_member_visible!("a"),
            crate::db::room_member_visible!("b")
        )
    }

    /// The stored gates that keep a member out of member lists under `settings`, as SQL about
    /// the `members` row named `m`.
    pub fn listed_sql(settings: &Settings) -> &'static str {
        match settings.on(Feature::ServerOnboarding) {
            true => concat!(
                "m.gate NOT IN (1, 2) AND ",
                crate::db::room_member_visible!("m")
            ),
            false => concat!("m.gate <> 2 AND ", crate::db::room_member_visible!("m")),
        }
    }
}

/// The servers in which a socket still gets gate updates but must neither
/// publish nor receive presence.
pub(crate) async fn waiting_servers(
    db: &crate::db::Db,
    user: &str,
    settings: &Settings,
) -> sqlx::Result<std::collections::HashSet<String>> {
    let sql = format!(
        "SELECT server FROM members WHERE username = $1 AND gate IN {}",
        Joined::waiting_sql(settings)
    );
    let rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
        .bind(user)
        .fetch_all(db)
        .await?;
    Ok(rows.into_iter().collect())
}

/// The channels a waiting member is limited to where the server shows them a waiting room.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Room {
    channels: Vec<i64>,
    talk: bool,
    visiting: bool,
}

impl Room {
    /// Whether the `channels` row `c` is one of the room's channels, as SQL.
    pub(in crate::api::access) fn sql(&self) -> String {
        match self.channels.is_empty() {
            true => "1 = 0".to_string(),
            false => format!(
                "c.id IN ({})",
                self.channels
                    .iter()
                    .map(i64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// The room as it limits someone who is not a member: guests and widgets see what a
    /// waiting member sees, and act there only as the channel's rules let visitors.
    pub(in crate::api::access) fn visiting(self) -> Room {
        Room {
            talk: false,
            visiting: true,
            ..self
        }
    }

    /// What the viewer holds in `channel` when the channel's rules give them `rules`: a waiting
    /// member reads a waiting-room channel, sending and reacting where the server lets them
    /// talk there; a visitor keeps `rules` there. Nothing anywhere else.
    pub(in crate::api::access) fn mask(&self, channel: Option<i64>, rules: Mask) -> Mask {
        let talk = match self.talk {
            true => masks::SEND | held::REACT,
            false => 0,
        };
        match (channel, self.visiting) {
            (Some(id), true) if self.channels.contains(&id) => rules,
            (Some(id), false) if self.channels.contains(&id) => masks::VIEW | masks::HISTORY | talk,
            (Some(_) | None, _) => 0,
        }
    }
}

/// How `server` shows itself to members who wait: `None` for everything read-only as someone
/// who is not a member reads it, or its waiting room. A server without onboarding, or a site
/// with server onboarding off, shows everything read-only. A config that can't be read shows
/// nothing.
pub(in crate::api::access) async fn waiting_room<'e, E>(
    ex: E,
    server: &str,
    settings: &Settings,
) -> sqlx::Result<Option<Room>>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    if !settings.on(Feature::ServerOnboarding) {
        return Ok(None);
    }
    let Some(row) = sqlx::query(
        "SELECT config FROM server_onboarding WHERE server = $1 AND enabled <> 0 AND pending_view = 'waiting_room'",
    )
    .bind(server)
    .fetch_optional(ex)
    .await?
    else {
        return Ok(None);
    };
    let config: String = row.try_get(0)?;
    let nothing = Room {
        channels: Vec::new(),
        talk: false,
        visiting: false,
    };
    Ok(Some(match serde_json::from_str::<Onboarding>(&config) {
        Ok(c) if c.pending_view == PendingView::WaitingRoom => Room {
            channels: c
                .waiting_room
                .iter()
                .filter_map(|id| match id {
                    rchat_automation::model::Id::Num(id) => Some(*id),
                    rchat_automation::model::Id::Str(_) => None,
                })
                .collect(),
            talk: c.waiting_talk,
            visiting: false,
        },
        Ok(_) | Err(_) => nothing,
    }))
}

/// Whether the server of the `channels` row `c` shows waiting members a waiting room, as SQL.
pub(crate) const ROOM_SQL: &str = "EXISTS(SELECT 1 FROM server_onboarding gso WHERE gso.server = c.server AND gso.enabled <> 0 AND gso.pending_view = 'waiting_room')";

/// For a statement over many servers about someone who is not a member: whether the server of
/// the `channels` row `c` shows them anything, as SQL. A server with a waiting room shows them
/// nothing there.
pub fn visiting_sql(settings: &Settings) -> String {
    match settings.on(Feature::ServerOnboarding) {
        true => format!("NOT {ROOM_SQL}"),
        false => "1 = 1".to_string(),
    }
}

/// For a statement about one server and someone who is not a member: whether the `channels` row
/// `c` is one they may see there, as SQL. A server with a waiting room shows them only it.
pub async fn visiting_room_sql(
    tx: &mut sqlx::AnyConnection,
    server: &str,
    settings: &Settings,
) -> sqlx::Result<String> {
    Ok(match waiting_room(tx, server, settings).await? {
        Some(room) => room.sql(),
        None => "1 = 1".to_string(),
    })
}
