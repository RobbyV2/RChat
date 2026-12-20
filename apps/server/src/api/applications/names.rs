//! Application names share the site's look-alike rules. Reserve every reading in
//! the same transaction as the application so two simultaneous creates cannot race.
use super::*;
use crate::api::SettingsExt as _;
use crate::api::names::{STAFF_NAME, hidden_char, name_keys};
use crate::api::{ProfanityTarget, policy::Policy};

const RESERVED: &[&str] = &[
    STAFF_NAME,
    "staff",
    "admin",
    "moderator",
    "official",
    "verified",
    "support",
    "security",
    "system",
    "instance",
    "operator",
    "rchat",
];

pub(super) fn clean(raw: &str, brand: &crate::api::brand::Stored) -> Result<String, ApiError> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if !(2..=32).contains(&name.chars().count()) || raw.chars().any(hidden_char) {
        return Err(ApiError::invalid(
            "Choose a name with 2 to 32 visible characters",
            "name",
        ));
    }
    let keys = name_keys(&name);
    let reserved = RESERVED
        .iter()
        .copied()
        .chain([brand.instance_name.as_str(), brand.app()]);
    if keys.iter().any(String::is_empty)
        || reserved
            .flat_map(name_keys)
            .any(|word| !word.is_empty() && keys.iter().any(|key| key.contains(&word)))
    {
        return Err(ApiError::invalid(
            "Choose a name that cannot be mistaken for this site or its staff",
            "name",
        ));
    }
    Ok(name)
}

pub(super) async fn check(state: &AppState, raw: &str) -> Result<String, ApiError> {
    let name = clean(raw, &Policy::cached(&state.db).await.brand)?;
    Settings::cached(&state.db)
        .await
        .check_profanity(ProfanityTarget::Usernames, &name)?;
    Ok(name)
}

pub(super) async fn reserve(
    conn: &mut AnyConnection,
    id: &str,
    name: &str,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE application_name_keys SET held_until=$1 WHERE app_id=$2 AND held_until IS NULL",
    )
    .bind(now + 30 * 86400)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    for key in name_keys(name)
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
    {
        let changed=sqlx::query("INSERT INTO application_name_keys(key, app_id) VALUES($1,$2)
            ON CONFLICT(key) DO UPDATE SET app_id=excluded.app_id, held_until=NULL
            WHERE application_name_keys.app_id=excluded.app_id OR application_name_keys.held_until <= $3")
            .bind(key).bind(id).bind(now).execute(&mut *conn).await?;
        if changed.rows_affected() == 0 {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "An application already uses a similar name",
            ));
        }
    }
    Ok(())
}
