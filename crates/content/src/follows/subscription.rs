//! Admission limits and the current state of a channel subscription.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    NotAnnouncement,
    SourceDeleted,
    RemovedBySource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pause {
    SiteOff,
    SourceOff,
    DestinationOff,
    ChannelOff,
    NoOwner,
    OwnerCantSee,
    SourceRemoved,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Live,
    Paused(Pause),
    Ended(End),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerSees {
    Yes,
    No,
    Gone,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Inputs {
    pub ended: Option<End>,
    pub site: bool,
    pub follow_out: bool,
    pub follow_in_server: bool,
    pub follow_in_channel: bool,
    pub owner: OwnerSees,
    pub source_live: bool,
}

pub fn state(input: &Inputs) -> State {
    if let Some(end) = input.ended {
        return State::Ended(end);
    }
    let pauses = [
        (!input.site, Pause::SiteOff),
        (!input.follow_out, Pause::SourceOff),
        (!input.follow_in_server, Pause::DestinationOff),
        (!input.follow_in_channel, Pause::ChannelOff),
    ];
    if let Some((_, pause)) = pauses.into_iter().find(|(off, _)| *off) {
        return State::Paused(pause);
    }
    match input.owner {
        OwnerSees::Gone => State::Paused(Pause::NoOwner),
        OwnerSees::No => State::Paused(Pause::OwnerCantSee),
        OwnerSees::Yes if !input.source_live => State::Paused(Pause::SourceRemoved),
        OwnerSees::Yes => State::Live,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    Channel,
    Server,
    Followers,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Counts {
    pub channel: u32,
    pub server: u32,
    pub followers: u32,
}

#[derive(Clone, Copy, Deserialize)]
pub struct Limits {
    pub channel: u32,
    pub server: u32,
    pub followers: u32,
    pub channel_override: Option<u32>,
}

// A channel may lower its site's limit. Zero represents an unlimited limit.
pub fn channel_limit(site: u32, channel: Option<u32>) -> u32 {
    match (site, channel) {
        (0, Some(local)) => local,
        (_, None | Some(0)) => site,
        (_, Some(local)) => site.min(local),
    }
}

pub fn caps(counts: Counts, limits: Limits) -> Result<(), Cap> {
    let bounds = [
        (
            counts.channel,
            channel_limit(limits.channel, limits.channel_override),
            Cap::Channel,
        ),
        (counts.server, limits.server, Cap::Server),
        (counts.followers, limits.followers, Cap::Followers),
    ];
    for (count, limit, cap) in bounds {
        if limit > 0 && count >= limit {
            return Err(cap);
        }
    }
    Ok(())
}
