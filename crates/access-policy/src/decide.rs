//! Account-level checks. Call after resolving the resource through the
//! ordinary access gate, in the membership or message transaction.

use crate::catalog::{Creation, Direct, Joining, Limit, Remote, Scope, Switch, Visibility};
use crate::resolve::{Effective, Servers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Reason {
    OffSite { control: &'static str },
    OffAccount { control: &'static str },
    Limit { control: &'static str, value: u32 },
    Capacity { control: &'static str },
}

/// The public answer contains a reason only when it is safe to explain
/// the caller's own control. Other accounts and hidden servers stay opaque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Hidden,
    NotAccepting,
    InvalidCredentials,
    Banned,
    Denied(Reason),
}

impl Refusal {
    pub fn reason(self) -> Option<Reason> {
        match self {
            Self::Denied(r) => Some(r),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinCause {
    Name,
    Invite,
    Password,
    Code,
    Widget,
    Default,
    Profile,
    Registration,
    Sso,
    Admin,
    Owner,
}

impl JoinCause {
    pub fn managed(self) -> bool {
        matches!(
            self,
            Self::Default | Self::Profile | Self::Registration | Self::Sso | Self::Admin
        )
    }
}

#[derive(Clone, Copy)]
pub struct Join<'a> {
    pub server: &'a str,
    pub cause: JoinCause,
    pub banned: bool,
    pub memberships: u32,
    pub members: u32,
    pub server_max: u32,
}

/// Binds a successful policy decision to exactly this user, target and cause.
/// Server access, proof of an invite, and the write lock remain with the caller.
#[must_use]
pub struct Membership<'a> {
    uid: i64,
    server: &'a str,
    cause: JoinCause,
}

impl<'a> Membership<'a> {
    pub fn into_parts(self) -> (i64, &'a str, JoinCause) {
        (self.uid, self.server, self.cause)
    }
}

#[derive(Clone, Copy, Default)]
pub struct Relationship {
    pub friends: bool,
    pub shared_server: bool,
}

#[derive(Clone, Copy)]
pub enum Action {
    OpenDm(Relationship),
    WriteDm,
    RequestFriend,
    AnswerFriend,
    Letter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboundLetter {
    Deliver,
    AcceptAndDrop,
}

#[derive(Clone, Copy)]
pub enum List {
    AutoJoin,
    Listed,
}

pub struct Page<'a> {
    pub items: Vec<&'a str>,
    pub count: usize,
    pub more: bool,
}

pub struct Apply {
    pub join: Vec<String>,
    pub leave: Vec<String>,
    pub held: bool,
}

impl Effective {
    fn off(&self, control: &'static str) -> Refusal {
        Refusal::Denied(if self.origin(control).is_some_and(|o| o.off_site) {
            Reason::OffSite { control }
        } else {
            Reason::OffAccount { control }
        })
    }

    pub fn require(&self, feature: Switch) -> Result<(), Refusal> {
        match feature {
            Switch::P2pBackup | Switch::P2pAttachments => self.require(Switch::P2p)?,
            Switch::LetterFiles => self.require(Switch::Letters)?,
            Switch::PluginRepos
            | Switch::PluginFullAccess
            | Switch::PluginSignals
            | Switch::PluginSync => {
                self.require(Switch::Plugins)?;
            }
            _ => {}
        }
        if self.enabled(feature) {
            Ok(())
        } else {
            Err(self.off(feature.spec().key))
        }
    }

    pub fn password_login(&self) -> Result<(), Refusal> {
        self.enabled(Switch::PasswordLogin)
            .then_some(())
            .ok_or(Refusal::InvalidCredentials)
    }

    pub fn visibility(&self, personal: Visibility) -> Visibility {
        personal.max(self.visibility)
    }

    pub fn inbound_letter(&self, listed_host: bool, has_files: bool) -> InboundLetter {
        let accepts = self.remote == Remote::Open || (self.remote == Remote::Listed && listed_host);
        if accepts
            && self.enabled(Switch::Letters)
            && (!has_files || self.enabled(Switch::LetterFiles))
        {
            InboundLetter::Deliver
        } else {
            InboundLetter::AcceptAndDrop
        }
    }

    pub fn listed(&self, key: &str) -> bool {
        self.scope == Scope::Any || self.listed.contains(key)
    }

    pub fn can_read(&self, key: &str, member: bool) -> bool {
        !self.missing && (member || self.listed(key))
    }

    pub fn search_result(&self, key: &str, member: bool) -> Result<bool, Refusal> {
        self.require(Switch::ServerSearch)?;
        Ok(self.can_read(key, member))
    }

    pub fn leave(&self, key: &str) -> Result<(), Refusal> {
        if self.auto.contains(key) {
            self.require(Switch::Leave)?;
        }
        Ok(())
    }

    fn membership_room(&self, memberships: u32) -> Result<(), Refusal> {
        let value = self.limit(Limit::Memberships);
        if value != 0 && memberships >= value {
            return Err(Refusal::Denied(Reason::Limit {
                control: "servers_per_account",
                value,
            }));
        }
        Ok(())
    }

    pub fn create(&self, allowed_creator: bool, memberships: u32) -> Result<(), Refusal> {
        if self.creation == Creation::Nobody
            || (self.creation == Creation::Some && !allowed_creator)
        {
            return Err(self.off("server_creation"));
        }
        self.membership_room(memberships)
    }

    pub fn join<'a>(&self, target: Join<'a>) -> Result<Membership<'a>, Refusal> {
        if target.banned {
            return Err(Refusal::Banned);
        }
        if self.missing || (target.cause != JoinCause::Owner && !self.listed(target.server)) {
            return Err(Refusal::Hidden);
        }
        if !target.cause.managed() && target.cause != JoinCause::Owner {
            let by_name = matches!(target.cause, JoinCause::Name | JoinCause::Widget);
            if self.joining == Joining::Nobody || (self.joining == Joining::Invites && by_name) {
                return Err(self.off("server_joining"));
            }
        }
        self.membership_room(target.memberships)?;
        if target.server_max != 0 && target.members >= target.server_max {
            return Err(Refusal::Denied(Reason::Capacity {
                control: "server_members_max",
            }));
        }
        Ok(Membership {
            uid: self.uid,
            server: target.server,
            cause: target.cause,
        })
    }

    fn allows_pair(&self, pair: Relationship) -> bool {
        match self.direct {
            Direct::Everyone => true,
            Direct::Servers => pair.shared_server,
            Direct::Friends => pair.friends,
            Direct::Nobody => false,
        }
    }

    pub fn between(&self, other: &Effective, action: Action) -> Result<(), Refusal> {
        let switch = match action {
            Action::OpenDm(_) | Action::WriteDm if self.uid == other.uid => return Ok(()),
            Action::OpenDm(pair) => {
                if !self.allows_pair(pair) {
                    return Err(self.off("dm_creation"));
                }
                return other.allows_pair(pair).then_some(()).ok_or(Refusal::Hidden);
            }
            Action::WriteDm => Switch::DmWrites,
            Action::RequestFriend => Switch::FriendRequests,
            Action::AnswerFriend => return Ok(()),
            Action::Letter => Switch::Letters,
        };
        self.require(switch)?;
        other
            .enabled(switch)
            .then_some(())
            .ok_or(Refusal::NotAccepting)
    }

    /// A listed private server cannot be counted or used as a cursor before
    /// membership. The closure returns (member, public) for resolved keys.
    pub fn page(
        &self,
        which: List,
        after: Option<&str>,
        mut resolve: impl FnMut(&str) -> Option<(bool, bool)>,
    ) -> Page<'_> {
        let list = match which {
            List::Listed => &self.listed,
            List::AutoJoin => &self.auto,
        };
        let mut page = Page {
            items: vec![],
            count: 0,
            more: false,
        };
        for key in list {
            let Some((member, public)) = resolve(key) else {
                continue;
            };
            if !member && !(self.scope == Scope::Any && public) {
                continue;
            }
            page.count += 1;
            if after.is_some_and(|a| key.as_str() <= a) {
                continue;
            }
            if page.items.len() < 50 {
                page.items.push(key);
            } else {
                page.more = true;
            }
        }
        page
    }

    /// Desired changes only. Each insert runs join() with current counts
    /// under the write lock. Unknown or malformed rows hold all removals.
    pub fn changes(
        &self,
        memberships: &Servers,
        banned: &Servers,
        created: &Servers,
        keep_current: bool,
    ) -> Apply {
        let join = self
            .auto
            .difference(memberships)
            .filter(|key| !banned.contains(*key) && self.listed(key))
            .cloned()
            .collect();
        let mut leave = Vec::new();
        if !keep_current && self.scope == Scope::Listed {
            leave.extend(
                memberships
                    .difference(&self.listed)
                    .filter(|s| !created.contains(*s))
                    .cloned(),
            );
        }
        let held = !leave.is_empty() && !self.warnings().is_empty();
        if held {
            leave.clear();
        }
        Apply { join, leave, held }
    }
}

pub const CHUNK: usize = 200;

pub struct Step<'a> {
    pub server: &'a str,
    pub accounts: &'a [i64],
    pub next: Option<i64>,
}

/// Resume after the last committed stable id. The cursor advances only once
/// every target server has processed this same bounded slice.
pub fn bulk_steps<'a>(
    accounts: &'a [i64],
    servers: &'a BTreeSet<String>,
    after: i64,
) -> Option<Vec<Step<'a>>> {
    if after < 0
        || accounts.iter().any(|&n| n <= 0)
        || accounts.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return None;
    }
    let start = accounts.partition_point(|uid| *uid <= after);
    let end = start.saturating_add(CHUNK).min(accounts.len());
    let slice = &accounts[start..end];
    if slice.is_empty() {
        return Some(Vec::new());
    }
    let next = (end < accounts.len()).then(|| slice[slice.len() - 1]);
    Some(
        servers
            .iter()
            .map(|key| Step {
                server: key,
                accounts: slice,
                next,
            })
            .collect(),
    )
}
