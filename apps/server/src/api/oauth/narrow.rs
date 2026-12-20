//! Checks for a target that can only be classified after ordinary access resolves it.
//! Only these constructors turn a grant's permissions into authority for that target.

use super::principal::Principal;
use super::scope_map::Use;
use crate::api::ApiError;
use crate::api::access::{MsgScope, ResolvedMessage};
use crate::db::User;

pub(crate) struct OwnWrite<'a>(&'a ResolvedMessage);
pub(crate) struct Moderate<'a>(&'a ResolvedMessage);

pub(crate) enum Removal<'a> {
    Own(OwnWrite<'a>),
    Other(Moderate<'a>),
}

impl<'a> Removal<'a> {
    pub(crate) fn message(self) -> &'a ResolvedMessage {
        match self {
            Self::Own(OwnWrite(message)) | Self::Other(Moderate(message)) => message,
        }
    }
}

impl<'a> OwnWrite<'a> {
    pub(crate) fn message(self) -> &'a ResolvedMessage {
        self.0
    }
}

pub(crate) fn place(dm: bool, encrypted: bool) -> Use {
    match (dm, encrypted) {
        (true, true) => Use::EncryptedDm,
        (false, true) => Use::EncryptedChannel,
        (true, false) => Use::Dm,
        (false, false) => Use::Channel,
    }
}

impl Principal {
    pub(crate) fn picks(&self, server: &str) -> bool {
        self.grant()
            .and_then(|grant| grant.servers.as_ref())
            .is_none_or(|picks| picks.contains(server))
    }

    pub(crate) fn has_scope(&self, scope: &str) -> bool {
        self.grant()
            .is_none_or(|grant| grant.scopes.contains(scope))
    }

    pub(crate) async fn reads_encrypted(
        &self,
        db: &crate::db::Db,
        scope: &MsgScope,
    ) -> sqlx::Result<bool> {
        let Some(grant) = self.grant() else {
            return Ok(true);
        };
        let Some(access) = &grant.encryption else {
            return Ok(false);
        };
        let body: Option<(String, i64)> =
            sqlx::query_as("SELECT group_id, epoch FROM e2ee_bodies WHERE message_id=$1")
                .bind(scope.id())
                .fetch_optional(db)
                .await?;
        Ok(body.is_some_and(|(gid, epoch)| access.reads(&gid, epoch, scope.dm_id())))
    }

    pub(crate) async fn media(&self, db: &crate::db::Db, scope: &MsgScope) -> sqlx::Result<bool> {
        if self.grant().is_none() {
            return Ok(true);
        }
        if scope.channel_id().is_none() && scope.dm_id().is_none() {
            return Ok(false);
        }
        Ok(self
            .require(
                "download_media",
                place(scope.dm_id().is_some(), scope.e2ee()),
            )
            .is_ok()
            && (!scope.e2ee() || self.reads_encrypted(db, scope).await?))
    }

    pub(crate) fn at_message(&self, id: &str, message: &ResolvedMessage) -> Result<(), ApiError> {
        self.require(id, place(message.scope().dm_id().is_some(), false))
    }
}

impl User {
    /// Removing one's own reaction depends on the reactor, even on a post by
    /// someone else. Other removals use the stored message author.
    pub(crate) fn removal<'a>(
        &self,
        id: &str,
        message: &'a ResolvedMessage,
    ) -> Result<Removal<'a>, ApiError> {
        let own = id == "remove_reaction" || message.scope().author() == self.username;
        let usage = match (own, message.scope().dm_id().is_some()) {
            (true, false) => Use::OwnChannel,
            (true, true) => Use::OwnDm,
            (false, false) => Use::OtherChannel,
            (false, true) => Use::OtherDm,
        };
        self.principal.require(id, usage)?;
        Ok(if own {
            Removal::Own(OwnWrite(message))
        } else {
            Removal::Other(Moderate(message))
        })
    }

    pub(crate) fn edit_target<'a>(
        &self,
        message: &'a ResolvedMessage,
        encrypted: bool,
    ) -> Result<OwnWrite<'a>, ApiError> {
        let own = message.scope().author() == self.username;
        let usage = match (own, message.scope().dm_id().is_some(), encrypted) {
            (true, false, false) => Use::OwnChannel,
            (true, true, false) => Use::OwnDm,
            (true, false, true) => Use::EncryptedOwnChannel,
            (true, true, true) => Use::EncryptedOwnDm,
            (false, false, _) => Use::OtherChannel,
            (false, true, _) => Use::OtherDm,
        };
        self.principal.require("edit_message", usage)?;
        Ok(OwnWrite(message))
    }
}

/// Add a server constraint before sorting, limiting, grouping or choosing the
/// first available proof. An explicitly empty pick list matches no rows.
#[derive(Clone, Copy, Default)]
pub(crate) struct Picks<'a>(Option<&'a std::collections::BTreeSet<String>>);

impl<'a> Picks<'a> {
    pub(crate) fn for_user(user: Option<&'a User>) -> Self {
        Self(
            user.and_then(|u| u.principal.grant())
                .and_then(|g| g.servers.as_ref()),
        )
    }

    pub(crate) fn condition(self, column: &'static str, first: usize) -> Option<String> {
        self.0.map(|picks| match picks.len() {
            0 => "1 = 0".to_string(),
            count => format!("{column} IN ({})", crate::api::placeholders(first, count)),
        })
    }

    pub(crate) fn and(self, column: &'static str, first: usize) -> String {
        self.condition(column, first)
            .map(|sql| format!(" AND {sql}"))
            .unwrap_or_default()
    }

    pub(crate) fn names(self) -> impl Iterator<Item = &'a str> {
        self.0.into_iter().flatten().map(String::as_str)
    }
}
