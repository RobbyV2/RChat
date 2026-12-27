use super::*;

/// Room-list moderators can act on plain members. Against another
/// moderator the server's hierarchy also applies, without staff bypass.
pub(crate) async fn check_target(
    state: &AppState,
    channel: &ResolvedChannel,
    user: &str,
    target: &str,
    require_seat: bool,
) -> Result<(), ApiError> {
    let server = channel.server();
    server.member()?;
    let id = channel.id();
    if crate::ws::is_guest(target)
        || (require_seat && !state.hub.in_room(server.name(), id, target))
    {
        return Err(conflict("This member is no longer in the room"));
    }
    if user == target {
        return Ok(());
    }
    if server.lite().creator.as_deref() == Some(target) {
        return Err(ApiError::perm(
            "You can't moderate the server owner",
            "rank",
        ));
    }
    let db = &state.db;
    let bits = server.member_perms(db, target).await?;
    if managed_for(db, server, target, bits).await?.contains(&id) {
        server
            .as_member()
            .as_ref()
            .unwrap_or(server)
            .require_moderate(db, target)
            .await?;
    }
    Ok(())
}
