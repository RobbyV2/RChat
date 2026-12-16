//! The values the server settings form can change. Compare the version used to
//! plan the edit under the server lock, then record exactly what the write uses.
use sqlx::{Any, Executor, Row};

use super::{
    ApiError, Details, GuestOptIn, JoinMode, grants, join_mode_of, on_word, reading_word,
    set_guest_opt_in,
};
pub(super) use crate::api::access::ServerFields as Fields;
use crate::secret::Secret;

fn changed() -> ApiError {
    ApiError::conflict(
        axum::http::StatusCode::CONFLICT,
        "The server changed. Reload it before saving",
    )
}

#[derive(PartialEq)]
pub(super) struct Version {
    server: String,
    created: i64,
    seal: (i64, i64),
    hash: Option<Secret>,
    pub(super) stored: Option<JoinMode>,
    pub(super) fields: Fields,
}

impl Version {
    async fn read<'e>(
        ex: impl Executor<'e, Database = Any>,
        server: &str,
    ) -> Result<Self, ApiError> {
        let columns = crate::api::access::LITE_COLUMNS;
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {columns}, created_at FROM servers WHERE name = $1 AND COALESCE(password_hash, '') <> '!purging'"
        )))
        .bind(server)
        .fetch_optional(ex)
        .await?
        .ok_or_else(|| crate::api::access::missing(crate::api::access::Missing::Server))?;
        Ok(Self {
            server: server.to_owned(),
            created: row.try_get("created_at")?,
            seal: (row.try_get("seal")?, row.try_get("seal_forced")?),
            hash: row
                .try_get::<Option<String>, _>("password_hash")?
                .map(Secret::new),
            stored: row
                .try_get::<Option<String>, _>("join_mode")?
                .as_deref()
                .and_then(JoinMode::parse),
            fields: Fields::read(&row, 0)?,
        })
    }

    pub(super) async fn prepare(
        db: &crate::db::Db,
        grant: &grants::Granted<'_, grants::ManageServer>,
    ) -> Result<Self, ApiError> {
        let lite = grant.access().lite();
        let current = Self::read(db, grant.server()).await?;
        let mode = join_mode_of(
            current.stored.map(JoinMode::as_str),
            current.hash.as_ref().map(|s| s.expose().as_str()),
        );
        if current.fields.display != lite.display_name
            || current.hash.is_some() != lite.has_password
            || mode.is_some_and(|m| m != lite.join_mode)
        {
            return Err(changed());
        }
        Ok(current)
    }

    pub(super) fn permanent(&self) -> bool {
        crate::api::access::real_hash(self.hash.as_ref().map(|h| h.expose().as_str())).is_some()
    }

    pub(super) async fn apply(
        &self,
        edit: &mut grants::ServerEdit<'_>,
        next: &Fields,
        stored: Option<JoinMode>,
    ) -> Result<(), ApiError> {
        let server = edit.server();
        if Self::read(edit.conn(), server).await? != *self {
            return Err(changed());
        }
        let old = &self.fields;
        if old == next && stored == self.stored {
            return Ok(());
        }
        for (flag, before, after) in [
            (GuestOptIn::Chat, old.guest_chat, next.guest_chat),
            (GuestOptIn::Voice, old.guest_voice, next.guest_voice),
        ] {
            if before != after {
                set_guest_opt_in(edit, flag, after).await?;
            }
        }
        // Preserve unknown stored variants when an unrelated field changes.
        sqlx::query(
            "UPDATE servers SET banner_color = $1, name_color = $2, public_read = $3,
                members_visible = $4, hide_members = $5, listed = $6, description = $7,
                profiles_mode = CASE WHEN $8 = 1 THEN $9 ELSE profiles_mode END,
                icon_kind = CASE WHEN $10 = 1 THEN $11 ELSE icon_kind END,
                join_mode = CASE WHEN $12 = 1 THEN $13 ELSE join_mode END
             WHERE name = $14",
        )
        .bind(&next.banner_color)
        .bind(&next.name_color)
        .bind(next.public_read.map(i64::from))
        .bind(i64::from(next.members_visible))
        .bind(i64::from(next.hide_members))
        .bind(i64::from(next.listed))
        .bind(&next.description)
        .bind(i64::from(next.profiles_mode != old.profiles_mode))
        .bind(next.profiles_mode.as_str())
        .bind(i64::from(next.icon_kind != old.icon_kind))
        .bind(next.icon_kind.as_str())
        .bind(i64::from(stored != self.stored))
        .bind(stored.map(JoinMode::as_str))
        .bind(server)
        .execute(edit.conn())
        .await?;
        Ok(())
    }
}

impl Fields {
    pub(super) fn changes(&self, next: &Self) -> Details {
        Details::new()
            .change("name", self.display.as_str(), next.display.as_str())
            .change(
                "banner_color",
                self.banner_color.clone(),
                next.banner_color.clone(),
            )
            .change(
                "name_color",
                self.name_color.clone(),
                next.name_color.clone(),
            )
            .change(
                "public_read",
                reading_word(self.public_read),
                reading_word(next.public_read),
            )
            .change("guest_chat", self.guest_chat, next.guest_chat)
            .change(
                "guest_voice",
                on_word(self.guest_voice),
                on_word(next.guest_voice),
            )
            .change(
                "members_visible",
                self.members_visible,
                next.members_visible,
            )
            .change("hide_members", self.hide_members, next.hide_members)
            .change("listed", self.listed, next.listed)
            .change(
                "profiles_mode",
                self.profiles_mode.as_str(),
                next.profiles_mode.as_str(),
            )
            .change(
                "description",
                self.description.clone(),
                next.description.clone(),
            )
            .change(
                "icon_kind",
                self.icon_kind.as_str(),
                next.icon_kind.as_str(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::access::perms::Perm;
    use crate::api::access::{Proof, grants::ServerManager, resolve_channel, resolve_server};
    use crate::api::server_preview::PreviewChange;
    use crate::api::test_util::{add_member, each_db, mem_user};
    use crate::db::Db;
    use axum::http::StatusCode;
    use serde_json::json;

    async fn club(db: &Db) -> i64 {
        sqlx::query(
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
        )
        .execute(db)
        .await
        .unwrap();
        add_member(db, "club", "alex", 0, 0, 1).await;
        let role = sqlx::query_scalar::<_, i64>(
            "INSERT INTO roles(server, name, color, perms) VALUES('club', 'managers', '#ffffff', $1) RETURNING id"
        )
        .bind(Perm::ManageServer as i64 | Perm::Kick as i64)
        .fetch_one(db).await.unwrap();
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'alex', $1)")
            .bind(role)
            .execute(db)
            .await
            .unwrap();
        sqlx::query_scalar(
            "INSERT INTO channels(server, name, created_at) VALUES('club', 'chat', 1) RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_writer_checks_membership_gate_timeout_and_current_role_bits() {
        for (state, temp) in each_db("settings_actor").await {
            let db = &state.db;
            club(db).await;
            let viewer = mem_user("alex", false);
            let access = resolve_server(db, "club", Some(&viewer), &Proof::none())
                .await
                .unwrap();
            let grant = access.grant::<grants::ManageServer>(db).await.unwrap();
            let mut edit = grant.editing(db).await.unwrap();
            assert!(edit.removal().is_ok());
            edit.commit().await.unwrap();

            sqlx::query("UPDATE roles SET perms = $1 WHERE server = 'club'")
                .bind(Perm::ManageServer as i64)
                .execute(db)
                .await
                .unwrap();
            let mut edit = grant.editing(db).await.unwrap();
            assert!(edit.removal().is_err());
            edit.commit().await.unwrap();

            sqlx::query("UPDATE members SET gate = 2 WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            assert!(grant.editing(db).await.is_err());
            sqlx::query("UPDATE members SET gate = 0 WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            sqlx::query("INSERT INTO member_timeouts(server, username, until, set_by, created_at) VALUES('club', 'alex', 9999999999, 'owner', 1)")
                .execute(db).await.unwrap();
            assert!(
                matches!(grant.editing(db).await, Err(ApiError(_, msg, _)) if msg == crate::api::access::TIMED_OUT)
            );
            sqlx::query("DELETE FROM member_timeouts WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();

            sqlx::query("DELETE FROM user_roles WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            assert!(matches!(
                grant.editing(db).await,
                Err(ApiError(StatusCode::FORBIDDEN, _, _))
            ));
            sqlx::query("DELETE FROM members WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            assert!(matches!(
                grant.editing(db).await,
                Err(ApiError(StatusCode::NOT_FOUND, _, _))
            ));
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn revoked_delete_permission_cannot_hide_the_server_or_schedule_a_purge() {
        for (state, temp) in each_db("server_delete_grant").await {
            let db = &state.db;
            club(db).await;
            sqlx::query("UPDATE roles SET perms = $1 WHERE server = 'club'")
                .bind(Perm::DeleteServer as i64)
                .execute(db)
                .await
                .unwrap();
            let alex = mem_user("alex", false);
            let access = resolve_server(db, "club", Some(&alex), &Proof::none())
                .await
                .unwrap();
            let grant = access.grant::<grants::DeleteServer>(db).await.unwrap();
            sqlx::query("DELETE FROM user_roles WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            assert!(matches!(
                grant.remove_server(db, crate::db::now()).await,
                Err(ApiError(StatusCode::FORBIDDEN, _, _))
            ));
            let open = resolve_server(db, "club", Some(&alex), &Proof::none())
                .await
                .unwrap();
            assert!(open.is_member());
            let purges: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM pending_purges WHERE kind = 'server' AND key = 'club'",
            )
            .fetch_one(db)
            .await
            .unwrap();
            assert_eq!(purges, 0);
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn stale_edits_do_not_overwrite_passwords_or_other_settings() {
        for (state, temp) in each_db("settings_conflict").await {
            let db = &state.db;
            club(db).await;
            let viewer = mem_user("alex", false);
            let access = resolve_server(db, "club", Some(&viewer), &Proof::none())
                .await
                .unwrap();
            let grant = access.grant::<grants::ManageServer>(db).await.unwrap();
            let before = Version::prepare(db, &grant).await.unwrap();
            let mut next = before.fields.clone();
            next.description = Some("Practice".to_owned());
            for change in [
                "UPDATE servers SET hide_members = 1 WHERE name = 'club'",
                "UPDATE servers SET hide_members = 0, password_hash = 'new hash' WHERE name = 'club'",
                "UPDATE servers SET password_hash = NULL, created_at = 2 WHERE name = 'club'",
            ] {
                sqlx::query(change).execute(db).await.unwrap();
                let mut edit = grant.editing(db).await.unwrap();
                assert!(matches!(
                    before.apply(&mut edit, &next, None).await,
                    Err(ApiError(StatusCode::CONFLICT, _, _))
                ));
                let description: Option<String> =
                    sqlx::query_scalar("SELECT description FROM servers WHERE name = 'club'")
                        .fetch_one(edit.conn())
                        .await
                        .unwrap();
                assert_eq!(description, None);
            }
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn channel_and_card_rights_are_decided_together_with_the_write() {
        for (state, temp) in each_db("settings_card_visibility").await {
            let db = &state.db;
            let channel = club(db).await;
            let viewer = mem_user("alex", false);
            let access = resolve_server(db, "club", Some(&viewer), &Proof::none())
                .await
                .unwrap();
            let grant = access.grant::<grants::ManageServer>(db).await.unwrap();
            let card = |revision: i64, blocks: serde_json::Value| {
                serde_json::from_value::<PreviewChange>(json!({
                    "revision": revision, "layout": {"v":1, "blocks":blocks}
                }))
                .unwrap()
            };
            let block = json!([{"kind":"channel", "audience":"members", "id":channel.to_string()}]);
            let first = card(0, block.clone()).prepare(db, &grant).await.unwrap();
            let mut edit = grant.editing(db).await.unwrap();
            assert_eq!(first.apply(&mut edit).await.unwrap(), 1);
            edit.commit().await.unwrap();

            let keep = card(1, block).prepare(db, &grant).await.unwrap();
            let replace = card(1, json!([])).prepare(db, &grant).await.unwrap();
            sqlx::query("INSERT INTO channel_perms(channel_id, subject, allow, deny) VALUES($1, 'u:alex', 0, $2)")
                .bind(channel).bind(rchat_perms::masks::VIEW as i64).execute(db).await.unwrap();
            let mut edit = grant.editing(db).await.unwrap();
            assert!(matches!(
                keep.apply(&mut edit).await,
                Err(ApiError(StatusCode::NOT_FOUND, _, _))
            ));
            assert!(matches!(
                replace.apply(&mut edit).await,
                Err(ApiError(StatusCode::CONFLICT, _, _))
            ));
            let revision: i64 =
                sqlx::query_scalar("SELECT revision FROM server_previews WHERE server = 'club'")
                    .fetch_one(edit.conn())
                    .await
                    .unwrap();
            assert_eq!(revision, 1);
            edit.commit().await.unwrap();
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn an_open_channel_does_not_keep_its_authority_after_a_visibility_change() {
        for (state, temp) in each_db("settings_channel").await {
            let db = &state.db;
            let id = club(db).await;
            let alex = mem_user("alex", false);
            let manager = ServerManager::open(db, "club", &alex).await.unwrap();
            let channel = resolve_channel(db, id, Some(&alex), &Proof::none())
                .await
                .unwrap();
            let mut edit = manager.grant().editing(db).await.unwrap();
            edit.channel(&channel).await.unwrap();
            edit.commit().await.unwrap();
            sqlx::query("INSERT INTO channel_perms(channel_id, subject, allow, deny) VALUES($1, 'u:alex', 0, $2)")
                .bind(id).bind(rchat_perms::masks::VIEW as i64).execute(db).await.unwrap();
            let mut edit = manager.grant().editing(db).await.unwrap();
            assert!(edit.channel(&channel).await.is_err());
            drop(edit);

            sqlx::query("DELETE FROM members WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            add_member(db, "club", "alex", 0, 0, 2).await;
            sqlx::query("DELETE FROM user_roles WHERE server = 'club'")
                .execute(db)
                .await
                .unwrap();
            assert!(manager.edit_uploads(db).await.is_err());
            temp.done(state).await;
        }
    }
}
