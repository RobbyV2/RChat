use std::sync::Arc;

use rchat_settings::features::ServerProfiles;
use sqlx::{Any, AnyConnection, Row, Transaction};

use crate::api::ApiError;
use crate::api::access::ProfileRight;
use crate::api::access::grants::{ManageProfiles, Moderated};
use crate::api::access::not_found;
use crate::api::access::switches::On;
use crate::api::audit::{self, Details, Entry, Target};
use crate::api::profiles::{LOCKED_FOR_GOOD, MemberLook, ProfileField};
use crate::api::seal;
use crate::crypt::copies::{self, SERVER_BIOS, server_bio_binding};
use crate::crypt::ring::Ring;
use crate::db::{AvatarKind, Db};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stored {
    pub(crate) look: MemberLook,
    pub(crate) bio: Option<String>,
    pub(crate) banner_color: Option<String>,
    pub(crate) locked_until: Option<i64>,
}

impl Stored {
    pub(crate) fn locked(&self, at: i64) -> Option<i64> {
        self.locked_until.filter(|until| *until > at)
    }

    pub(crate) fn without(mut self, field: ProfileField) -> Stored {
        match field {
            ProfileField::Name => self.look.name = None,
            ProfileField::Bio => self.bio = None,
            ProfileField::Avatar => {
                self.look.avatar_kind = None;
                self.look.avatar_color = None;
                self.look.avatar_image = None;
            }
            ProfileField::Banner => self.banner_color = None,
        }
        self
    }

    fn is_empty(&self) -> bool {
        let Stored {
            look:
                MemberLook {
                    name,
                    avatar_kind,
                    avatar_color: _,
                    avatar_image,
                },
            bio,
            banner_color,
            locked_until,
        } = self;
        name.is_none()
            && avatar_kind.is_none()
            && avatar_image.is_none()
            && bio.is_none()
            && banner_color.is_none()
            && locked_until.is_none()
    }
}

fn locked_error(until: i64) -> ApiError {
    ApiError::locked_by(
        "A moderator locked your server profile",
        "profile",
        Some(until),
    )
}

/// `before` as its member may change it now: refused while a lock runs, and without a lock
/// that ended.
pub(crate) fn unlocked(before: &Stored, at: i64) -> Result<Stored, ApiError> {
    match before.locked(at) {
        Some(until) => Err(locked_error(until)),
        None => Ok(Stored {
            locked_until: None,
            ..before.clone()
        }),
    }
}

pub(crate) const COLUMNS: &str =
    "name, bio, avatar_kind, avatar_color, banner_color, locked_until, avatar_image, bio_sealed";

/// The look in a row of `COLUMNS` that starts at `at`.
pub(crate) fn look_row(r: &sqlx::any::AnyRow, at: usize) -> sqlx::Result<MemberLook> {
    let avatar_kind = r
        .try_get::<Option<String>, _>(at + 2)?
        .map(|k| crate::db::avatar_kind(&k))
        .transpose()?;
    Ok(MemberLook {
        name: r.try_get(at)?,
        avatar_kind,
        avatar_color: match avatar_kind {
            Some(_) => r.try_get(at + 3)?,
            None => None,
        },
        avatar_image: r.try_get(at + 6)?,
    })
}

/// The stored profile in a row of `COLUMNS`: its description is the sealed record opened,
/// else the plain column. A record that does not open reads as no description.
fn stored_row(
    r: &sqlx::any::AnyRow,
    server: &str,
    username: &str,
    opener: &copies::Opener,
) -> sqlx::Result<Stored> {
    let record: Option<Vec<u8>> = r.try_get(7)?;
    Ok(Stored {
        look: look_row(r, 0)?,
        bio: copies::text_or(
            opener,
            SERVER_BIOS,
            &server_bio_binding(server, username),
            record.as_deref(),
            r.try_get(1)?,
        ),
        banner_color: r.try_get(4)?,
        locked_until: r.try_get(5)?,
    })
}

fn stored_sql() -> String {
    format!("SELECT {COLUMNS} FROM member_profiles WHERE server = $1 AND username = $2")
}

pub(crate) async fn stored(db: &Db, server: &str, username: &str) -> Result<Stored, ApiError> {
    let ring = crate::db::ring(db);
    stored_on(ring, &mut *db.acquire().await?, server, username).await
}

/// `stored` on the connection of a transaction.
pub(crate) async fn stored_on(
    ring: Arc<Ring>,
    conn: &mut sqlx::AnyConnection,
    server: &str,
    username: &str,
) -> Result<Stored, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(stored_sql()))
        .bind(server)
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match row {
        Some(r) => {
            let record: Option<Vec<u8>> = r.try_get(7)?;
            let opener = copies::Opener::on(ring, conn, record.as_deref()).await?;
            stored_row(&r, server, username, &opener)?
        }
        None => Stored::default(),
    })
}

/// A profile write holds its membership lock until the write and audit commit together.
struct Locked<'a> {
    tx: Transaction<'static, Any>,
    ring: Arc<Ring>,
    server: &'a str,
    username: &'a str,
}

impl<'a> Locked<'a> {
    async fn own(db: &Db, right: &'a ProfileRight) -> Result<Option<(Self, Stored)>, ApiError> {
        Self::open(db, right.server(), right.username()).await
    }

    async fn moderated(
        db: &Db,
        right: &'a Moderated<'_, ManageProfiles>,
    ) -> Result<Option<(Self, Stored)>, ApiError> {
        Self::open(db, right.server(), right.target()).await
    }

    async fn open(
        db: &Db,
        server: &'a str,
        username: &'a str,
    ) -> Result<Option<(Self, Stored)>, ApiError> {
        let ring = crate::db::ring(db);
        let mut tx = crate::db::begin_write(db).await?;
        // A first sharing offer takes the same server lock before snapshotting
        // profiles. No hosted-only edit may slip past that snapshot.
        crate::db::lock_server(&mut tx, server).await?;
        crate::fed::rooms::require_mutable(&mut tx, server).await?;
        let sql = match tx.backend_name() {
            "PostgreSQL" => crate::api::access::stored::LOCK_MEMBER,
            _ => crate::api::access::stored::MEMBER,
        };
        let member = sqlx::query(sql)
            .bind(server)
            .bind(username)
            .fetch_optional(&mut *tx)
            .await?;
        if member.is_none() {
            return Ok(None);
        }
        let profile = stored_on(ring.clone(), &mut tx, server, username).await?;
        Ok(Some((
            Self {
                tx,
                ring,
                server,
                username,
            },
            profile,
        )))
    }

    async fn audit(&mut self, entry: audit::Entry) -> sqlx::Result<()> {
        audit::record(&mut self.tx, entry).await
    }

    async fn commit(self) -> sqlx::Result<()> {
        self.tx.commit().await
    }

    async fn store(
        &mut self,
        profiles: &On<'_, ServerProfiles>,
        profile: &Stored,
        at: i64,
    ) -> Result<(), ApiError> {
        write_on(
            &self.ring,
            &mut self.tx,
            self.server,
            self.username,
            profiles,
            profile,
            at,
        )
        .await
    }
}

/// The hosted writer and the verified room projection use the same storage
/// and sealing rules. The caller holds the server and membership locks.
pub(crate) async fn write_on(
    ring: &Ring,
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    _profiles: &On<'_, ServerProfiles>,
    profile: &Stored,
    at: i64,
) -> Result<(), ApiError> {
    if profile.is_empty() {
        sqlx::query("DELETE FROM member_profiles WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(username)
            .execute(conn)
            .await?;
        return Ok(());
    }
    let Stored {
        look:
            MemberLook {
                name,
                avatar_kind,
                avatar_color,
                avatar_image,
            },
        bio,
        banner_color,
        locked_until,
    } = profile;
    let sealer = match bio {
        Some(_) => seal::copy_sealer_of(ring, conn, seal::Source::Server(server)).await?,
        None => None,
    };
    let (plain, record) = match (bio, &sealer) {
        (Some(text), Some(sealer)) => (
            None,
            Some(sealer.seal(
                SERVER_BIOS,
                &server_bio_binding(server, username),
                text.as_bytes(),
            )),
        ),
        (text, _) => (text.as_deref(), None),
    };
    sqlx::query(
        "INSERT INTO member_profiles(server, username, name, bio, avatar_kind, avatar_color, banner_color, locked_until, updated_at, avatar_image, bio_sealed) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11) ON CONFLICT(server, username) DO UPDATE SET name = excluded.name, bio = excluded.bio, avatar_kind = excluded.avatar_kind, avatar_color = excluded.avatar_color, banner_color = excluded.banner_color, locked_until = excluded.locked_until, updated_at = excluded.updated_at, avatar_image = excluded.avatar_image, bio_sealed = excluded.bio_sealed",
    )
    .bind(server)
    .bind(username)
    .bind(name.as_deref())
    .bind(plain)
    .bind(avatar_kind.map(AvatarKind::as_str))
    .bind(avatar_color.as_deref())
    .bind(banner_color.as_deref())
    .bind(*locked_until)
    .bind(at)
    .bind(avatar_image.as_deref())
    .bind(record)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(crate) async fn edit(
    db: &Db,
    right: &ProfileRight,
    profiles: &On<'_, ServerProfiles>,
    clock: &crate::clock::Clock,
    change: impl FnOnce(Stored) -> Stored,
) -> Result<(Stored, Option<bool>), ApiError> {
    let Some((mut tx, before)) = Locked::own(db, right).await? else {
        return Err(ApiError::perm("Not a member", "member"));
    };
    let at = clock.unix();
    let mut next = change(unlocked(&before, at)?);
    next.locked_until = None;
    if before == next {
        return Ok((next, None));
    }
    tx.store(profiles, &next, at).await?;
    if before.look.name != next.look.name {
        tx.audit(
            Entry::new(
                right.server(),
                &right.actor(),
                audit::Action::MemberProfileName,
            )
            .target(Target::user(right.username()))
            .details(
                Details::new()
                    .set("old", before.look.name.clone())
                    .set("new", next.look.name.clone()),
            ),
        )
        .await?;
    }
    tx.commit().await?;
    let bio = before.bio != next.bio || before.banner_color != next.banner_color;
    Ok((next, Some(bio)))
}

pub(crate) async fn reset(
    db: &Db,
    right: &Moderated<'_, ManageProfiles>,
    profiles: &On<'_, ServerProfiles>,
    fields: &[ProfileField],
    lock_secs: Option<i64>,
    reason: Option<String>,
    t: i64,
) -> Result<Option<bool>, ApiError> {
    let (key, target, actor) = (right.server(), right.target(), right.actor());
    let Some((mut tx, before)) = Locked::moderated(db, right).await? else {
        return Err(not_found());
    };
    let mut next = fields.iter().fold(before.clone(), |p, f| p.without(*f));
    next.locked_until = match lock_secs {
        Some(-1) => Some(LOCKED_FOR_GOOD),
        Some(secs) => Some(t + secs),
        None => before.locked(t),
    };
    let reset: Vec<&str> = ProfileField::ALL
        .into_iter()
        .filter(|f| fields.contains(f))
        .map(ProfileField::as_str)
        .collect();
    tx.store(profiles, &next, t).await?;
    let details = Details::new().set("fields", reset).set(
        "old_name",
        before
            .look
            .name
            .clone()
            .filter(|_| fields.contains(&ProfileField::Name)),
    );
    let details = match lock_secs {
        Some(_) => details.set("lock_until", next.locked_until),
        None => details,
    };
    tx.audit(
        Entry::new(key, actor, audit::Action::MemberProfileReset)
            .target(Target::user(target))
            .details(details.set("reason", reason)),
    )
    .await?;
    tx.commit().await?;
    Ok((before != next)
        .then_some(before.bio != next.bio || before.banner_color != next.banner_color))
}

pub(crate) async fn unlock(
    db: &Db,
    right: &Moderated<'_, ManageProfiles>,
    profiles: &On<'_, ServerProfiles>,
    t: i64,
) -> Result<bool, ApiError> {
    let (key, target, actor) = (right.server(), right.target(), right.actor());
    let Some((mut tx, before)) = Locked::moderated(db, right).await? else {
        return Err(not_found());
    };
    let next = Stored {
        locked_until: None,
        ..before.clone()
    };
    if before != next {
        tx.store(profiles, &next, t).await?;
    }
    let lifted = before.locked(t);
    if let Some(until) = lifted {
        tx.audit(
            Entry::new(key, actor, audit::Action::MemberProfileUnlock)
                .target(Target::user(target))
                .details(Details::new().change("lock_until", until, None::<i64>)),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(lifted.is_some())
}

/// Discards a departed member's profile after the membership has been removed.
pub(crate) async fn forget_departed(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM member_profiles WHERE server = $1 AND username = $2 AND NOT EXISTS (SELECT 1 FROM members WHERE server = $1 AND username = $2)")
        .bind(server).bind(username).execute(conn).await?;
    Ok(())
}
