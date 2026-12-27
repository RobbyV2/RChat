use crate::api::SettingsExt as _;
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

/// An authenticated manager. Reads and costly preparation use the initial
/// decision. Writes reopen that decision under the server lock.
pub(crate) struct ServerManager {
    access: ServerAccess,
    actor: Actor,
}

impl ServerManager {
    pub(crate) async fn open(
        db: &Db,
        name: &str,
        user: &crate::db::User,
    ) -> Result<Self, ApiError> {
        let access = super::resolve_server(db, name, Some(user), &super::Proof::none()).await?;
        let actor = access.grant::<ManageServer>(db).await?.actor;
        Ok(Self { access, actor })
    }

    pub(crate) fn access(&self) -> &ServerAccess {
        &self.access
    }

    pub(crate) fn grant(&self) -> Granted<'_, ManageServer> {
        Granted {
            access: &self.access,
            actor: self.actor.clone(),
            _bit: PhantomData,
        }
    }

    pub(crate) async fn edit_uploads(&self, db: &Db) -> Result<ServerEdit<'_>, ApiError> {
        self.grant().locked(db, true).await
    }
}

/// A permission rechecked after taking the server lock. The decision owns
/// that write transaction and expires with it.
pub(crate) struct LockedGrant<'a, B: Bit> {
    access: &'a ServerAccess,
    actor: Actor,
    viewer: &'a crate::db::User,
    bits: i64,
    own: Option<i64>,
    display: String,
    settings: crate::api::Settings,
    tx: sqlx::Transaction<'static, sqlx::Any>,
    _bit: PhantomData<fn() -> B>,
}

pub(crate) type ServerEdit<'a> = LockedGrant<'a, ManageServer>;

impl<'a, B: Bit> Granted<'a, B> {
    pub(crate) async fn editing(&self, db: &Db) -> Result<LockedGrant<'a, B>, ApiError> {
        self.locked(db, false).await
    }

    async fn locked(&self, db: &Db, lock_uploads: bool) -> Result<LockedGrant<'a, B>, ApiError> {
        let access = self.access;
        let viewer = access.viewer().ok_or_else(super::denied)?;
        let settings = crate::api::Settings::cached(db).await;
        let mut tx = crate::db::begin_write(db).await?;
        if lock_uploads {
            crate::api::upload_expiry::lock_kept(&mut tx, self.server()).await?;
        }
        crate::db::lock_server(&mut tx, self.server()).await?;
        let row = sqlx::query(
            "SELECT m.gate, s.display_name FROM servers s
             LEFT JOIN members m ON m.server = s.name AND m.username = $1
             WHERE s.name = $2 AND COALESCE(s.password_hash, '') <> '!purging'",
        )
        .bind(&viewer.username)
        .bind(self.server())
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(super::denied)?;
        match row.try_get::<Option<i64>, _>(0)? {
            Some(gate) => super::Joined::applied(gate, &settings).check()?,
            None if access.is_member() => return Err(super::denied()),
            None => {}
        }
        let (bits, member) = access.role_authority_in(&mut tx, B::PERM).await?;
        let own = (viewer.staff().is_some() && access.via() != super::Via::Staff).then_some(member);
        let bypassed = own.is_some_and(|mask| mask & B::PERM as i64 == 0);
        Ok(LockedGrant {
            access,
            actor: self.actor.clone().staff_if(bypassed),
            display: row.try_get(1)?,
            viewer,
            bits,
            own,
            settings,
            tx,
            _bit: PhantomData,
        })
    }
}

impl<'a> Granted<'a, ManageServer> {
    pub(crate) async fn edit_settings(
        &self,
        db: &Db,
        new_key: &str,
    ) -> Result<ServerEdit<'a>, ApiError> {
        self.locked(db, self.server() != new_key).await
    }
}

impl Granted<'_, DeleteServer> {
    /// Hide the server and queue its purge before releasing the lock that
    /// protects the member's permission. Only a committed removal can notify.
    pub(crate) async fn remove_server(
        &self,
        db: &Db,
        at: i64,
    ) -> Result<crate::api::admin::RemovedServer, ApiError> {
        use crate::api::policy::Builtin;
        let mut edit = self.editing(db).await?;
        let name = edit.server();
        if name == crate::db::BUILTIN_SERVER {
            let value = crate::db::instance::setting(edit.conn(), crate::db::BUILTIN_STATE).await?;
            if Builtin::from_stored(value.as_deref()) == Builtin::Kept {
                return Err(ApiError::forced("The rchat server is protected"));
            }
        }
        let removed = crate::api::admin::remove_server_in(&mut edit.tx, name, at)
            .await?
            .ok_or_else(super::denied)?;
        edit.commit().await?;
        Ok(removed)
    }
}

impl<'a, B: Bit> LockedGrant<'a, B> {
    pub(crate) fn server(&self) -> &'a str {
        self.access.name()
    }

    pub(crate) fn actor(&self) -> &Actor {
        &self.actor
    }

    pub(crate) fn display(&self) -> &str {
        &self.display
    }

    pub(crate) fn conn(&mut self) -> &mut sqlx::AnyConnection {
        &mut self.tx
    }

    pub(crate) async fn require_grant(&mut self, perms: i64) -> Result<(), ApiError> {
        let server = if self.access.needs_server_bits(perms) {
            let name = self.server();
            let everyone = super::rules::server_everyone(&mut *self.tx, name).await?;
            let standing = super::rules::standing_in(
                &mut self.tx,
                name,
                Some(self.viewer),
                super::VISITOR_CAPS,
                &self.settings,
            )
            .await?;
            rchat_perms::eval::server_bits(&standing.who, everyone, &HOSTED)
        } else {
            0
        };
        self.access.check_grant(self.bits, server, perms)
    }

    /// A server card can only link channels the editor sees without instance
    /// powers. A single channel edit may separately prove a staff confirmation.
    pub(crate) async fn plain_channel_rights(&mut self) -> Result<super::ChannelRights, ApiError> {
        let plain = self.viewer.staff().map(|_| self.viewer.plain());
        let viewer = plain.as_ref().unwrap_or(self.viewer);
        self.access
            .channel_rights_in(&mut self.tx, &self.settings, Some(viewer))
            .await
    }

    /// Keep the channel-opening decision, including staff confirmation, and
    /// check its membership and visibility again at the point of use.
    pub(crate) async fn channel(&mut self, channel: &ResolvedChannel) -> Result<(), ApiError> {
        if channel.server().name() != self.server()
            || channel.server().viewer().map(|u| &u.username) != Some(&self.viewer.username)
        {
            return Err(super::not_found());
        }
        let sql = match self.tx.backend_name() {
            "PostgreSQL" => {
                "SELECT CASE WHEN subkind = 'forum' THEN 'forum' ELSE kind END FROM channels WHERE id = $1 AND server = $2 FOR UPDATE"
            }
            _ => {
                "SELECT CASE WHEN subkind = 'forum' THEN 'forum' ELSE kind END FROM channels WHERE id = $1 AND server = $2"
            }
        };
        let kind = sqlx::query_scalar::<_, String>(sql)
            .bind(channel.id())
            .bind(self.server())
            .fetch_optional(self.conn())
            .await?
            .ok_or_else(super::not_found)?;
        if kind != channel.kind().as_str() {
            return Err(super::not_found());
        }
        let rights = self.plain_channel_rights().await?;
        if !rights.shows(channel.id()) {
            if !channel.staff_view() || self.viewer.staff().is_none() {
                return Err(super::not_found());
            }
            if crate::api::staff_audit::open_until_on(
                &mut *self.tx,
                &self.viewer.username,
                self.access.name(),
                channel.id(),
            )
            .await?
            .is_none()
            {
                return Err(crate::api::staff_audit::confirm_first(channel.id()));
            }
            self.actor = self.actor.clone().staff_if(true);
        }
        Ok(())
    }

    pub(crate) async fn commit(self) -> sqlx::Result<()> {
        self.tx.commit().await
    }
}

/// Bulk removal additionally needs Kick on the same server and transaction.
pub(crate) struct RemoveMembers<'edit, 'a>(&'edit mut ServerEdit<'a>);

impl<'a> ServerEdit<'a> {
    pub(crate) async fn readable_by_name(
        &mut self,
        reading: super::Reading,
    ) -> Result<bool, ApiError> {
        let sql = format!(
            "SELECT 1 FROM servers s WHERE s.name = $1 AND {}",
            reading.readable_sql()
        );
        Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(self.server())
            .fetch_optional(self.conn())
            .await?
            .is_some())
    }

    pub(crate) async fn record(
        &mut self,
        action: crate::api::audit::Action,
        details: crate::api::audit::Details,
    ) -> Result<(), ApiError> {
        use crate::api::audit;
        let entry = audit::Entry::new(self.server(), self.actor(), action)
            .target(audit::Target::server(self.display()))
            .details(details);
        audit::record(self.conn(), entry).await?;
        Ok(())
    }

    pub(crate) fn removal(&mut self) -> Result<RemoveMembers<'_, 'a>, ApiError> {
        if self.bits & Perm::Kick as i64 == 0 {
            return Err(ApiError::perm("Missing permission", Perm::Kick.name()));
        }
        Ok(RemoveMembers(self))
    }
}

impl<'edit, 'a> RemoveMembers<'edit, 'a> {
    pub(crate) fn server(&self) -> &'a str {
        self.0.server()
    }

    pub(crate) fn viewer(&self) -> &'a crate::db::User {
        self.0.viewer
    }

    pub(crate) fn masks(&self) -> (i64, Option<i64>) {
        (self.0.bits, self.0.own)
    }

    pub(crate) fn into_conn(self) -> &'edit mut sqlx::AnyConnection {
        self.0.conn()
    }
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

/// A host-list edit already holds the server lock. All ranks and permissions
/// must be read in that transaction, including on a single-connection pool.
impl LockedGrant<'_, BanMembers> {
    pub(crate) async fn moderate(&mut self, target: &str) -> Result<Acting<BanMembers>, ApiError> {
        let server = self.server();
        let guard = super::ranks::guard_in(&mut *self.tx, server).await?;
        let member = super::ranks::rank_in(&mut self.tx, server, &self.viewer.username).await?;
        let me = hier::Actor {
            rank: if self.viewer.staff().is_some() {
                Rank::of(Tier::Staff)
            } else {
                member
            },
            bits: self.bits as rchat_perms::Mask,
        };
        let them = hier::Actor {
            rank: super::ranks::rank_in(&mut self.tx, server, target).await?,
            bits: self
                .access
                .member_perms_in(&mut self.tx, target)
                .await?
                .unwrap_or(0) as rchat_perms::Mask,
        };
        let need = Perm::BanMembers as rchat_perms::Mask;
        if !hier::may_moderate(&me, &them, need, guard) {
            return Err(ApiError::perm("You can't moderate this member", "rank"));
        }
        let bypassed = self.own.is_some_and(|bits| {
            let plain = hier::Actor {
                rank: member,
                bits: bits as rchat_perms::Mask,
            };
            !hier::may_moderate(&plain, &them, need, guard)
        });
        Ok(Acting {
            server: server.to_owned(),
            target: target.to_owned(),
            actor: self.actor.clone().staff_if(bypassed),
            undo: None,
            _bit: PhantomData,
        })
    }

    pub(crate) async fn lifts_from(&mut self, banner: Option<&str>) -> Result<bool, ApiError> {
        let server = self.server();
        let Some(banner) = banner else {
            return Ok(true);
        };
        if self.viewer.staff().is_some() || super::ranks::guard_in(&mut *self.tx, server).await? {
            return Ok(true);
        }
        let me = super::ranks::rank_in(&mut self.tx, server, &self.viewer.username).await?;
        let mut other = super::ranks::rank_in(&mut self.tx, server, banner).await?;
        if other.tier == Tier::Outside
            && sqlx::query("SELECT 1 FROM users WHERE username=$1 AND is_site_admin<>0")
                .bind(banner)
                .fetch_optional(&mut *self.tx)
                .await?
                .is_some()
        {
            other = Rank::of(Tier::Staff);
        }
        Ok(super::lifts_ban(false, &me, Some(&other)))
    }

    pub(crate) async fn lift(&mut self, target: &str) -> Result<Lifted, ApiError> {
        let banner = sqlx::query_scalar::<_, Option<String>>(
            "SELECT banned_by FROM server_bans WHERE server=$1 AND username=$2",
        )
        .bind(self.server())
        .bind(target)
        .fetch_optional(&mut *self.tx)
        .await?
        .flatten();
        if !self.lifts_from(banner.as_deref()).await? {
            return Err(ApiError::perm("You can't lift this ban", "rank"));
        }
        Ok(Lifted {
            server: self.server().to_owned(),
            target: target.to_owned(),
            banner,
            actor: self.actor.clone(),
        })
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
