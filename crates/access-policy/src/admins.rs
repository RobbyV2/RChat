//! Site administration is checked on the primary inside the write lock.
//! No account preference grants administration. Administrative changes and
//! ordinary policy changes have separate minimum rules.

use crate::catalog::{Registration, Switch};
use crate::resolve::Effective;
use rchat_identity::protections::{Account, met_by_account};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatedBy {
    Register,
    RegisterCode,
    Jit,
    Scim,
    AdminCreate,
    CliCreate,
    ConsoleAdminCode,
}

pub fn grants_admin(mode: Registration, path: CreatedBy, accounts_before: u64) -> bool {
    match path {
        CreatedBy::ConsoleAdminCode => matches!(mode, Registration::Open | Registration::Codes),
        CreatedBy::AdminCreate => false,
        CreatedBy::CliCreate => accounts_before == 0,
        _ => mode == Registration::Open && accounts_before == 0,
    }
}

pub struct Principal<'a> {
    pub account: &'a Account,
    pub policy: &'a Effective,
    pub suspended: bool,
    pub purging: bool,
    pub has_password: bool,
    pub sso_link: bool,
    pub file_locked: bool,
}

impl Principal<'_> {
    pub fn usable(&self) -> bool {
        let a = self.account;
        self.policy.uid == a.uid
            && self.policy.admin
            && a.is_site_admin
            && !self.policy.missing
            && !self.suspended
            && !self.purging
            && a.temp.is_none()
            && (self.sso_link || (self.has_password && self.policy.enabled(Switch::PasswordLogin)))
            && self
                .policy
                .required_protections()
                .iter()
                .all(|key| met_by_account(*key, a))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Grant,
    Revoke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Hidden,
    FileLocked,
    Reauthenticate,
    LastUsable,
    ConfirmLast,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Minimum {
    One,
    AllowNone,
}

/// Take the before and proposed snapshots inside the same transaction. A
/// switch or profile change cannot strand the last working administrator,
/// even when an explicit self-revocation would be allowed.
pub fn policy_change(before: &[Principal<'_>], after: &[Principal<'_>]) -> Result<(), Refused> {
    if before.iter().any(Principal::usable) && !after.iter().any(Principal::usable) {
        return Err(Refused::LastUsable);
    }
    Ok(())
}

pub struct Locked<'a> {
    pub primary: &'a [Principal<'a>],
    pub minimum: Minimum,
    pub exclusive: bool,
}

pub struct Authorized {
    actor: i64,
    target: i64,
    change: Change,
}

impl Authorized {
    pub fn into_parts(self) -> (i64, i64, Change) {
        (self.actor, self.target, self.change)
    }
}

impl Locked<'_> {
    /// `verify` must perform purpose-bound reauthentication of this actor
    /// for the target uid. Session freshness alone is insufficient.
    pub fn authorize(
        &self,
        actor: i64,
        target: i64,
        change: Change,
        confirm_last: bool,
        verify: impl FnOnce(i64, i64) -> bool,
    ) -> Result<Authorized, Refused> {
        let lookup = |uid| self.primary.iter().find(|p| p.account.uid == uid);
        let caller = lookup(actor).ok_or(Refused::Hidden)?;
        if !caller.account.is_site_admin
            || caller.suspended
            || caller.purging
            || caller.account.temp.is_some()
        {
            return Err(Refused::Hidden);
        }
        if !verify(actor, target) {
            return Err(Refused::Reauthenticate);
        }
        let account = lookup(target).ok_or(Refused::Hidden)?;
        if account.file_locked || (self.exclusive && change == Change::Grant) {
            return Err(Refused::FileLocked);
        }
        if change == Change::Grant && (account.suspended || account.purging) {
            return Err(Refused::Hidden);
        }
        if change == Change::Revoke
            && account.account.is_site_admin
            && !self
                .primary
                .iter()
                .any(|p| p.account.uid != target && p.usable())
        {
            if self.minimum == Minimum::One {
                return Err(Refused::LastUsable);
            }
            if !confirm_last {
                return Err(Refused::ConfirmLast);
            }
        }
        Ok(Authorized {
            actor,
            target,
            change,
        })
    }
}
