use std::marker::PhantomData;

use rchat_perms::hier::{self, Rank, Tier};
use rchat_perms::invites::{Kind, may_create, may_revoke};
use rchat_perms::rules::HOSTED;
use sqlx::Row;

use super::perms::Perm;
use super::{ResolvedChannel, ServerAccess};
use crate::api::ApiError;
use crate::api::audit::Actor;
use crate::automations::marks::{self, Undo};
use crate::db::Db;

mod sealed {
    pub trait Sealed {}
}

/// A server permission as a type, so a write can say which grant it needs.
pub trait Bit: sealed::Sealed {
    const PERM: Perm;
}

macro_rules! bits {
    ($($name:ident),* $(,)?) => {
        $(
            pub enum $name {}
            impl sealed::Sealed for $name {}
            impl Bit for $name {
                const PERM: Perm = Perm::$name;
            }
        )*
    };
}

bits!(
    ManageChannels,
    DeleteMessages,
    Kick,
    DeleteServer,
    ManageAdmins,
    MentionEveryone,
    ViewAuditLog,
    TimeoutMembers,
    ManageWebhooks,
    ManageReports,
    ManageServer,
    ManageInvites,
    ManageRoles,
    AssignRoles,
    ManageProfiles,
    PinMessages,
    BypassSlowmode,
    BanMembers,
    CreateInvites,
    ManageAutomations,
);

/// The decision that the viewer holds `B` in a server now, with who the audit log names for it.
/// Only `ServerAccess::grant` makes one.
pub struct Granted<'a, B: Bit> {
    access: &'a ServerAccess,
    actor: Actor,
    _bit: PhantomData<fn() -> B>,
}

/// The decision that the viewer may use `B` on the member `target`: a grant, and a rank above
/// them. Only `Granted::moderate` makes one.
pub struct Moderated<'a, B: Bit> {
    granted: &'a Granted<'a, B>,
    target: String,
    actor: Actor,
}

/// The decision that `actor` uses `B` on the member `target` of `server` now: a member's grant
/// and rank (`Moderated::acting`), or an automation's run within its owner's rights
/// (`Acting::automated`, from `automations::exec::Allowed`).
pub struct Acting<B: Bit> {
    server: String,
    target: String,
    actor: Actor,
    /// The undo of an automation's timed change, whose marker the change places.
    undo: Option<Undo>,
    _bit: PhantomData<fn() -> B>,
}

impl<B: Bit> Acting<B> {
    /// What an automation's run was allowed to do.
    pub fn automated(allowed: &crate::automations::exec::Allowed<B>) -> Acting<B> {
        Acting {
            server: allowed.server().to_string(),
            target: allowed.target().to_string(),
            actor: Actor::automation(allowed.acts()),
            undo: None,
            _bit: PhantomData,
        }
    }

    /// What an automation's run was allowed to do for a time, until `undo` takes it back.
    pub fn timed(allowed: &crate::automations::exec::Allowed<B>, undo: Undo) -> Acting<B> {
        Acting {
            undo: Some(undo),
            ..Acting::automated(allowed)
        }
    }

    /// The change of the object `key` this decision makes, on its transaction: the marker of a
    /// timed change's undo is placed, any other change removes the marker.
    pub async fn mark(&self, conn: &mut sqlx::AnyConnection, key: &str) -> sqlx::Result<()> {
        marks::touch(conn, key, self.undo.as_ref()).await
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }
}

/// The decision that `actor` uses `B` on the server `access` opened, on no member: a member's
/// grant (`Granted::managing`), or an automation's run within its owner's rights
/// (`Managing::automated`, from `automations::exec::Placed`).
pub struct Managing<'a, B: Bit> {
    access: &'a ServerAccess,
    actor: Actor,
    /// The undo of an automation's timed change, whose marker the change places.
    undo: Option<Undo>,
    _bit: PhantomData<fn() -> B>,
}

/// A channel together with the decision to manage it in its own server.
pub(crate) struct ManagedChannel<'a> {
    channel: &'a ResolvedChannel,
    manage: Managing<'a, ManageChannels>,
}

impl ResolvedChannel {
    pub(crate) async fn manage(&self, db: &Db) -> Result<ManagedChannel<'_>, ApiError> {
        let grant = self.server().grant::<ManageChannels>(db).await?;
        Ok(ManagedChannel {
            channel: self,
            manage: grant.managing(),
        })
    }

    pub(crate) fn manage_for(
        &self,
        placed: &crate::automations::exec::Placed<ManageChannels>,
        undo: Option<Undo>,
    ) -> Option<ManagedChannel<'_>> {
        let manage = match undo {
            Some(undo) => Managing::timed(self.server(), placed, undo),
            None => Managing::automated(self.server(), placed),
        }?;
        Some(ManagedChannel {
            channel: self,
            manage,
        })
    }
}

impl<'a> ManagedChannel<'a> {
    pub(crate) fn channel(&self) -> &'a ResolvedChannel {
        self.channel
    }
    pub(crate) fn actor(&self) -> &Actor {
        self.manage.actor()
    }
    pub(crate) async fn mark(&self, conn: &mut sqlx::AnyConnection, key: &str) -> sqlx::Result<()> {
        self.manage.mark(conn, key).await
    }
}

/// The bits that pause and resume a server's joins: Manage invites by hand, Kick for an
/// automation.
pub trait PausesJoins: Bit {}

impl PausesJoins for ManageInvites {}
impl PausesJoins for Kick {}

impl<'a, B: Bit> Managing<'a, B> {
    /// What an automation's run was allowed to do, in the server its owner opened as `access`:
    /// `None` for another server.
    pub fn automated(
        access: &'a ServerAccess,
        placed: &crate::automations::exec::Placed<B>,
    ) -> Option<Managing<'a, B>> {
        (access.name() == placed.server()).then(|| Managing {
            access,
            actor: Actor::automation(placed.acts()),
            undo: None,
            _bit: PhantomData,
        })
    }

    /// What an automation's run was allowed to do for a time, until `undo` takes it back.
    pub fn timed(
        access: &'a ServerAccess,
        placed: &crate::automations::exec::Placed<B>,
        undo: Undo,
    ) -> Option<Managing<'a, B>> {
        Managing::automated(access, placed).map(|m| Managing {
            undo: Some(undo),
            ..m
        })
    }

    /// The change of the object `key` this decision makes, on its transaction: the marker of a
    /// timed change's undo is placed, any other change removes the marker.
    pub async fn mark(&self, conn: &mut sqlx::AnyConnection, key: &str) -> sqlx::Result<()> {
        marks::touch(conn, key, self.undo.as_ref()).await
    }

    pub fn access(&self) -> &'a ServerAccess {
        self.access
    }

    pub fn server(&self) -> &'a str {
        self.access.name()
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }
}

/// The decision that the ban of `target` that `banner` set is lifted: by a viewer with Ban and a
/// rank that lets them (`ServerAccess::lifts_from`, `Granted::lift`), or by the undo of the
/// softban that set it while its marker was its own (`Lifted::undone`).
pub struct Lifted {
    server: String,
    target: String,
    banner: Option<String>,
    actor: Actor,
}

/// The decision that the viewer may make invites here: of every kind with Manage invites, or
/// links of their own with Create invites, which @everyone may hold. Only
/// `ServerAccess::invite_right` makes one.
pub enum InviteRight<'a> {
    Manage(Granted<'a, ManageInvites>),
    Links(Granted<'a, CreateInvites>),
}

impl InviteRight<'_> {
    pub fn actor(&self) -> &Actor {
        match self {
            InviteRight::Manage(g) => g.actor(),
            InviteRight::Links(g) => g.actor(),
        }
    }

    /// Whether the viewer makes and sees only links of their own.
    pub fn own_only(&self) -> bool {
        matches!(self, InviteRight::Links(_))
    }
}

impl ServerAccess {
    /// Making invites of `kind` here (`rchat_perms::invites::may_create`).
    pub async fn invite_right(&self, db: &Db, kind: Kind) -> Result<InviteRight<'_>, ApiError> {
        match self.grant::<ManageInvites>(db).await {
            Ok(granted) => return Ok(InviteRight::Manage(granted)),
            Err(e) if kind == Kind::Password || !self.is_member() => return Err(e),
            Err(_) => {}
        }
        match may_create(self.acting_server_bits(db).await?, kind, &HOSTED) {
            true => Ok(InviteRight::Links(Granted {
                access: self,
                actor: self.audit_actor(db, Perm::CreateInvites).await?,
                _bit: PhantomData,
            })),
            false => Err(ApiError::perm("Missing permission", "CreateInvites")),
        }
    }
}

/// The decision that the viewer may revoke an invite: their own, or another member's with Manage
/// invites and a rank above the one who made it (`rchat_perms::invites::may_revoke`). Only
/// `ServerAccess::revoke_right` makes one.
pub struct RevokeRight {
    actor: Actor,
}

impl RevokeRight {
    pub fn actor(&self) -> &Actor {
        &self.actor
    }
}

impl ServerAccess {
    /// Revoking an invite `issuer` made (`None`: nobody named, as for staff).
    pub async fn revoke_right(
        &self,
        db: &Db,
        issuer: Option<&str>,
    ) -> Result<RevokeRight, ApiError> {
        let me = self.user.as_ref().map(|u| u.username.as_str());
        if issuer.is_some() && issuer == me {
            let right = self.invite_right(db, Kind::Link).await?;
            return Ok(RevokeRight {
                actor: right.actor().clone(),
            });
        }
        let granted = self.grant::<ManageInvites>(db).await?;
        let made_by = match issuer {
            Some(name) => self.member_actor(db, name).await?,
            None => hier::Actor {
                rank: Rank::of(Tier::Outside),
                bits: 0,
            },
        };
        match may_revoke(
            &self.actor(db).await?,
            &made_by,
            false,
            self.order_guard(db).await?,
            &HOSTED,
        ) {
            true => Ok(RevokeRight {
                actor: granted.actor().clone(),
            }),
            false => Err(ApiError::perm("You can't revoke this invite", "rank")),
        }
    }
}

impl ServerAccess {
    /// Holding `B` here: the permission (a timeout takes it away) and the audit actor, who is
    /// the unnamed staff when only instance powers pass.
    pub async fn grant<B: Bit>(&self, db: &Db) -> Result<Granted<'_, B>, ApiError> {
        self.require_perm(db, B::PERM).await?;
        let actor = self.audit_actor(db, B::PERM).await?;
        Ok(Granted {
            access: self,
            actor,
            _bit: PhantomData,
        })
    }
}

impl<'a, B: Bit> Granted<'a, B> {
    pub fn access(&self) -> &'a ServerAccess {
        self.access
    }

    pub fn server(&self) -> &'a str {
        self.access.name()
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// The decision as the shared writes on the server itself take it.
    pub fn managing(&self) -> Managing<'a, B> {
        Managing {
            access: self.access,
            actor: self.actor.clone(),
            undo: None,
            _bit: PhantomData,
        }
    }

    /// Whether `username` (lowercase) is a member of the server, which a holder of `B` may know.
    pub async fn has_member(&self, db: &Db, username: &str) -> Result<bool, ApiError> {
        Ok(self.access.member_in(db, username).await?)
    }

    /// Using `B` on `target`, whom the viewer must rank above. Logged as staff when only
    /// instance powers rank above them.
    pub async fn moderate(&self, db: &Db, target: &str) -> Result<Moderated<'_, B>, ApiError> {
        self.access.require_moderate(db, target).await?;
        let bypassed = self
            .access
            .bypassed(|m| async move {
                m.require_perm(db, B::PERM).await?;
                m.require_moderate(db, target).await
            })
            .await;
        Ok(Moderated {
            granted: self,
            target: target.to_string(),
            actor: self.actor.clone().staff_if(bypassed),
        })
    }
}

impl<'a> Granted<'a, BanMembers> {
    /// Lifting the ban of `target`, as it stands now. The delete must still find the ban set by
    /// the same banner (`Lifted::banner`).
    pub async fn lift(&self, db: &Db, target: &str) -> Result<Lifted, ApiError> {
        let banner: Option<String> =
            sqlx::query("SELECT banned_by FROM server_bans WHERE server = $1 AND username = $2")
                .bind(self.server())
                .bind(target)
                .fetch_optional(db)
                .await?
                .map(|r| r.try_get::<Option<String>, _>(0))
                .transpose()?
                .flatten();
        match self.access.lifts_from(db, banner.as_deref()).await? {
            true => Ok(Lifted {
                server: self.server().to_string(),
                target: target.to_string(),
                banner,
                actor: self.actor.clone(),
            }),
            false => Err(ApiError::perm("You can't lift this ban", "rank")),
        }
    }
}

impl Lifted {
    /// The undo of a softban lifting the ban `banner` set on `target` in `server`, as `actor`.
    pub fn undone(
        _: &marks::Taken,
        server: &str,
        target: &str,
        banner: &str,
        actor: Actor,
    ) -> Lifted {
        Lifted {
            server: server.to_string(),
            target: target.to_string(),
            banner: Some(banner.to_string()),
            actor,
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    /// Who set the ban that was checked; empty for nobody named.
    pub fn banner(&self) -> &str {
        self.banner.as_deref().unwrap_or_default()
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }
}

impl<'a, B: Bit> Moderated<'a, B> {
    pub fn access(&self) -> &'a ServerAccess {
        self.granted.access
    }

    pub fn server(&self) -> &'a str {
        self.granted.server()
    }

    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn actor(&self) -> &Actor {
        &self.actor
    }

    /// The decision as the shared moderation writes take it.
    pub fn acting(&self) -> Acting<B> {
        Acting {
            server: self.server().to_string(),
            target: self.target.clone(),
            actor: self.actor.clone(),
            undo: None,
            _bit: PhantomData,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::access::{Proof, resolve_server};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};

    async fn exec(db: &Db, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(db)
            .await
            .expect(sql);
    }

    #[tokio::test]
    async fn grants_follow_the_bit_the_timeout_and_instance_powers() {
        let (state, path) = temp_state("grants").await;
        let db = &state.db;
        exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 0)").await;
        for name in ["alice", "bob", "carol", "dave", "root"] {
            crate::db::NewUser::plain(name).add(db).await;
        }
        add_member(db, "club", "alice", 1, 0, 0).await;
        for name in ["bob", "carol", "dave", "root"] {
            add_member(db, "club", name, 0, 0, 0).await;
        }
        exec(db, &format!("INSERT INTO roles(id, server, name, color, perms, position) VALUES(70, 'club', 'mods', '#ffffff', {}, 1)", Perm::Kick as i64)).await;
        exec(db, "INSERT INTO user_roles(server, username, role_id) VALUES('club', 'bob', 70), ('club', 'dave', 70)").await;
        exec(db, "INSERT INTO member_timeouts(server, username, until, set_by, created_at) VALUES('club', 'dave', 9999999999, 'alice', 0)").await;
        let kick = async |name: &str, admin: bool| {
            let user = mem_user(name, admin);
            let access = resolve_server(db, "club", Some(&user), &Proof::none())
                .await
                .expect("member");
            access
                .grant::<Kick>(db)
                .await
                .map(|g| g.actor().clone())
                .map_err(|e| e.1)
        };
        assert_eq!(
            kick("alice", false).await,
            Ok(crate::api::audit::Actor::test_user("alice"))
        );
        assert_eq!(
            kick("bob", false).await,
            Ok(crate::api::audit::Actor::test_user("bob"))
        );
        assert_eq!(kick("carol", false).await, Err("Missing permission".into()));
        assert_eq!(
            kick("dave", false).await,
            Err(crate::api::access::TIMED_OUT.into())
        );
        assert_eq!(
            kick("root", true).await,
            Ok(crate::api::audit::Actor::test_staff())
        );

        let alice = mem_user("alice", false);
        let access = resolve_server(db, "club", Some(&alice), &Proof::none())
            .await
            .expect("alice");
        let granted = access.grant::<Kick>(db).await.expect("alice kicks");
        let moderated = granted.moderate(db, "carol").await.expect("below alice");
        assert_eq!(
            (moderated.server(), moderated.target(), moderated.actor()),
            (
                "club",
                "carol",
                &crate::api::audit::Actor::test_user("alice")
            )
        );
        let bob = mem_user("bob", false);
        let access = resolve_server(db, "club", Some(&bob), &Proof::none())
            .await
            .expect("bob");
        let granted = access.grant::<Kick>(db).await.expect("bob kicks");
        assert!(granted.moderate(db, "alice").await.is_err(), "above bob");
        done(state, path).await;
    }
}
