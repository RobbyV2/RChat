use super::{Actor, ApiError, App};
use crate::api::sealed;

pub(super) const SIZE: usize = 50;
pub(super) const MAX_BYTES: usize = 8 * 1024 * 1024;
const HOUR_MS: i64 = 3_600_000;

/// Only the final component of the binding is variable text, either a mark
/// kind or a canonical record id. Different lists use separate cursor keys.
pub(super) struct List<'a> {
    actor: &'a Actor,
    name: &'static str,
    binding: String,
}

impl<'a> List<'a> {
    pub(super) fn new(
        name: &'static str,
        app: &App,
        actor: &'a Actor,
        uid: i64,
        scope: &str,
    ) -> Self {
        Self {
            actor,
            name,
            binding: format!("{}/{}/{uid}/{scope}", app.id, app.revision),
        }
    }

    pub(super) fn before(&self, cursor: Option<&str>) -> Result<i64, ApiError> {
        let Some(raw) = cursor else {
            return Ok(i64::MAX);
        };
        let parts = sealed::open(&self.actor.pepper, self.name, &[&self.binding], raw, 2)?;
        let invalid = || ApiError::invalid("Invalid cursor", "cursor");
        let expires: i64 = parts[1].parse().map_err(|_| invalid())?;
        if expires <= self.actor.now {
            return Err(invalid());
        }
        parts[0].parse().map_err(|_| invalid())
    }

    pub(super) fn next(&self, position: i64) -> String {
        // Do not expose the shared table sequence, even by its digit count.
        sealed::seal(
            &self.actor.pepper,
            self.name,
            &[&self.binding],
            &[
                &format!("{position:019}"),
                &self.actor.now.saturating_add(HOUR_MS).to_string(),
            ],
        )
    }
}
