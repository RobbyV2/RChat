use super::{
    Actor, AnyConnection, ApiError, App, AppLink, AppLinkOffer, AppState, Row, conflict, contract,
};
use crate::api::seal;

// Like direct grants, do not keep using the authority of a suspended, banned,
// timed-out or gated account. Both owners must still hold their installations.
macro_rules! active {
    ($select:literal, $filter:literal) => {
        concat!($select,
            " FROM servers s JOIN members m ON m.server=s.name JOIN users u ON u.username=m.username
              WHERE s.name=$1 AND u.uid>0
                AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
                AND COALESCE(s.password_hash,'') <> '!purging'
                AND NOT EXISTS (SELECT 1 FROM e2ee_spaces e WHERE e.server=s.name AND e.state='on')
                AND NOT EXISTS (SELECT 1 FROM member_timeouts t
                    WHERE t.server=m.server AND t.username=m.username AND t.until>$2)
                AND NOT EXISTS (SELECT 1 FROM server_bans b
                    WHERE b.server=m.server AND b.username=m.username
                      AND (b.expires_at IS NULL OR b.expires_at>$2)) ",
            $filter)
    };
}

// Match Joined::applied for member counts. Paused onboarding lifts pending
// and rules locks, but never a hold. Do not load usernames for public counts.
pub(super) async fn audience(
    conn: &mut AnyConnection,
    app: &App,
    now: i64,
    onboarding: bool,
    managers: bool,
) -> Result<Option<i64>, ApiError> {
    use crate::api::access::{perms::Perm, plain_member_perms_in};
    if !managers {
        return Ok(Some(
            sqlx::query_scalar(active!(
                "SELECT COUNT(*)",
                "AND (m.gate=0 OR ($3=0 AND m.gate IN (1,3)))"
            ))
            .bind(&app.server)
            .bind(now.div_euclid(1000))
            .bind(i64::from(onboarding))
            .fetch_one(conn)
            .await?,
        ));
    }
    let members: Vec<String> = sqlx::query_scalar(active!(
        "SELECT m.username",
        "AND (m.gate=0 OR ($3=0 AND m.gate IN (1,3))) LIMIT 501"
    ))
    .bind(&app.server)
    .bind(now.div_euclid(1000))
    .bind(i64::from(onboarding))
    .fetch_all(&mut *conn)
    .await?;
    if members.len() > 500 {
        return Ok(None);
    }
    let mut count = 0;
    for name in members {
        if plain_member_perms_in(conn, &app.server, &name).await? & Perm::ManageApps as i64 != 0 {
            count += 1;
        }
    }
    Ok(Some(count))
}

pub(super) async fn current_owner(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    now: i64,
) -> Result<bool, ApiError> {
    Ok(sqlx::query(active!(
        "SELECT u.uid",
        "AND m.gate=0 AND s.creator=u.username AND u.uid=$3"
    ))
    .bind(&app.server)
    .bind(now.div_euclid(1000))
    .bind(uid)
    .fetch_optional(conn)
    .await?
    .is_some())
}

pub(super) struct Offer {
    pub id: i64,
    pub name: String,
    pub peer: i64,
    paused: bool,
    owner: i64,
    revision: i64,
    peer_revision: i64,
    peer_offer: i64,
}

impl Offer {
    pub fn approved_here(&self, app: &App) -> bool {
        self.revision == app.revision && self.peer_offer > 0
    }

    fn approves(&self, app: &App, peer: &App, other: &Self) -> bool {
        self.revision == app.revision
            && self.peer_revision == peer.revision
            && self.peer_offer == other.id
    }

    pub fn pending(&self, app: &App) -> AppLink {
        AppLink {
            id: self.id,
            peer: self.peer,
            name: self.name.clone(),
            state: "offered".into(),
            revision: app.revision,
            ..Default::default()
        }
    }
}

pub(super) async fn offers(conn: &mut AnyConnection, app: i64) -> Result<Vec<Offer>, ApiError> {
    sqlx::query(
        "SELECT id,name,peer,owner_uid,paused,revision,peer_revision,peer_offer
         FROM app_link_offers WHERE app=$1 ORDER BY id",
    )
    .bind(app)
    .fetch_all(conn)
    .await?
    .into_iter()
    .map(|row| {
        Ok(Offer {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            peer: row.try_get("peer")?,
            owner: row.try_get("owner_uid")?,
            paused: row.try_get::<i64, _>("paused")? != 0,
            revision: row.try_get("revision")?,
            peer_revision: row.try_get("peer_revision")?,
            peer_offer: row.try_get("peer_offer")?,
        })
    })
    .collect()
}

pub(super) struct Pair {
    pub peer: App,
    pub link: AppLink,
}

impl Pair {
    pub fn active(&self) -> bool {
        self.link.state == "active"
    }
    pub fn label(&self) -> String {
        format!("{} on {}", self.link.title, self.link.server)
    }
}

// An offer contains a blind, local installation number. No FK, availability
// test, server name or notification to an unconsenting installation. Take the
// second lock only for a reciprocal offer. Never wait for the opposite lock
// order on Postgres. Retry the whole operation if that server is busy.
async fn lock_peer(
    conn: &mut AnyConnection,
    app: &App,
    offer: &Offer,
) -> Result<Option<String>, ApiError> {
    let home: Option<String> = sqlx::query_scalar(
        "SELECT a.server FROM app_link_offers o JOIN installed_apps a ON a.id=o.app
         WHERE o.app=$1 AND o.peer=$2 AND o.name=$3 AND a.server IS NOT NULL AND a.dm IS NULL",
    )
    .bind(offer.peer)
    .bind(app.id)
    .bind(&offer.name)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some(server) = &home
        && conn.backend_name() == "PostgreSQL"
        && server != &app.server
        && sqlx::query("SELECT 1 FROM servers WHERE name=$1 FOR NO KEY UPDATE SKIP LOCKED")
            .bind(server)
            .fetch_optional(conn)
            .await?
            .is_none()
    {
        return Err(conflict());
    }
    Ok(home)
}

pub(super) async fn pair(
    state: &AppState,
    conn: &mut AnyConnection,
    app: &App,
    offer: &Offer,
    now: i64,
) -> Result<Option<Pair>, ApiError> {
    let Some(home) = lock_peer(conn, app, offer).await? else {
        return Ok(None);
    };
    let Some(other) = offers(conn, offer.peer)
        .await?
        .into_iter()
        .find(|o| o.peer == app.id && o.name == offer.name)
    else {
        return Ok(None);
    };
    let sqlite = conn.backend_name() != "PostgreSQL";
    let floor = seal::copy_place(conn, sqlite, seal::Source::Server(&home)).await?;
    if floor.floor().is_some() || !current_owner(conn, app, offer.owner, now).await? {
        return Ok(None);
    }
    let neutral = Actor {
        now,
        ..Default::default()
    };
    let peer = match super::super::by_id(conn, offer.peer, &home, None, &neutral).await {
        Ok(peer) => peer,
        Err(error) if error.status() == axum::http::StatusCode::NOT_FOUND => return Ok(None),
        Err(error) => return Err(error),
    };
    if !current_owner(conn, &peer, other.owner, now).await? {
        return Ok(None);
    }
    super::super::placement::require_primary(state, conn, peer.id).await?;
    let mut link = offer.pending(app);
    link.generation = other.id;
    link.server = home;
    link.title = peer.definition["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    link.peer_revision = peer.revision;
    link.approved = offer.approves(app, &peer, &other);
    link.peer_approved = other.approves(&peer, app, offer);
    link.sends = contract::routes(app, &peer, &offer.name);
    link.receives = contract::routes(&peer, app, &offer.name);
    link.state = if link.sends.is_empty() && link.receives.is_empty() {
        "incompatible"
    } else if link.approved && link.peer_approved {
        "active"
    } else if offer.paused || other.paused || offer.revision > 0 || other.revision > 0 {
        "paused"
    } else {
        "review"
    }
    .into();
    Ok(Some(Pair { peer, link }))
}

pub(super) async fn offer(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    input: &AppLinkOffer,
) -> Result<(), ApiError> {
    if input.peer <= 0 || input.peer == app.id || contract::get(app, &input.name).is_none() {
        return Err(ApiError::invalid(
            "Choose a declared link and another local installation.",
            "name",
        ));
    }
    if sqlx::query("SELECT 1 FROM app_remote_offers WHERE app=$1 AND name=$2 AND closed=0")
        .bind(app.id)
        .bind(&input.name)
        .fetch_optional(&mut *conn)
        .await?
        .is_some()
        || offers(conn, app.id).await?.len() >= contract::MAX_LINKS
        || sqlx::query(
            "INSERT INTO app_link_offers(app,name,peer,owner_uid) VALUES($1,$2,$3,$4)
                ON CONFLICT(app,name) DO NOTHING",
        )
        .bind(app.id)
        .bind(&input.name)
        .bind(input.peer)
        .bind(uid)
        .execute(conn)
        .await?
        .rows_affected()
            != 1
    {
        return Err(ApiError::conflict(
            axum::http::StatusCode::CONFLICT,
            "End the existing offer first.",
        ));
    }
    Ok(())
}

pub(super) async fn approve(conn: &mut AnyConnection, pair: &Pair) -> Result<(), ApiError> {
    let link = &pair.link;
    if sqlx::query(
        "UPDATE app_link_offers SET revision=$1,peer_revision=$2,peer_offer=$3
         WHERE id=$4",
    )
    .bind(link.revision)
    .bind(link.peer_revision)
    .bind(link.generation)
    .bind(link.id)
    .execute(conn)
    .await?
    .rows_affected()
        != 1
    {
        return Err(conflict());
    }
    Ok(())
}

pub(super) async fn stop(
    conn: &mut AnyConnection,
    app: &App,
    offer: &Offer,
    end: bool,
) -> Result<(), ApiError> {
    // Only change our locked installation. A fresh identity invalidates
    // both approval snapshots, including stale clicks from the other side.
    // This remains possible when a peer is offline, sealed or removed.
    sqlx::query("DELETE FROM app_link_offers WHERE app=$1 AND id=$2")
        .bind(app.id)
        .bind(offer.id)
        .execute(&mut *conn)
        .await?;
    if !end {
        sqlx::query(
            "INSERT INTO app_link_offers(app,name,peer,owner_uid,paused) VALUES($1,$2,$3,$4,1)",
        )
        .bind(app.id)
        .bind(&offer.name)
        .bind(offer.peer)
        .bind(offer.owner)
        .execute(conn)
        .await?;
    }
    Ok(())
}

// A local observation only. No account ids or membership digest cross the
// boundary. A change of readers, even one preserving the count, invalidates
// the description from which a remote permit could be issued.
pub(super) async fn witness(
    conn: &mut AnyConnection,
    app: &App,
    settings: &super::Settings,
    info: &super::statements::Description,
    now: i64,
) -> Result<Option<String>, ApiError> {
    use crate::api::{
        SettingsExt as _,
        access::{perms::Perm, plain_member_perms_in},
        features::Feature,
    };
    if info.accepts.is_empty() {
        return Ok(Some("sender".into()));
    }
    let rows = sqlx::query(active!(
        "SELECT u.uid,m.username,s.roles_version,m.joined_at",
        "AND (m.gate=0 OR ($3=0 AND m.gate IN (1,3))) ORDER BY u.uid LIMIT 501"
    ))
    .bind(&app.server)
    .bind(now.div_euclid(1000))
    .bind(i64::from(settings.on(Feature::ServerOnboarding)))
    .fetch_all(&mut *conn)
    .await?;
    if rows.len() > 500 {
        return Ok(None);
    }
    let managers = info
        .accepts
        .iter()
        .any(|r| r.readers.trim() == "me.admin" || r.readers.trim().starts_with("me.role("));
    let mut roster = Vec::new();
    for row in rows {
        let name: String = row.try_get("username")?;
        let manager = managers
            && plain_member_perms_in(conn, &app.server, &name).await? & Perm::ManageApps as i64
                != 0;
        roster.push((
            row.try_get::<i64, _>("uid")?,
            row.try_get::<i64, _>("roles_version")?,
            row.try_get::<i64, _>("joined_at")?,
            manager,
        ));
    }
    let bytes = serde_json::to_vec(&roster).map_err(ApiError::internal)?;
    Ok(Some(hex::encode(rchat_crypto::hash::sha256(&bytes))))
}
