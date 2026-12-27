//! The owner signs category headers, separators and channel placement.
//! A room uses stable short ids. The ordinary hosted layout, including
//! permission synchronization flags, is the projection on each holder.
use super::*;
use api::categories as hosted;
use std::collections::BTreeMap;

mod layout;
mod projection;
use layout::{Change, Layout};

#[must_use = "finish the room layout before committing the hosted write"]
pub(crate) struct Edit(Option<(Room, Layout)>);

pub(crate) async fn begin(
    state: &AppState,
    tx: &mut AnyConnection,
    server: &str,
    user: &User,
) -> Result<Edit, ApiError> {
    let Some((room, ik)) = roles::acting(state, tx, server, user).await? else {
        return Ok(Edit(None));
    };
    if ik != room.owner
        || access::ranks::rank_in(tx, server, &user.username)
            .await?
            .tier
            != rchat_perms::hier::Tier::Owner
    {
        return Err(not_found());
    }
    roles::check(tx, &room).await?;
    let before = Layout::signed(tx, &room).await?;
    if Layout::hosted(tx, &room, false).await? != before {
        return Err(unsupported());
    }
    Ok(Edit(Some((room, before))))
}

impl Edit {
    pub(crate) async fn finish(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<(), ApiError> {
        if let Some((room, before)) = self.0 {
            publish(state, tx, &room, before).await?;
        }
        Ok(())
    }
}

/// At first sharing every category and separator needs a binding. Later
/// edits compare the same effective ACL against the newly written rows,
/// including moves made by a channel creation or deletion.
pub(super) async fn sync(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
) -> Result<(), ApiError> {
    if !room.local_home() {
        return Err(not_found());
    }
    let before = Layout::signed(tx, room).await?;
    publish(state, tx, room, before).await
}

async fn publish(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    before: Layout,
) -> Result<(), ApiError> {
    let desired = Layout::hosted(tx, room, true).await?;
    if before == desired {
        return Ok(());
    }
    for change in desired.changes(&before)? {
        Box::pin(sign(
            state,
            tx,
            room,
            &room.owner,
            change.kind,
            change.body,
            None,
            state.clock.unix_ms(),
        ))
        .await?;
    }
    if Layout::signed(tx, room).await? != desired {
        return Err(unsupported());
    }
    Ok(())
}

pub(super) fn validate(event: &Event) -> Result<(), ApiError> {
    Change::incoming(event).map(|_| ())
}

/// The verified checkpoint is complete before any of its layout rows
/// appear. Local channel ids already exist at this point.
pub(super) async fn install(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    settings: &Settings,
) -> Result<(), ApiError> {
    let desired = Layout::signed(tx, room).await?;
    let before = Layout::hosted(tx, room, false).await?;
    desired.project(state, tx, room, settings, &before).await
}

pub(super) struct Applied {
    before: api::ChannelLayout,
    after: api::ChannelLayout,
}

impl Applied {
    pub(super) fn announce(self, state: &AppState, server: &str) {
        hosted::announce(state, server, self.after, None, Some(self.before));
    }
}

pub(super) async fn receive(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    settings: &Settings,
) -> Result<Applied, ApiError> {
    if room.local_home() || event.field("a") != room.owner {
        return Err(not_found());
    }
    let change = Change::incoming(event)?;
    let before = hosted::load_layout(tx, &room.server)
        .await?
        .ok_or_else(not_found)?;
    let prior = Layout::hosted(tx, room, false).await?;
    append(tx, room, event, false, None).await?;
    let desired = Layout::signed(tx, room).await?;
    // Derive the change from the evaluator, not merely a well-formed wire.
    // A split reorder may have equal positions until the next update.
    let changes = desired.changes(&prior)?;
    if changes.as_slice() != [change] {
        return Err(invalid());
    }
    desired.project(state, tx, room, settings, &prior).await?;
    if !hosted::bump(tx, &room.server, None).await? {
        return Err(not_found());
    }
    let after = hosted::load_layout(tx, &room.server)
        .await?
        .ok_or_else(not_found)?;
    Ok(Applied { before, after })
}

#[cfg(test)]
mod tests;
