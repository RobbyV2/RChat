//! A server's about: a short description and how its icon is drawn.

use crate::api::auth::clean_multiline;
use crate::api::{ApiError, ProfanityTarget, check_profanity};
use crate::db::Db;

/// Most characters (code points) a server description holds.
pub const ABOUT_MAX: usize = 300;

pub use rchat_wire::IconKind;

/// A description as it is stored: trimmed, control characters other than newlines dropped,
/// runs of 3 or more newlines cut to 2, at most `ABOUT_MAX` characters, checked by the
/// profanity filter (`server_names` target). Blank clears it.
pub async fn clean_description(db: &Db, text: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(text) = clean_multiline(text.unwrap_or(""), ABOUT_MAX, "Description")? else {
        return Ok(None);
    };
    check_profanity(db, ProfanityTarget::ServerNames, &text).await?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests;
