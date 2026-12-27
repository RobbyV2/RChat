use super::*;
use crate::api::SettingsExt as _;
use crate::api::access::switches::On;
use crate::api::admin::SiteAdmin;
use crate::api::{ProfanityTarget, Settings, check_profanity};
use rchat_settings::features::VanityLinks;

/// The custom code to use for a server's public invite link.
#[derive(Deserialize, ToSchema)]
pub struct CustomCode {
    /// Three to 32 letters, digits and single internal dashes.
    code: String,
    /// Send zero to ask before restoring an old code, then its id to confirm it.
    reuse_id: Option<i64>,
}

fn blocked(patterns: &str, code: &str) -> bool {
    patterns
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .any(|rule| {
            let rule = rule.to_ascii_lowercase();
            match rule.strip_suffix('*') {
                Some(prefix) => code.starts_with(prefix),
                None => code == rule,
            }
        })
}

/// Set the server's custom invite code
///
/// Requires Manage server and the Custom invite links site switch. Each code belongs to one
/// server on the site. A new code replaces the server link and ends grants issued through the
/// old link. Invite, password and name servers can set codes; a closed or built-in server cannot.
#[utoipa::path(put, path="/api/v1/servers/{name}/invite/code", tag="Servers",
    params(("name"=String,Path,description="Server name, case-insensitive")), request_body=CustomCode,
    responses((status=200,description="The new server link",body=InviteLinkInfo),
              (status=400,description="Invalid code or a closed server",body=ApiErrorBody),
              (status=401,description="Sign-in required",body=ApiErrorBody),
              (status=403,description="Manage server required, or the built-in server",body=ApiErrorBody),
              (status=404,description="Unknown server or custom invite links are off",body=ApiErrorBody),
              (status=409,description="That code is taken or blocked, or reuse_id requested confirmation",body=ApiErrorBody),
              (status=429,description="Too many changes",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn set_invite_code(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<CustomCode>,
) -> Result<Json<InviteLinkInfo>, ApiError> {
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let actor = access
        .grant::<grants::ManageServer>(&state.db)
        .await?
        .actor()
        .clone();
    change(&state, &access, &user, actor, Some(&req), None)
        .await
        .map(Json)
}

/// Remove the server's custom invite code
///
/// Requires Manage server. Name servers return to their name link; password and invite servers
/// receive a random code. A link that already uses the default is kept.
#[utoipa::path(delete, path="/api/v1/servers/{name}/invite/code", tag="Servers",
    params(("name"=String,Path,description="Server name, case-insensitive")),
    responses((status=200,description="The default server link",body=InviteLinkInfo),
              (status=400,description="This server is closed",body=ApiErrorBody),
              (status=401,description="Sign-in required",body=ApiErrorBody),
              (status=403,description="Manage server required, or the built-in server",body=ApiErrorBody),
              (status=404,description="Unknown server or custom invite links are off",body=ApiErrorBody),
              (status=429,description="Too many changes",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn remove_invite_code(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<InviteLinkInfo>, ApiError> {
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let actor = access
        .grant::<grants::ManageServer>(&state.db)
        .await?
        .actor()
        .clone();
    change(&state, &access, &user, actor, None, None)
        .await
        .map(Json)
}

/// Assign an invite code to a server
///
/// Site admins can assign a blocked code to one server. The format, profanity filter, site
/// switch and uniqueness still apply. Writes a staff invite-code event in the instance audit log.
#[utoipa::path(put, path="/api/v1/admin/servers/{name}/invite_code", tag="Admin",
    params(("name"=String,Path,description="Server name, case-insensitive")), request_body=CustomCode,
    responses((status=200,description="The assigned link",body=InviteLinkInfo),
              (status=400,description="Invalid code or a closed server",body=ApiErrorBody),
              (status=403,description="The built-in server",body=ApiErrorBody),
              (status=404,description="Unknown server, site admin required, or custom links are off",body=ApiErrorBody),
              (status=409,description="Code is taken or reuse_id requested confirmation",body=ApiErrorBody),
              (status=429,description="Too many changes",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn admin_set_invite_code(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<CustomCode>,
) -> Result<Json<InviteLinkInfo>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let user = admin.user();
    let access = resolve_server(&state.db, &name, Some(user), &Proof::none()).await?;
    change(
        &state,
        &access,
        user,
        Actor::staff(admin.staff()),
        Some(&req),
        Some(&admin),
    )
    .await
    .map(Json)
}

async fn change(
    state: &AppState,
    access: &ServerAccess,
    user: &User,
    actor: Actor,
    raw: Option<&CustomCode>,
    admin: Option<&SiteAdmin>,
) -> Result<InviteLinkInfo, ApiError> {
    let db = &state.db;
    let server = access.name();
    guard_rchat(db, server).await?;
    let settings = Settings::cached(db).await;
    let _custom = On::<VanityLinks>::at_site(&settings).ok_or_else(|| {
        ApiError::off_site(
            StatusCode::NOT_FOUND,
            "Custom invite links are turned off on this site",
            &rchat_settings::items::FEATURE_VANITY_LINKS,
        )
    })?;
    rare::check(state, Rare::ServerPassword, Some(user))?;
    let code = raw
        .map(|req| rchat_place::invites::custom_code(&req.code))
        .transpose()
        .map_err(|why| ApiError::invalid(why.text(), "code"))?;
    let mut new = match &code {
        Some(code) => {
            check_profanity(db, ProfanityTarget::ServerNames, code).await?;
            if access.is_permanent_password(db, code).await? {
                return Err(code_taken());
            }
            Some(NewLink::custom(db, access.key(), code.clone()).await?)
        }
        None => None,
    };
    // Random replacements computed under the lock can use the cached instance pepper on a single-connection pool.
    if new.is_none() {
        crate::db::pepper(db).await?;
    }
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let (stored, hash): (Option<String>, Option<String>) =
        sqlx::query_as("SELECT join_mode,password_hash FROM servers WHERE name=$1")
            .bind(server)
            .fetch_one(&mut *tx)
            .await?;
    let mode = match crate::api::join_modes::join_mode_of(stored.as_deref(), hash.as_deref()) {
        Some(mode) => mode,
        None => crate::api::join_modes::legacy_mode(
            crate::db::invites::has_live_extra(&mut *tx, access.key(), state.clock.unix()).await?,
        ),
    };
    if mode == JoinMode::Closed {
        return Err(ApiError::invalid(CLOSED, "join_mode"));
    }
    let before = standing_link_on(&mut tx, access.key(), mode).await?;
    if let Some(link) = before.as_ref()
        && ((link.custom && code.as_deref() == Some(&link.code))
            || (!link.custom && code.is_none()))
    {
        return Ok(link.clone());
    }
    if let Some(link) = &new {
        if admin.is_none() {
            let list: Option<String> =
                sqlx::query_scalar("SELECT value FROM settings WHERE key='vanity_codes_blocked'")
                    .fetch_optional(&mut *tx)
                    .await?;
            if blocked(list.as_deref().unwrap_or_default(), &link.code) {
                return Err(code_taken());
            }
        }
    } else if mode != JoinMode::Name {
        new = Some(NewLink::make(db, server).await?);
    }
    let t = state.clock.unix();
    if let Some(link) = &new
        && link.custom
    {
        link.identity
            .restore(
                &mut tx,
                access.key(),
                identity::Purpose::Standing,
                raw.and_then(|req| req.reuse_id),
                t,
            )
            .await?;
    }
    rare::take(state, Rare::ServerPassword, Some(user))?;
    let old = end_standing(&mut tx, access.key(), &actor, t).await?;
    let (after, id) = match &mut new {
        Some(link) => {
            let id = link
                .insert(db, &mut tx, &state.limits, access.key(), actor.named(), t)
                .await?
                .ok_or_else(|| full(false, state.limits.server_invites_live))?;
            (link.info(), Some(id))
        }
        None => (name_link(server), None),
    };
    audit::record(
        &mut tx,
        Entry::new(server, &actor, Action::InviteCode)
            .details(Details::new().set("before", old).set("after", id)),
    )
    .await?;
    if let Some(admin) = admin {
        crate::api::instance_audit::record_in(
            &mut tx,
            &admin.user().username,
            "staff.invite_code",
            Some(server),
            serde_json::json!({"before":old,"after":id}),
            t,
        )
        .await?;
    }
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: access.lite().clone(),
    });
    Ok(after)
}
