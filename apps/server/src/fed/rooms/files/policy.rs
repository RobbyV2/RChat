//! Calls between holders carry no user session. Check the author against
//! the local projection and the current binding, including on later retries.
use super::*;
use rchat_access_policy::{Limit, Switch};

pub(super) async fn authorize(
    state: &AppState,
    tx: &mut AnyConnection,
    row: &sqlx::any::AnyRow,
) -> Result<(), ApiError> {
    let room = Room {
        id: row.try_get("room")?,
        home: row.try_get("home")?,
        original: row.try_get("original")?,
        server: row.try_get("server")?,
        owner: row.try_get("owner_ik")?,
        peer: row.try_get("host")?,
    };
    let door: String = row.try_get("door")?;
    let name: String = row.try_get("member")?;
    // The SQL lookup already skips hidden duplicates before picking a
    // carrier. Recheck the chosen event through the moderation gate too.
    let event: String = row.try_get("event")?;
    if !hidden::file_visible(tx, &room.id, &event).await? {
        return Err(not_found());
    }
    sharing::supported(tx, &room.server).await?;
    member(tx, &room.server, &name, state.clock.unix()).await?;
    if row.try_get::<i64, _>("local_event")? == 1 {
        if door != here(state)? {
            return Err(not_found());
        }
        local_account(tx, &room, &name).await?;
    } else if room.local_home() {
        let peer = peers::origin(&door).ok_or_else(not_found)?;
        let user = name
            .strip_suffix(&format!("@{door}"))
            .ok_or_else(not_found)?;
        if protocol::enrolled(state, tx, &room, &peer, user).await? != name {
            return Err(not_found());
        }
        // Revoking the speaking door also revokes its outstanding pulls.
        sqlx::query(links!(
            "SELECT 1 FROM links WHERE room=$1 AND host=$2 AND state='live'"
        ))
        .bind(&room.id)
        .bind(door)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found)?;
    } else if door != room.home {
        holders::require_source(tx, &room.id, &door).await?;
    }
    Ok(())
}

pub(super) async fn settings(tx: &mut AnyConnection) -> Result<Settings, ApiError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(api::controls::ROWS_SQL.as_str()))
        .fetch_all(tx)
        .await?;
    Ok(Settings::read_rows(&rows))
}

// A shared room currently requires no place overrides. The gate rejects
// changes to those defaults, text-only channels and any seal requirement.
// Receiver policy is evaluated separately from structural wire validation.
pub(super) async fn check(
    state: &AppState,
    tx: &mut AnyConnection,
    author: &str,
    file: &Attachment,
) -> Result<Settings, ApiError> {
    let mut site = settings(tx).await?;
    let account = api::access_profiles::policy_in(tx, author, &site, Some(&state.limits)).await?;
    site.asset_uploads = account.enabled(Switch::Uploads);
    site.profanity_filter |= account.enabled(Switch::ProfanityFilter);
    let max = state
        .limits
        .upload_bytes()
        .min((account.limit(Limit::Upload) as usize).saturating_mul(1 << 20));
    if file.size > max as u64 {
        return Err(media::too_large(max));
    }
    if site.text_only()
        || file.name != media::clean_filename(&file.name)
        || file.mime != media::clean_mime(&file.mime)
    {
        return Err(not_found());
    }
    let switches = Switches::site(&site);
    switches.on::<AssetUploads>()?;
    switches.on::<Attachments>()?;
    site.check_profanity(api::ProfanityTarget::FileNames, &file.name)?;
    if api::alt_text::clean_alt(&site, file.alt.as_deref(), true)? != file.alt {
        return Err(not_found());
    }
    Ok(site)
}
