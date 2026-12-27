//! Make independent copies under the forwarder's upload policy and budget.
//! Only signed file metadata and verified file bytes cross the boundary.
use rchat_fed::pb::SnapshotCore;
use rchat_settings::features::AssetUploads;

use crate::{
    api::{
        ApiError, ProfanityTarget, SettingsExt as _, access::switches::Switches,
        access_profiles::content, letters::mixed::files, media,
    },
    db::User,
    infrastructure::stores,
    state::AppState,
};

pub(crate) async fn copies(
    state: &AppState,
    user: &User,
    selection: &[(String, SnapshotCore)],
) -> Result<Vec<String>, ApiError> {
    if selection.iter().all(|(_, s)| s.files.is_empty()) {
        return Ok(Vec::new());
    }
    let charge = media::Charge::own(&user.username);
    let rules = content::upload(state, charge, media::budget()).await?;
    let switches = Switches::site(&rules.settings);
    let uploads = switches.on::<AssetUploads>()?;
    let mut tokens = Vec::new();
    for (cid, snapshot) in selection {
        for (ord, f) in snapshot.files.iter().enumerate() {
            if f.size > rules.max as u64 {
                return Err(media::too_large(rules.max));
            }
            rules
                .settings
                .check_profanity(ProfanityTarget::FileNames, &f.name)?;
            media::check_budget(&state.db, charge, f.size, rules.budget, state.clock.unix())
                .await?;
            let slot = media::reading_slot(&state.db, &user.username)?;
            let held = media::reserve(slot, Some(f.size), rules.max, true).await?;
            let data = files::download(state, user, cid, &snapshot.source, ord as i64).await?;
            // A snapshot preserves the verified source bytes. Never silently
            // substitute a file whose size or hash differs from its signed core.
            if data.len() as u64 != f.size || !files::valid_hash(&data, &hex::encode(&f.sha256)) {
                return Err(ApiError::invalid("A selected attachment changed.", "files"));
            }
            let stored = media::stored::Details::Keep
                .stored(held.filled(data)?)
                .await?;
            let (placement, stored) = stores::prepare(
                &state.db,
                None,
                rchat_placement::Class::Attachment,
                Default::default(),
                false,
                rules.max,
                stored,
            )
            .await?;
            let (token, _) = media::save_within(
                state,
                &uploads,
                &placement,
                None,
                &f.name,
                &f.mime,
                &stored,
                &user.username,
                charge,
                rules.budget,
                None,
            )
            .await?;
            tokens.push(token);
        }
    }
    Ok(tokens)
}
