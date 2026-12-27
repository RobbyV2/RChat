//! Hosted moderation requirements. They take effect immediately and never add a site setup step.
use super::*;

pub(super) async fn check_codes(
    conn: &mut AnyConnection,
    user: &User,
    field: &str,
) -> Result<(), ApiError> {
    let enrolled: Option<i64> = sqlx::query_scalar("SELECT totp_at FROM users WHERE username=$1")
        .bind(&user.username)
        .fetch_one(conn)
        .await?;
    if enrolled.is_none() {
        return Err(ApiError::invalid(
            "Turn on two-factor for your own account first",
            field,
        ));
    }
    Ok(())
}

pub(super) async fn server_rule(
    conn: &mut AnyConnection,
    server: &str,
    user: &User,
    actor: &audit::Actor,
    on: bool,
) -> Result<(), ApiError> {
    let row = sqlx::query("SELECT mod_totp, display_name FROM servers WHERE name=$1")
        .bind(server)
        .fetch_one(&mut *conn)
        .await?;
    let before = row.try_get::<i64, _>(0)? != 0;
    if before == on {
        return Ok(());
    }
    crate::fed::rooms::require_mutable(conn, server).await?;
    if on {
        check_codes(conn, user, "mod_totp").await?;
    }
    sqlx::query("UPDATE servers SET mod_totp=$1 WHERE name=$2")
        .bind(i64::from(on))
        .bind(server)
        .execute(&mut *conn)
        .await?;
    audit::record(
        conn,
        Entry::new(server, actor, audit::Action::ServerModTotp)
            .target(Target::server(&row.try_get::<String, _>(1)?))
            .details(Details::new().change("mod_totp", before, on)),
    )
    .await?;
    Ok(())
}

pub(super) async fn record_role(
    conn: &mut AnyConnection,
    server: &str,
    actor: &audit::Actor,
    id: i64,
    name: &str,
    on: bool,
) -> Result<(), ApiError> {
    audit::record(
        conn,
        Entry::new(server, actor, audit::Action::RoleRequiresTotp)
            .target(Target::with_id(TargetKind::Role, id, Some(name)))
            .details(Details::new().change("requires_totp", !on, on)),
    )
    .await?;
    Ok(())
}

/// The only edit available outside ordinary grants. Recheck ownership under lock and
/// never pass this authority on to any of the general settings or role editing paths.
async fn creator_lock(
    state: &AppState,
    access: &ServerAccess,
    user: &User,
) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    lock_server(&mut tx, access.name()).await?;
    let owned = sqlx::query("SELECT 1 FROM servers WHERE name=$1 AND creator=$2 AND COALESCE(password_hash,'') <> '!purging'")
        .bind(access.name()).bind(&user.username).fetch_optional(&mut *tx).await?;
    if owned.is_none() {
        return Err(ApiError::perm("Missing permission", "creator"));
    }
    Ok(tx)
}

pub(super) async fn turn_off_server(
    state: &AppState,
    access: &ServerAccess,
    user: &User,
) -> Result<Json<ServerUpdated>, ApiError> {
    let mut tx = creator_lock(state, access, user).await?;
    let key = access.name();
    server_rule(&mut tx, key, user, &access.own_act(&user.username), false).await?;
    let kept = other_members(&mut tx, key, &user.username).await?;
    tx.commit().await?;
    let server = resolve_server(&state.db, key, Some(user), &Proof::none())
        .await?
        .lite()
        .clone();
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: server.clone(),
    });
    Ok(Json(ServerUpdated {
        server,
        kept,
        removed: 0,
    }))
}

pub(super) async fn turn_off_role(
    state: &AppState,
    access: &ServerAccess,
    user: &User,
    id: i64,
) -> Result<Json<Role>, ApiError> {
    let mut tx = creator_lock(state, access, user).await?;
    let key = access.name();
    let row = sqlx::query("SELECT perms, requires_totp FROM roles WHERE id=$1 AND server=$2")
        .bind(id)
        .bind(key)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| crate::api::access::missing(crate::api::access::Missing::Role))?;
    if row.try_get::<i64, _>(1)? != 0 {
        let (role, name, _, _) =
            lock_role_version(&mut tx, access.key(), id, row.try_get(0)?, None).await?;
        roles::set_flag(&mut tx, &role, roles::Flag::RequiresTotp, false).await?;
        record_role(
            &mut tx,
            key,
            &access.own_act(&user.username),
            id,
            &name,
            false,
        )
        .await?;
    }
    let role = role_by_id(&mut *tx, id).await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::RolesChanged {
        server: key.to_string(),
    });
    Ok(Json(role))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::ReasonKind;
    use crate::api::access::plain_member_perms;
    use crate::api::test_util::{add_member, each_db, mem_user};
    use serde_json::{Value, json};

    fn alice() -> Authed {
        Authed(mem_user("alice", false))
    }
    async fn server(state: &AppState, body: Value) -> Result<Json<ServerUpdated>, ApiError> {
        update_server(
            State(state.clone()),
            alice(),
            Path("club".into()),
            Json(serde_json::from_value(body).expect("patch")),
        )
        .await
    }
    async fn role(state: &AppState, id: i64, body: Value) -> Result<Json<Role>, ApiError> {
        update_role(
            State(state.clone()),
            alice(),
            Path(("club".into(), id)),
            Json(serde_json::from_value(body).expect("patch")),
        )
        .await
    }
    async fn missing(state: &AppState, user: &str) -> Result<Vec<String>, ApiError> {
        moderators_without_two_factor(
            State(state.clone()),
            Authed(mem_user(user, false)),
            Path("club".into()),
        )
        .await
        .map(|Json(users)| users)
    }
    async fn check_kick(db: &Db, user: &User, blocked: Option<&str>) {
        let access = resolve_server(db, "club", Some(user), &Proof::none())
            .await
            .expect("member");
        let result = access.grant::<grants::Kick>(db).await;
        match blocked {
            Some(control) => {
                let err = result.err().expect("blocked");
                assert_eq!(err.status(), StatusCode::FORBIDDEN);
                assert_eq!(err.1, "Missing permission");
                let reason = err.reason().expect("reason");
                assert_eq!(reason.kind, ReasonKind::OffServer);
                assert_eq!(reason.control.as_deref(), Some(control));
            }
            None => assert!(result.is_ok()),
        }
    }

    #[tokio::test]
    async fn moderator_rules_are_private_immediate_and_reversible() {
        for (state, temp) in each_db("moderator_codes").await {
            let db = &state.db;
            for user in ["alice", "bob", "carol", "devon"] {
                crate::db::NewUser::plain(user).add(db).await;
            }
            let Json(created) = create_server(
                State(state.clone()),
                alice(),
                Json(CreateServerReq {
                    name: "club".into(),
                    password: None,
                    options: ServerOptions::default(),
                }),
            )
            .await
            .expect("club");
            assert!(!created.server.mod_totp);
            add_member(db, "club", "bob", 1, Perm::BanMembers as i64, 1).await;
            add_member(db, "club", "carol", 0, 0, 1).await;
            add_member(db, "club", "devon", 0, 0, 1).await;
            let Json(created) = create_role(
                State(state.clone()),
                alice(),
                Path("club".into()),
                Json(RoleReq {
                    name: "Moderators".into(),
                    color: "#ffffff".into(),
                    perms: Perm::Kick as i64,
                    mentionable: false,
                    requires_totp: false,
                }),
            )
            .await
            .expect("role");
            let id = created.id;
            assert!(!created.requires_totp);
            sqlx::query(
                "INSERT INTO user_roles(server,username,role_id) VALUES('club','carol',$1)",
            )
            .bind(id)
            .execute(db)
            .await
            .expect("role membership");
            let mut carol = mem_user("carol", false);
            check_kick(db, &carol, None).await;
            for refused in [
                server(&state, json!({"mod_totp":true})).await.err(),
                role(&state, id, json!({"requires_totp":true})).await.err(),
            ] {
                let e = refused.expect("no codes");
                assert_eq!(e.status(), StatusCode::BAD_REQUEST);
                assert_eq!(e.1, "Turn on two-factor for your own account first");
            }
            sqlx::query("UPDATE users SET totp_at=1 WHERE username='alice'")
                .execute(db)
                .await
                .expect("enroll");
            assert_eq!(
                missing(&state, "alice").await.expect("admin"),
                ["bob", "carol"]
            );
            assert!(missing(&state, "bob").await.is_err());
            assert!(missing(&state, "carol").await.is_err());
            assert!(
                role(&state, id, json!({"requires_totp":true}))
                    .await
                    .expect("require")
                    .0
                    .requires_totp
            );
            check_kick(db, &carol, Some("role.requires_totp")).await;
            let access = resolve_server(db, "club", Some(&carol), &Proof::none())
                .await
                .expect("access");
            let detail = server_detail(db, &state.hub, &access, state.clock.unix())
                .await
                .expect("detail");
            assert_eq!(detail.my_role_ids, [id]);
            assert_eq!(detail.moderation_masked, Perm::Kick as i64);
            assert_eq!(detail.my_perms & Perm::Kick as i64, 0);
            assert!(
                detail
                    .channels
                    .iter()
                    .any(|c| c.my_perms.unwrap_or(0) & masks::SEND as i64 != 0)
            );
            carol.sso_two_factor = Some(rchat_identity::signin::SsoMode::Amr);
            check_kick(db, &carol, None).await;
            assert_eq!(
                plain_member_perms(db, "club", "carol")
                    .await
                    .expect("background"),
                0
            );
            carol.sso_two_factor = None;
            let _ = role(&state, id, json!({"requires_totp":false}))
                .await
                .expect("remove requirement");
            let _ = server(&state, json!({"mod_totp":true}))
                .await
                .expect("require");
            check_kick(db, &carol, Some("mod_totp")).await;
            assert_eq!(
                plain_member_perms(db, "club", "bob").await.expect("admin"),
                0
            );
            sqlx::query("UPDATE users SET totp_at=1 WHERE username='carol'")
                .execute(db)
                .await
                .expect("enroll");
            check_kick(db, &carol, None).await;
            let _ = role(&state, id, json!({"requires_totp":true}))
                .await
                .expect("require again");
            sqlx::query("UPDATE users SET totp_at=NULL WHERE username='alice'")
                .execute(db)
                .await
                .expect("reset");
            check_kick(db, &alice().0, Some("mod_totp")).await;
            assert!(
                server(&state, json!({"mod_totp":false,"description":"other edit"}))
                    .await
                    .is_err()
            );
            assert!(
                role(
                    &state,
                    id,
                    json!({"requires_totp":false,"name":"other edit"})
                )
                .await
                .is_err()
            );
            assert!(
                !role(&state, id, json!({"requires_totp":false}))
                    .await
                    .expect("creator")
                    .0
                    .requires_totp
            );
            assert!(
                !server(&state, json!({"mod_totp":false}))
                    .await
                    .expect("creator")
                    .0
                    .server
                    .mod_totp
            );
            check_kick(db, &alice().0, None).await;
            let audit: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE server='club' AND action IN ('server.mod_totp','role.requires_totp')")
                .fetch_one(db).await.expect("audit");
            assert_eq!(audit, 6);
            temp.done(state).await;
        }
    }
}
