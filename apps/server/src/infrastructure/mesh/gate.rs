//! The ordinary account, channel and DM gates. Mesh only narrows their decisions.

use axum::http::StatusCode;
use rchat_mesh::{frame, keys::Scope};
use rchat_perms::masks;
use rchat_settings::items as st;
use sqlx::AnyConnection;

use crate::api::access::overwrite_sql::{SqlViewer, overwrite_sql};
use crate::api::access::{self, Proof, ServerAccess, members::Roster, not_found};
use crate::api::messages::SendTo;
use crate::api::reauth::Session;
use crate::api::{self, ApiError, Settings, SettingsExt as _};
use crate::db::{self, ChannelKind, Db, User};
use crate::infrastructure::{MeshOptions, mesh_options};
use crate::state::AppState;

fn off(upload: bool) -> ApiError {
    if upload {
        ApiError::off_site(
            StatusCode::FORBIDDEN,
            "Mesh uploads are turned off on this site",
            &st::MESH_UPLINK,
        )
    } else {
        ApiError::off_site(
            StatusCode::FORBIDDEN,
            "Mesh is turned off on this site",
            &st::MESH,
        )
    }
}

pub(super) async fn require(
    state: &AppState,
    session: &Session,
    upload: bool,
) -> Result<MeshOptions, ApiError> {
    let user = &session.user;
    if user.principal.grant().is_some() {
        return Err(ApiError::insufficient_scope("never"));
    }
    if user.uid <= 0 || user.suspended_at.is_some() || user.password_hash == db::PURGING_HASH {
        return Err(ApiError::sign_in("Mesh needs an account"));
    }
    let options = mesh_options(state).await?;
    if !options.mesh {
        return Err(off(false));
    }
    if upload && !options.mesh_uplink {
        return Err(off(true));
    }
    Ok(options)
}

// A concurrent administrative switch must also stop a pending write.
pub(super) async fn site_in(conn: &mut AnyConnection, upload: bool) -> Result<(), ApiError> {
    for (key, uplink) in [(st::MESH.key(), false), (st::MESH_UPLINK.key(), true)] {
        if !upload && uplink {
            continue;
        }
        let control = api::controls::Control::find(key).ok_or_else(|| off(uplink))?;
        let stored = db::instance::setting(&mut *conn, key).await?;
        let raw = stored.as_deref().unwrap_or(control.default);
        if control
            .parse(raw)
            .map_err(|e| ApiError::unavailable_by(e, key))?
            != "1"
        {
            return Err(off(uplink));
        }
    }
    Ok(())
}

pub(super) fn minute(now: i64) -> Result<u32, ApiError> {
    let unix = u64::try_from(now).map_err(ApiError::internal)?;
    if unix < frame::EPOCH_UNIX || (unix - frame::EPOCH_UNIX) / 60 > 0xff_ffff {
        return Err(ApiError::unavailable("Mesh clock is out of range", None));
    }
    Ok(frame::minute_of(unix))
}

pub(super) async fn enabled(conn: &mut AnyConnection, name: &str) -> Result<bool, ApiError> {
    Ok(
        sqlx::query_scalar::<_, i64>("SELECT enabled FROM server_mesh WHERE server=$1")
            .bind(name)
            .fetch_optional(conn)
            .await?
            .unwrap_or(1)
            == 1,
    )
}

pub(super) async fn member(db: &Db, name: &str, user: &User) -> Result<ServerAccess, ApiError> {
    let server =
        api::allowed(access::resolve_server(db, name, Some(&user.plain()), &Proof::none()).await)?
            .ok_or_else(not_found)?;
    server.member()?;
    if server.joined().waits() {
        return Err(not_found());
    }
    Ok(server)
}

fn parse(raw: &str) -> Option<SendTo> {
    let (kind, digits) = raw.split_at_checked(1)?;
    let id = digits.parse::<i64>().ok()?;
    if id <= 0 || id.to_string() != digits {
        return None;
    }
    match kind {
        "c" => Some(SendTo::Channel(id)),
        "d" => Some(SendTo::Dm(id)),
        _ => None,
    }
}

/// Resolved as a regular member even if this session belongs to a site administrator.
pub(super) struct Place {
    pub(super) scope: Scope,
    pub(super) to: SendTo,
    pub(super) send: bool,
    pub(super) show_names: bool,
    channel: Option<Box<access::ResolvedChannel>>,
    settings: Settings,
}

impl Place {
    pub(super) async fn open(db: &Db, user: &User, name: &str) -> Result<Self, ApiError> {
        let user = user.plain();
        let scope = Scope::parse(name).ok_or_else(not_found)?;
        let to = parse(name).ok_or_else(not_found)?;
        let settings = Settings::cached(db).await;
        let (channel, send, show_names) = match to {
            SendTo::Channel(id) => {
                let c = api::allowed(
                    access::resolve_channel(db, id, Some(&user), &Proof::none()).await,
                )?
                .ok_or_else(not_found)?;
                c.server().member()?;
                if c.server().joined().waits()
                    || c.kind() != ChannelKind::Text
                    || !c.member_rights(db).await?.view()
                {
                    return Err(not_found());
                }
                let send = c.can_send_text(db).await?;
                let shown = matches!(c.member_list(db, &settings).await?, Roster::Shown(_));
                (Some(Box::new(c)), send, shown)
            }
            SendTo::Dm(id) => {
                let dm = access::resolve_dm(db, id, &user).await?;
                // A block in either direction also stops further key distribution.
                if api::allowed(dm.writable(db).await)?.is_none() {
                    return Err(not_found());
                }
                (None, true, true)
            }
            SendTo::Thread(_) => return Err(not_found()),
        };
        let place = Self {
            scope,
            to,
            channel,
            send,
            show_names,
            settings,
        };
        place
            .check_in(&mut *db.acquire().await?, &user.username, false)
            .await?;
        Ok(place)
    }

    pub(super) fn server(&self) -> Option<&str> {
        self.channel.as_ref().map(|c| c.server().name())
    }

    /// Recheck access inside the key handout or message transaction. The ordinary
    /// sender resolves the destination and enforces its own full policy as well.
    /// Returns the slow-mode interval in whole claimed minutes.
    pub(super) async fn check_in(
        &self,
        conn: &mut AnyConnection,
        account: &str,
        writing: bool,
    ) -> Result<u32, ApiError> {
        match (self.to, self.channel.as_ref()) {
            (SendTo::Channel(id), Some(channel)) => {
                let server = channel.server();
                if !enabled(conn, server.name()).await?
                    || !server.member_in(&mut *conn, account).await?
                    || api::bans::banned(&mut *conn, server.name(), account).await?
                {
                    return Err(not_found());
                }
                if writing
                    && (!self.send
                        || access::timed_out(&mut *conn, server.name(), account)
                            .await?
                            .is_some())
                {
                    return Err(not_found());
                }
                let viewer = SqlViewer::of("$3", &self.settings)
                    .with_provider(server.viewer().is_some_and(|u| u.sso_two_factor.is_some()));
                let view = overwrite_sql(masks::VIEW, Some(&viewer));
                let post = overwrite_sql(masks::SEND, Some(&viewer));
                let manager = access::plain_member_perms_in(conn, server.name(), account).await?
                    & access::perms::Perm::ManageChannels as i64
                    != 0;
                let listed = access::joining::Joined::listed_sql(&self.settings);
                let sql = format!("SELECT c.slowmode_seconds FROM channels c
                    WHERE c.id=$1 AND c.server=$2 AND c.kind='text' AND c.subkind <> 'forum'
                      AND EXISTS(SELECT 1 FROM members m WHERE m.server=c.server AND m.username=$3 AND {listed})
                      AND ({} OR CAST($4 AS BIGINT)=1) AND (CAST($5 AS BIGINT)=0 OR (c.member_posts=1 AND ({} OR CAST($4 AS BIGINT)=1)))
                      AND NOT EXISTS(SELECT 1 FROM e2ee_spaces e WHERE e.server=c.server AND e.state='on')",
                    view,post);
                let seconds: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
                    .bind(id)
                    .bind(server.name())
                    .bind(account)
                    .bind(i64::from(manager))
                    .bind(i64::from(writing))
                    .fetch_optional(&mut *conn)
                    .await?
                    .ok_or_else(not_found)?;
                Ok(u32::try_from(seconds)
                    .map_err(ApiError::internal)?
                    .div_ceil(60))
            }
            (SendTo::Dm(id), None) => {
                let live = sqlx::query("SELECT 1 FROM dms d WHERE d.id=$1 AND $2 IN (d.user_a,d.user_b)
                    AND NOT EXISTS(SELECT 1 FROM blocks b WHERE (b.blocker=d.user_a AND b.blocked=d.user_b)
                        OR (b.blocker=d.user_b AND b.blocked=d.user_a))
                    AND NOT EXISTS(SELECT 1 FROM e2ee_spaces e WHERE e.dm_id=d.id AND e.state='on')")
                    .bind(id).bind(account).fetch_optional(conn).await?;
                live.ok_or_else(not_found)?;
                Ok(0)
            }
            _ => Err(not_found()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_alias_or_other_transport_can_select_a_hosted_key() {
        assert_eq!(parse("c12"), Some(SendTo::Channel(12)));
        assert_eq!(parse("d4"), Some(SendTo::Dm(4)));
        for bad in [
            "c", "c01", "c+1", "c0", "d-2", "t3", "room", "d1 ", "\u{e9}",
        ] {
            assert!(parse(bad).is_none());
        }
    }
}
