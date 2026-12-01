//! Account notification rules shared by the hosted server and clients. Callers supply the
//! recipient's preferences, an already-visible event and the time in Unix milliseconds.

mod kinds;
pub use kinds::{GroupKind, PingKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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
#[serde(default, rename_all = "camelCase")]
pub struct Rule {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<Level>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mute_until: Option<MuteUntil>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub suppress_everyone: bool,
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

#[cfg(test)]
mod tests;
