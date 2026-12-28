//! Remote accounts are qualified by the authenticated caller. No account type
//! here carries a local session, a guest grant or site privileges.

mod documents;
pub mod relay;
pub mod stream;

use std::collections::BTreeSet;

use crate::call::Origin;
use crate::limits::relay as max;
use crate::pb::{self, JoinRequest, Person, join_request::How};
use crate::policy::{Incoming, Mode};

pub const JOIN: &str = "/rchat.fed.v1.ServersService/Join";
pub const LEAVE: &str = "/rchat.fed.v1.ServersService/Leave";
pub const CALL: &str = "/rchat.fed.v1.ServersService/Call";
pub const PUSH: &str = "/rchat.fed.v1.ServerEventsService/Push";
pub const NOTICE: &str = "/rchat.fed.v1.ServerEventsService/Notice";
pub const REALTIME: &str = "/rchat.fed.v1.ServersService/Realtime";

pub struct RemoteCaller {
    host: Origin,
    username: String,
}

impl RemoteCaller {
    pub fn host(&self) -> &Origin {
        &self.host
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn qualified(&self) -> String {
        format!("{}@{}", self.username, self.host.authority())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Hidden,
    Malformed(pb::Malformed),
    Unrecognized,
    Closed,
    ListsOnly,
    HostBanned,
    Banned,
    NameTaken,
    MemberCap,
    Encrypted,
    Unavailable,
}

impl Refusal {
    pub fn kind(self) -> &'static str {
        match self {
            Self::Hidden => "not_found",
            Self::Malformed(_) => "malformed",
            Self::Unrecognized => "unimplemented",
            Self::Closed => "server_closed",
            Self::ListsOnly => "server_lists_only",
            Self::HostBanned => "host_banned",
            Self::Banned => "banned",
            Self::NameTaken => "name_taken_here",
            Self::MemberCap => "remote_member_cap",
            Self::Encrypted => "encrypted",
            Self::Unavailable => "busy",
        }
    }
}

#[derive(Default)]
pub struct Membership {
    pub mode: Mode,
    pub allow: BTreeSet<Origin>,
    pub banned: BTreeSet<Origin>,
    pub remote_cap: Option<u32>,
    pub end_to_end: bool,
}

/// Read under the same write lock that will insert or renew the membership.
pub struct JoinFacts<'a> {
    pub server: &'a str,
    pub qualified: &'a str,
    pub rules: &'a Membership,
    pub site_cap: u32,
    pub remote_members: u32,
    pub status: Status,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    New,
    Member,
    MemberBanned,
    LocalName,
}

/// The hosted access gate checks this just as for a member joining locally.
pub enum Credential<'a> {
    Open,
    Code(&'a str),
    Password(&'a [u8]),
}

// Discard the protobuf presence bit once an explicit open join is confirmed.
// No later gate has to interpret a false or unknown choice.
enum JoinMethod {
    Open,
    Code(String),
    Password(Vec<u8>),
}

pub struct Join {
    server: String,
    caller: RemoteCaller,
    person: Person,
    how: JoinMethod,
}

impl Join {
    pub fn read(incoming: Incoming<'_>) -> Result<Self, Refusal> {
        let (host, body) = incoming.take(JOIN).ok_or(Refusal::Hidden)?;
        let JoinRequest {
            server,
            username,
            person,
            how,
            document: _,
        } = pb::decode_ranged(body, max::BODY).map_err(Refusal::Malformed)?;
        let how = match how {
            Some(How::Open(true)) => JoinMethod::Open,
            Some(How::Code(code)) if !code.is_empty() => JoinMethod::Code(code),
            Some(How::Password(password)) if !password.is_empty() => JoinMethod::Password(password),
            // A newer oneof member is not an open join.
            None => return Err(Refusal::Unrecognized),
            _ => return Err(Refusal::Hidden),
        };
        Ok(Self {
            server,
            caller: RemoteCaller { host, username },
            person: person.ok_or(Refusal::Hidden)?,
            how,
        })
    }

    pub fn caller(&self) -> &RemoteCaller {
        &self.caller
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    /// Return no server-specific reason until the hosted gate permits discovery.
    /// The credential never reaches the value used for insertion.
    pub fn admit(
        self,
        facts: JoinFacts<'_>,
        gate: impl FnOnce(&RemoteCaller, &str, Credential<'_>) -> bool,
    ) -> Result<AdmittedMember, Refusal> {
        let credential = match &self.how {
            JoinMethod::Open => Credential::Open,
            JoinMethod::Code(code) => Credential::Code(code),
            JoinMethod::Password(password) => Credential::Password(password),
        };
        if self.server != facts.server
            || self.caller.qualified() != facts.qualified
            || !gate(&self.caller, &self.server, credential)
        {
            return Err(Refusal::Hidden);
        }
        facts.rules.check(
            self.caller.host(),
            facts.site_cap,
            facts.remote_members,
            facts.status,
        )?;
        Ok(AdmittedMember {
            server: self.server,
            caller: self.caller,
            person: self.person,
        })
    }
}

impl Membership {
    /// Apply the same holder rules to a join or an existing membership. The
    /// caller passes the authenticated issuer after checking hosted access.
    pub fn check(
        &self,
        host: &Origin,
        site_cap: u32,
        remote_members: u32,
        status: Status,
    ) -> Result<(), Refusal> {
        if self.banned.len() > 1000 || self.allow.len() > 200 || site_cap > 10_000_000 {
            return Err(Refusal::Unavailable);
        }
        if self.end_to_end {
            return Err(Refusal::Encrypted);
        }
        if self.banned.contains(host) {
            return Err(Refusal::HostBanned);
        }
        match self.mode {
            Mode::Off => return Err(Refusal::Closed),
            Mode::Listed if !self.allow.contains(host) => {
                return Err(Refusal::ListsOnly);
            }
            Mode::Listed | Mode::Any => {}
        }
        let cap = self.remote_cap.unwrap_or(site_cap).min(site_cap);
        match status {
            Status::MemberBanned => return Err(Refusal::Banned),
            Status::LocalName => return Err(Refusal::NameTaken),
            Status::New if remote_members >= cap => return Err(Refusal::MemberCap),
            Status::New | Status::Member => {}
        }
        Ok(())
    }
}

pub struct AdmittedMember {
    server: String,
    caller: RemoteCaller,
    person: Person,
}

impl AdmittedMember {
    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn caller(&self) -> &RemoteCaller {
        &self.caller
    }

    pub fn person(&self) -> &Person {
        &self.person
    }
}

/// One member adding a second socket does not increase the host's budget.
pub fn calls_per_minute(base: u32, per_member: u32, ceiling: u32, members: usize) -> u32 {
    let members = u32::try_from(members).unwrap_or(u32::MAX);
    base.saturating_add(per_member.saturating_mul(members))
        .min(ceiling)
}
