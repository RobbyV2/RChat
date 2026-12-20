//! Account notification rules shared by the hosted server and clients. Callers supply the
//! recipient's preferences, an already-visible event and the time in Unix milliseconds.

pub mod inbox;
mod kinds;
pub use kinds::{GroupKind, PingKind};
use serde::{Deserialize, Serialize};

/// Which arrivals can alert in a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "schema", schema(as = NotifyLevel))]
pub enum Level {
    All,
    Mentions,
    Nothing,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MuteUntil {
    Forever,
    #[serde(untagged)]
    At(f64),
}

#[cfg(feature = "schema")]
impl utoipa::PartialSchema for MuteUntil {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::{ObjectBuilder, OneOfBuilder, Type};

        OneOfBuilder::new()
            .description(Some(
                "A Unix timestamp in milliseconds, or forever for an indefinite mute.",
            ))
            .item(
                ObjectBuilder::new()
                    .schema_type(Type::String)
                    .enum_values(Some(["forever"])),
            )
            .item(ObjectBuilder::new().schema_type(Type::Number))
            .into()
    }
}

#[cfg(feature = "schema")]
impl utoipa::ToSchema for MuteUntil {
    fn name() -> std::borrow::Cow<'static, str> {
        "NotifyMuteUntil".into()
    }
}

impl MuteUntil {
    pub fn active(self, now_ms: f64) -> bool {
        match self {
            Self::Forever => true,
            Self::At(end) => end.is_finite() && end > now_ms,
        }
    }
}

/// One account's override for a place. Field names match the version 1 client setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(default, rename_all = "camelCase")]
#[cfg_attr(feature = "schema", schema(as = NotifyRule))]
pub struct Rule {
    /// Local alert level. Omit to inherit the containing place or its default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    /// Time at which alerts and the unread dot resume, or forever.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_until: Option<MuteUntil>,
    /// Silence group mentions addressed to everyone or currently present members.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub suppress_everyone: bool,
    /// Silence mentions addressed through a role.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub suppress_roles: bool,
}

impl Rule {
    pub fn allows_group(self, kind: GroupKind) -> bool {
        match kind {
            GroupKind::Everyone | GroupKind::Here => !self.suppress_everyone,
            GroupKind::Role => !self.suppress_roles,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Server,
    Direct,
}

impl Place {
    pub fn level(self, own: Option<Level>, parent: Option<Level>) -> Level {
        own.or(parent).unwrap_or(match self {
            Self::Server => Level::Mentions,
            Self::Direct => Level::All,
        })
    }

    pub fn resolve(self, own: Rule, parent: Rule, now_ms: f64) -> Resolved {
        Resolved {
            level: self.level(own.level, parent.level),
            muted: [own.mute_until, parent.mute_until]
                .into_iter()
                .flatten()
                .any(|until| until.active(now_ms)),
        }
    }
}

/// An ordinary message requires "All messages"; an addressed ping or incoming call also
/// qualifies under "Only @mentions". A group ping must first pass the account's group rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arrival {
    Message,
    Ping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thread {
    Main,
    Followed,
    Unfollowed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub level: Level,
    pub muted: bool,
}

impl Resolved {
    /// Muting silences alerts and hides the unread dot. Pings can still badge a muted place.
    pub fn ping_badge(self) -> bool {
        self.level != Level::Nothing
    }

    pub fn unread_dot(self) -> bool {
        !self.muted
    }

    pub fn alerts(self, arrival: Arrival, watched: bool, thread: Thread) -> bool {
        if self.muted || watched {
            return false;
        }
        match arrival {
            Arrival::Ping => self.ping_badge(),
            Arrival::Message => self.level == Level::All && thread != Thread::Unfollowed,
        }
    }
}

/// Whether the recipient's local minute is inside a daily quiet period. Both native and
/// browser callers convert an instant to the user's chosen time zone before calling.
pub fn quiet_minute(start: u16, end: u16, minute: u16) -> bool {
    if start == end || start >= 1440 || end >= 1440 || minute >= 1440 {
        return false;
    }
    if start < end {
        (start..end).contains(&minute)
    } else {
        minute >= start || minute < end
    }
}

#[cfg(test)]
mod tests;
