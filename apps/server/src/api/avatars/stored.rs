//! The files of a stored picture as its row keeps them: plain, or each one a record sealed
//! under the `content` data key that `seal_key` of the row names, bound to its column and the
//! picture id. A picture of a server (a server profile's or the server's own) is stored the way
//! its server stores content, an account's the way the site requires. Every read and write of
//! the file columns goes through here.

use sqlx::{AnyConnection, Row};

use super::PictureUse;
use crate::api::ApiError;
use crate::api::seal::{self, Source};
use crate::crypt::copies::{self, PICTURES};
use crate::db::Db;
use crate::db::pictures;
use crate::infrastructure::stores::{Choice, Policy};

pub(crate) use crate::db::pictures::Files;

/// A picture's row: its files as stored, and the data key they are sealed under.
pub(crate) struct Kept {
    files: Files,
    key: Option<i64>,
}

fn source(server: Option<&str>) -> Source<'_> {
    match server {
        Some(name) => Source::Server(name),
        None => Source::Site,
    }
}

fn sealed(sealer: &copies::Sealer, id: &str, plain: &Files) -> Files {
    std::array::from_fn(|at| {
        plain[at]
            .as_ref()
            .map(|file| sealer.seal(PICTURES[at], id, file))
    })
}

/// Stores the new picture `id` of `owner` with the files `plain`, sealed when its place is.
pub(super) async fn insert(
    db: &Db,
    conn: &mut AnyConnection,
    id: &str,
    owner: &str,
    (place, choice): (PictureUse<'_>, Choice),
    mime: &str,
    plain: Files,
) -> Result<(), ApiError> {
    use rchat_placement::{Class, Level};
    let (server, class) = match place {
        PictureUse::Account => (None, Class::AccountPicture),
        PictureUse::Member(server) => (Some(server), Class::MemberPicture),
        PictureUse::Server(server) => (Some(server), Class::ServerPicture),
    };
    let sealer = seal::copy_sealer_of(&crate::db::ring(db), conn, source(server)).await?;
    let level = if sealer.is_some() {
        Level::Sealed
    } else {
        Level::Plain
    };
    // The source image already passed the avatar upload cap. These are the
    // re-encoded variants. Refuse the entire picture if any variant is off.
    let policy = Policy::load(conn, server, u64::MAX).await?;
    for (index, bytes) in plain.iter().enumerate() {
        if let Some(bytes) = bytes {
            let class = if class == Class::AccountPicture && index >= rchat_avatar::SIZES.len() {
                Class::AccountAnimation
            } else {
                class
            };
            policy.placement(class, level, bytes.len(), choice)?;
        }
    }
    let (files, key) = match &sealer {
        Some(sealer) => (sealed(sealer, id, &plain), Some(i64::from(sealer.key_id()))),
        None => (plain, None),
    };
    pictures::add_avatar(
        conn,
        &pictures::NewAvatar {
            id,
            owner,
            server,
            mime,
            at: crate::db::now(),
            key,
        },
        files,
    )
    .await?;
    Ok(())
}

/// The file `at` (an index of `PICTURES`) of the picture `id` and the picture's content type.
/// `None` when there is no such picture or file, or its record does not open.
pub(crate) async fn file(
    db: &Db,
    id: &str,
    at: usize,
) -> Result<Option<(String, Vec<u8>)>, ApiError> {
    let column = PICTURES[at].column;
    let row = pictures::avatar_file(db, id, column).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mime: String = row.try_get(0)?;
    let Some(stored) = row.try_get::<Option<Vec<u8>>, _>(1)? else {
        return Ok(None);
    };
    let plain = match row.try_get::<Option<i64>, _>(2)? {
        None => Some(stored),
        Some(_) => copies::Opener::of(db, [stored.as_slice()])
            .await?
            .open(PICTURES[at], id, &stored)
            .map(|plain| plain.to_vec()),
    };
    Ok(plain.map(|plain| (mime, plain)))
}

/// The row of the picture `id`.
pub(crate) async fn kept(db: &Db, id: &str) -> Result<Option<Kept>, ApiError> {
    let row = pictures::avatar_files(db, id).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut files = Files::default();
    for (at, file) in files.iter_mut().enumerate() {
        *file = row.try_get(at)?;
    }
    Ok(Some(Kept {
        files,
        key: row.try_get(5)?,
    }))
}

impl Kept {
    /// The data key the files are sealed under; `None` for plain files.
    pub(crate) fn key(&self) -> Option<u32> {
        self.key.and_then(|key| u32::try_from(key).ok())
    }

    /// The files in plain. `None` when a record does not open.
    pub(crate) async fn plain(&self, db: &Db, id: &str) -> Result<Option<Files>, ApiError> {
        if self.key.is_none() {
            return Ok(Some(self.files.clone()));
        }
        let records = self.files.iter().flatten().map(Vec::as_slice);
        let opener = copies::Opener::of(db, records).await?;
        let mut plain = Files::default();
        for (at, record) in self.files.iter().enumerate() {
            let Some(record) = record else {
                continue;
            };
            let Some(opened) = opener.open(PICTURES[at], id, record) else {
                return Ok(None);
            };
            plain[at] = Some(opened.to_vec());
        }
        Ok(Some(plain))
    }

    /// Writes `plain` over the files of the picture `id`, sealed by `sealer` or plain without
    /// one, unless the row changed since it was read.
    pub(crate) async fn rewrite(
        &self,
        conn: &mut AnyConnection,
        id: &str,
        plain: &Files,
        sealer: Option<&copies::Sealer>,
    ) -> Result<(), ApiError> {
        let (files, key) = match sealer {
            Some(sealer) => (sealed(sealer, id, plain), Some(i64::from(sealer.key_id()))),
            None => (plain.clone(), None),
        };
        pictures::rewrite_avatar(conn, id, files, key, self.key).await?;
        Ok(())
    }
}

/// Seals the plain picture `id` when the place it belongs to is stored encrypted now.
pub(crate) async fn seal_plain(db: &Db, id: &str, server: Option<&str>) -> Result<(), ApiError> {
    let Some(row) = kept(db, id).await?.filter(|row| row.key.is_none()) else {
        return Ok(());
    };
    let mut tx = crate::db::begin_write(db).await?;
    let Some(sealer) = seal::copy_sealer_of(&crate::db::ring(db), &mut tx, source(server)).await?
    else {
        return Ok(());
    };
    row.rewrite(&mut tx, id, &row.files, Some(&sealer)).await?;
    tx.commit().await?;
    Ok(())
}

const ACCOUNT_BATCH: i64 = 20;

/// Seals a bounded batch of account pictures when the site requires encryption. The pending
/// index loses each row as soon as it is sealed, so the next run picks up where this one ended.
pub(crate) async fn seal_accounts(db: &Db) -> Result<(), ApiError> {
    let ids = pictures::plain_account_avatars(db, ACCOUNT_BATCH).await?;
    for id in ids {
        seal_plain(db, &id, None).await?;
    }
    Ok(())
}

/// Stores the sealed picture `id` plain again; one that does not open stays.
pub(crate) async fn unseal(db: &Db, id: &str) -> Result<(), ApiError> {
    let Some(row) = kept(db, id).await?.filter(|row| row.key.is_some()) else {
        return Ok(());
    };
    let Some(plain) = row.plain(db, id).await? else {
        return Ok(());
    };
    let mut conn = db.acquire().await?;
    row.rewrite(&mut conn, id, &plain, None).await
}
