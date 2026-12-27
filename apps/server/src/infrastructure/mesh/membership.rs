//! The durable roster is session-bound. A member row disappearing takes the
//! pairing with it, but leaves evidence that the member received future keys.

use std::collections::{BTreeSet, HashSet};

use axum::http::StatusCode;
use rchat_crypto::random;
use rchat_mesh::keys::{DeviceKey, Reader, route_of};
use rchat_mesh::roots::{Pairing, REDRAWS_MAX, wrap_stored};
use sqlx::{AnyConnection, Row};

use crate::api::access::{self, not_found};
use crate::api::reauth::Session;
use crate::api::{self, ApiError};
use crate::db::{self, Db};
use crate::infrastructure::MeshOptions;
use crate::state::AppState;

use super::gate::{self, Place};
use super::keys::{self, encode};
use super::{MeshDevice, MeshMember, MeshMembers, MeshPair, MeshPaired, MeshRoot, MeshScope};

const PAGE: usize = 500;

pub(super) fn cutoff(options: &MeshOptions, now: i64) -> i64 {
    now - i64::from(options.mesh_days_kept) * 86_400
}

pub(super) async fn devices(
    state: &AppState,
    session: &Session,
    options: &MeshOptions,
) -> Result<Vec<MeshDevice>, ApiError> {
    let rows = sqlx::query(
        "SELECT d.id,d.device_id,d.node_num,s.scope FROM mesh_devices d
        LEFT JOIN mesh_scopes s ON s.device=d.id WHERE d.username=$1 AND d.refreshed_at >= $2
        ORDER BY d.id,s.scope",
    )
    .bind(&session.user.username)
    .bind(cutoff(options, state.clock.unix()))
    .fetch_all(&state.db)
    .await?;
    let mut devices = Vec::<MeshDevice>::new();
    for row in rows {
        let id = row.try_get("id")?;
        if devices.last().is_none_or(|d| d.id != id) {
            devices.push(MeshDevice {
                id,
                device_id: row.try_get("device_id")?,
                node_num: u32::try_from(row.try_get::<i64, _>("node_num")?)
                    .map_err(ApiError::internal)?,
                scopes: Vec::new(),
            });
        }
        if let Some(scope) = row.try_get::<Option<String>, _>("scope")?
            && api::allowed(Place::open(&state.db, &session.user, &scope).await)?.is_some()
            && let Some(device) = devices.last_mut()
        {
            device.scopes.push(scope);
        }
    }
    Ok(devices)
}

fn conflict() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "Unpair the previous mesh device first",
    )
}

fn validate(req: &MeshPair) -> Result<Vec<u8>, ApiError> {
    if !(1..=128).contains(&req.device_id.len())
        || !req
            .device_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(ApiError::invalid(
            "Invalid mesh device identifier",
            "device_id",
        ));
    }
    if matches!(req.node_num, 0 | u32::MAX) {
        return Err(ApiError::invalid("Invalid mesh node number", "node_num"));
    }
    if !(1..=32).contains(&req.scopes.len())
        || req.scopes.iter().collect::<HashSet<_>>().len() != req.scopes.len()
    {
        return Err(ApiError::invalid(
            "Choose 1 to 32 different mesh spaces",
            "scopes",
        ));
    }
    keys::decode(&req.ciphertext, "ciphertext")
}

async fn device(
    db: &Db,
    conn: &mut AnyConnection,
    writer: &keys::Writer,
    session: &Session,
    req: &MeshPair,
    ciphertext: &[u8],
    now: i64,
) -> Result<i64, ApiError> {
    let token = db::secret_key(&session.token);
    let user = &session.user.username;
    let existing = sqlx::query("SELECT id,device_id,node_num,key_wrapped FROM mesh_devices WHERE session_key=$1 AND username=$2")
        .bind(&token).bind(user).fetch_optional(&mut *conn).await?;
    if let Some(row) = existing {
        if row.try_get::<String, _>("device_id")? != req.device_id
            || row.try_get::<i64, _>("node_num")? != i64::from(req.node_num)
        {
            return Err(conflict());
        }
        let encoded = keys::open(
            db,
            conn,
            "mesh_devices",
            &token,
            &row.try_get::<Vec<u8>, _>("key_wrapped")?,
        )
        .await?;
        if encoded.as_slice() != ciphertext {
            return Err(conflict());
        }
        let id = row.try_get("id")?;
        if sqlx::query("UPDATE mesh_devices SET refreshed_at=$1 WHERE id=$2")
            .bind(now)
            .bind(id)
            .execute(conn)
            .await?
            .rows_affected()
            == 0
        {
            return Err(not_found());
        }
        return Ok(id);
    }
    let wrapped = writer.seal("mesh_devices", &token, ciphertext);
    sqlx::query_scalar("INSERT INTO mesh_devices(username,session_key,device_id,node_num,key_wrapped,created_at,refreshed_at)
        SELECT username,token,$3,$4,$5,$6,$6 FROM tokens WHERE username=$1 AND token=$2
        ON CONFLICT DO NOTHING RETURNING id")
        .bind(user).bind(token).bind(&req.device_id).bind(i64::from(req.node_num)).bind(wrapped)
        .bind(now).fetch_optional(conn).await?.ok_or_else(conflict)
}

async fn attach(
    conn: &mut AnyConnection,
    id: i64,
    user: &str,
    place: &Place,
) -> Result<(i64, Pairing), ApiError> {
    let name = place.scope.name();
    let row: Option<(i64, Vec<u8>)> = sqlx::query_as(
        "UPDATE mesh_scopes SET send=$1 WHERE device=$2 AND scope=$3 RETURNING id,pairing",
    )
    .bind(i64::from(place.send))
    .bind(id)
    .bind(name)
    .fetch_optional(&mut *conn)
    .await?;
    if let Some((row, bytes)) = row {
        return Ok((row, keys::pairing(&bytes)?));
    }
    for _ in 0..REDRAWS_MAX {
        let pairing = random::array::<16>().map_err(ApiError::internal)?;
        let row = sqlx::query_scalar(
            "INSERT INTO mesh_scopes(device,scope,server,username,pairing,send)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(scope,pairing) DO NOTHING RETURNING id",
        )
        .bind(id)
        .bind(name)
        .bind(place.server())
        .bind(user)
        .bind(pairing.as_slice())
        .bind(i64::from(place.send))
        .fetch_optional(&mut *conn)
        .await?;
        if let Some(row) = row {
            return Ok((row, pairing));
        }
    }
    Err(ApiError::unavailable(
        "Cannot allocate a mesh pairing",
        None,
    ))
}

// SQLite has already reserved its writer. On Postgres serialize refreshes
// in canonical order, including direct conversations without a server row.
async fn lock(conn: &mut AnyConnection, places: &[Place]) -> Result<(), ApiError> {
    if conn.backend_name() == "PostgreSQL" {
        for server in places
            .iter()
            .filter_map(Place::server)
            .collect::<BTreeSet<_>>()
        {
            db::lock_server(conn, server).await?;
        }
        for name in places
            .iter()
            .map(|p| p.scope.name())
            .collect::<BTreeSet<_>>()
        {
            sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1,0))")
                .bind(format!("mesh:{name}"))
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

/// A missing session or an interrupted membership is recorded by the
/// foreign keys, including after self-unpairing or leaving and rejoining.
async fn retire(conn: &mut AnyConnection, name: &str, now: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE mesh_day_roots SET replaced_at=$1 WHERE scope=$2 AND day >= $3 AND replaced_at IS NULL")
        .bind(now).bind(name).bind(i64::from(gate::minute(now)?/1440)).execute(&mut *conn).await?;
    sqlx::query("DELETE FROM mesh_roots_held WHERE scope=$1")
        .bind(name)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn disable(
    conn: &mut AnyConnection,
    server: &str,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE mesh_day_roots SET replaced_at=$1 WHERE server=$2 AND replaced_at IS NULL")
        .bind(now)
        .bind(server)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_roots_held WHERE member_server=$1")
        .bind(server)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_scopes WHERE server=$1")
        .bind(server)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn unpair(state: &AppState, session: &Session, id: i64) -> Result<(), ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    let token: String = sqlx::query_scalar(
        "DELETE FROM mesh_devices WHERE id=$1 AND username=$2 RETURNING session_key",
    )
    .bind(id)
    .bind(&session.user.username)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    if token != db::secret_key(&session.token) {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT scope FROM mesh_roots_held WHERE device=$1 AND until_day >= $2 ORDER BY scope",
        )
        .bind(id)
        .bind(i64::from(gate::minute(state.clock.unix())? / 1440))
        .fetch_all(&mut *tx)
        .await?;
        for name in names {
            retire(&mut tx, &name, state.clock.unix()).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

// Retain each held-root marker after unpairing. The batched access gate
// detects changed overwrites in addition to the FK witnesses above.
async fn lost_view(db: &Db, place: &Place, day: u32) -> Result<Vec<String>, ApiError> {
    let (Some(server), api::messages::SendTo::Channel(id)) = (place.server(), place.to) else {
        return Ok(Vec::new());
    };
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT account FROM mesh_roots_held WHERE scope=$1 AND until_day >= $2
         UNION SELECT username FROM mesh_scopes WHERE scope=$1",
    )
    .bind(place.scope.name())
    .bind(i64::from(day))
    .fetch_all(db)
    .await?;
    let mut lost = Vec::new();
    for chunk in names.chunks(250) {
        let visible: HashSet<_> = access::event_viewers(db, server, id, chunk)
            .await?
            .into_iter()
            .collect();
        lost.extend(
            chunk
                .iter()
                .filter(|name| !visible.contains(*name))
                .cloned(),
        );
    }
    Ok(lost)
}

async fn reconcile(
    conn: &mut AnyConnection,
    place: &Place,
    lost: &[String],
    now: i64,
) -> Result<(), ApiError> {
    let name = place.scope.name();
    let today = i64::from(gate::minute(now)? / 1440);
    let mut revoked = sqlx::query("SELECT 1 FROM mesh_roots_held h WHERE h.scope=$1 AND h.until_day >= $2
        AND (h.session_key IS NULL OR (h.member_server IS NULL AND h.scope LIKE 'c%')
            OR NOT EXISTS(SELECT 1 FROM users u WHERE u.username=h.account AND u.suspended_at IS NULL AND u.password_hash <> '!purging')) LIMIT 1")
        .bind(name).bind(today).fetch_optional(&mut *conn).await?.is_some();
    for account in lost {
        if !revoked {
            revoked = sqlx::query("SELECT 1 FROM mesh_roots_held WHERE scope=$1 AND account=$2 AND until_day >= $3 LIMIT 1")
                .bind(name).bind(account).bind(today).fetch_optional(&mut *conn).await?.is_some();
        }
        sqlx::query("DELETE FROM mesh_scopes WHERE scope=$1 AND username=$2")
            .bind(name)
            .bind(account)
            .execute(&mut *conn)
            .await?;
    }
    if revoked {
        retire(conn, name, now).await?;
    }
    Ok(())
}

pub(super) async fn sweep(
    conn: &mut AnyConnection,
    options: &MeshOptions,
    now: i64,
) -> Result<(), ApiError> {
    let minute = gate::minute(now)?;
    let first = minute.saturating_sub(options.mesh_days_kept * 1440);
    sqlx::query("DELETE FROM mesh_roots_held WHERE until_day < $1")
        .bind(i64::from(minute / 1440))
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_devices WHERE refreshed_at < $1")
        .bind(cutoff(options, now))
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_frames WHERE minute < $1")
        .bind(i64::from(first))
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_day_roots WHERE day < $1")
        .bind(i64::from(first / 1440))
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM mesh_uploads WHERE minute < $1")
        .bind(i64::from(minute))
        .execute(conn)
        .await?;
    Ok(())
}

struct Handout<'a> {
    state: &'a AppState,
    session: &'a Session,
    key: &'a DeviceKey,
    writer: &'a keys::Writer,
    id: i64,
    today: u32,
    end: u32,
}

impl Handout<'_> {
    async fn refresh(
        &self,
        conn: &mut AnyConnection,
        place: &Place,
    ) -> Result<MeshScope, ApiError> {
        let user = &self.session.user.username;
        place.check_in(conn, user, false).await?;
        let scope = place.scope.name();
        let (row, pairing) = attach(conn, self.id, user, place).await?;
        let route = route_of(&self.state.instance.id);
        let mut schedule = keys::Schedule::new(&self.state.db, self.writer, route, place);
        let mut roots = Vec::new();
        for day in self.today..=self.end {
            let (generation, root) = schedule.current(conn, day).await?;
            let address = Reader::hosted(route, &root, &place.scope, &pairing, day).address();
            sqlx::query(
                "INSERT INTO mesh_id_index(pairing_id,generation,space_id,sender_id)
                VALUES($1,$2,$3,$4) ON CONFLICT(pairing_id,generation) DO NOTHING",
            )
            .bind(row)
            .bind(generation)
            .bind(address.space.as_slice())
            .bind(address.sender.as_slice())
            .execute(&mut *conn)
            .await?;
            let floor: Option<i64> = sqlx::query_scalar(
                "SELECT MAX(counter) FROM mesh_frames WHERE pairing_id=$1 AND generation=$2",
            )
            .bind(row)
            .bind(generation)
            .fetch_one(&mut *conn)
            .await?;
            let wrapped = wrap_stored(
                self.key,
                &place.scope,
                &pairing,
                day,
                generation as u64,
                &root,
            )
            .map_err(ApiError::internal)?;
            roots.push(MeshRoot {
                row: generation,
                day,
                wire: encode(wrapped.wire),
                floor: floor
                    .map(u32::try_from)
                    .transpose()
                    .map_err(ApiError::internal)?,
            });
        }
        sqlx::query("INSERT INTO mesh_roots_held(scope,device,account,until_day,session_key,member_server,member_account)
            VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(scope,device) DO UPDATE SET
            until_day=CASE WHEN mesh_roots_held.until_day>$4 THEN mesh_roots_held.until_day ELSE $4 END,
            session_key=$5,member_server=$6,member_account=$7")
            .bind(scope).bind(self.id).bind(user).bind(i64::from(self.end)).bind(db::secret_key(&self.session.token))
            .bind(place.server()).bind(place.server().map(|_|user)).execute(&mut *conn).await?;
        Ok(MeshScope {
            scope: scope.to_owned(),
            pairing: encode(pairing),
            send: place.send,
            roots,
            members: members(conn, place, user, 0, i64::MIN).await?,
        })
    }
}

pub(super) async fn pair(
    state: &AppState,
    session: &Session,
    req: MeshPair,
    options: &MeshOptions,
) -> Result<MeshPaired, ApiError> {
    let ciphertext = validate(&req)?;
    let now = state.clock.unix();
    let today = gate::minute(now)? / 1440;
    let mut places = Vec::with_capacity(req.scopes.len());
    let mut losses = Vec::with_capacity(req.scopes.len());
    for scope in &req.scopes {
        let place = Place::open(&state.db, &session.user, scope).await?;
        losses.push(lost_view(&state.db, &place, today).await?);
        places.push(place);
    }
    let instance = keys::instance(&state.db).await?;
    let key = DeviceKey::accept(&instance, &ciphertext)
        .map_err(|_| ApiError::invalid("Invalid mesh pairing exchange", "ciphertext"))?;
    let writer = keys::Writer::load(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    lock(&mut tx, &places).await?;
    gate::site_in(&mut tx, false).await?;
    sweep(&mut tx, options, now).await?;
    let id = device(&state.db, &mut tx, &writer, session, &req, &ciphertext, now).await?;
    let previous: Vec<String> = sqlx::query_scalar("SELECT scope FROM mesh_scopes WHERE device=$1")
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    for name in previous {
        if !req.scopes.contains(&name) {
            sqlx::query("DELETE FROM mesh_scopes WHERE device=$1 AND scope=$2")
                .bind(id)
                .bind(name)
                .execute(&mut *tx)
                .await?;
        }
    }
    let handout = Handout {
        state,
        session,
        key: &key,
        writer: &writer,
        id,
        today,
        end: today + options.mesh_days_ahead,
    };
    let mut scopes = Vec::with_capacity(places.len());
    for (place, lost) in places.iter().zip(&losses) {
        reconcile(&mut tx, place, lost, now).await?;
        scopes.push(handout.refresh(&mut tx, place).await?);
    }
    tx.commit().await?;
    for (scope, place) in scopes.iter_mut().zip(&places) {
        visible(state, session, place, &mut scope.members).await?;
    }
    Ok(MeshPaired { id, scopes })
}

async fn members(
    conn: &mut AnyConnection,
    place: &Place,
    viewer: &str,
    after: i64,
    since: i64,
) -> Result<MeshMembers, ApiError> {
    let rows = sqlx::query(
        "SELECT s.id,s.username,s.pairing,s.send FROM mesh_scopes s
        JOIN mesh_devices d ON d.id=s.device JOIN users u ON u.username=d.username
        WHERE s.scope=$1 AND s.id>$2 AND d.refreshed_at >= $3 AND u.suspended_at IS NULL
        AND u.password_hash <> '!purging' ORDER BY s.id LIMIT 501",
    )
    .bind(place.scope.name())
    .bind(after)
    .bind(since)
    .fetch_all(conn)
    .await?;
    let next = if rows.len() > PAGE {
        Some(rows[PAGE - 1].try_get("id")?)
    } else {
        None
    };
    let mut pairings = Vec::new();
    for row in rows.iter().take(PAGE) {
        let mut account: String = row.try_get("username")?;
        if !place.show_names && account != viewer {
            account.clear();
        }
        pairings.push(MeshMember {
            pairing: encode(row.try_get::<Vec<u8>, _>("pairing")?),
            account,
            send: row.try_get::<i64, _>("send")? == 1,
        });
    }
    Ok(MeshMembers { pairings, next })
}

async fn visible(
    state: &AppState,
    session: &Session,
    place: &Place,
    page: &mut MeshMembers,
) -> Result<(), ApiError> {
    let proof = access::Proof::none();
    let viewer = session.user.plain();
    let caller = access::Caller {
        user: Some(&viewer),
        proof: &proof,
        server: place.server(),
        badge: None,
    };
    for chunk in page.pairings.chunks_mut(100) {
        let names: Vec<_> = chunk
            .iter()
            .filter(|p| !p.account.is_empty())
            .map(|p| p.account.clone())
            .collect();
        let visible = access::seen_among(state, &caller, &names).await?;
        for p in chunk {
            if !visible.contains_key(&p.account) && p.account != session.user.username {
                p.account.clear();
            }
        }
    }
    Ok(())
}

pub(super) async fn page(
    state: &AppState,
    session: &Session,
    scope: &str,
    after: i64,
    options: &MeshOptions,
) -> Result<MeshMembers, ApiError> {
    let place = Place::open(&state.db, &session.user, scope).await?;
    let now = state.clock.unix();
    let since = cutoff(options, now);
    let lost = lost_view(&state.db, &place, gate::minute(now)? / 1440).await?;
    let mut tx = db::begin_write(&state.db).await?;
    lock(&mut tx, std::slice::from_ref(&place)).await?;
    gate::site_in(&mut tx, false).await?;
    place
        .check_in(&mut tx, &session.user.username, false)
        .await?;
    sqlx::query(
        "SELECT 1 FROM mesh_scopes s JOIN mesh_devices d ON s.device=d.id
        WHERE d.session_key=$1 AND d.username=$2 AND s.scope=$3 AND d.refreshed_at >= $4",
    )
    .bind(db::secret_key(&session.token))
    .bind(&session.user.username)
    .bind(scope)
    .bind(since)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    reconcile(&mut tx, &place, &lost, now).await?;
    let mut result = members(&mut tx, &place, &session.user.username, after, since).await?;
    tx.commit().await?;
    visible(state, session, &place, &mut result).await?;
    Ok(result)
}
