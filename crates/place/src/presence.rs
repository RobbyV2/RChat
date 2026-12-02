//! Whether a connected member shows online in a place, from the place's own rule, the member's
//! choice there and their account-wide choice.

use serde::{Deserialize, Serialize};

/// A member's choice for one place: `default` follows their account-wide Appear offline setting,
/// `online` shows them while connected, `offline` hides them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = PresenceChoice))]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    #[default]
    Default,
    Online,
    Offline,
}

impl Choice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Choice::Default => "default",
            Choice::Online => "online",
            Choice::Offline => "offline",
        }
    }

    pub fn parse(stored: &str) -> Option<Choice> {
        match stored {
            "default" => Some(Choice::Default),
            "online" => Some(Choice::Online),
            "offline" => Some(Choice::Offline),
            _ => None,
        }
    }
}

/// How a place shows one connected member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Showing {
    /// As their account-wide setting says.
    Account,
    /// Online whenever they are connected.
    Always,
    /// Never online.
    Never,
}

impl Showing {
    pub const fn as_str(self) -> &'static str {
        match self {
            Showing::Account => "account",
            Showing::Always => "always",
            Showing::Never => "never",
        }
    }
}

/// How a place shows a member with `choice`. A place whose members cannot appear offline
/// (`can_hide` false) shows every connected member, whatever they chose.
pub const fn showing(can_hide: bool, choice: Choice) -> Showing {
    match (can_hide, choice) {
        (false, _) | (true, Choice::Online) => Showing::Always,
        (true, Choice::Offline) => Showing::Never,
        (true, Choice::Default) => Showing::Account,
    }
}

/// Whether a connected member shows online where they are shown as `showing`.
pub const fn shown(showing: Showing, appear_offline: bool) -> bool {
    match showing {
        Showing::Always => true,
        Showing::Never => false,
        Showing::Account => !appear_offline,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_without_hiding_shows_every_connected_member() {
        for choice in [Choice::Default, Choice::Online, Choice::Offline] {
            assert_eq!(showing(false, choice), Showing::Always);
            assert!(shown(showing(false, choice), true));
        }
    }

    #[test]
    fn a_choice_wins_over_the_account_setting_where_hiding_is_allowed() {
        assert!(shown(showing(true, Choice::Online), true));
        assert!(!shown(showing(true, Choice::Offline), false));
        assert!(shown(showing(true, Choice::Default), false));
        assert!(!shown(showing(true, Choice::Default), true));
    }

    #[test]
    fn choices_keep_their_stored_names() {
        for choice in [Choice::Default, Choice::Online, Choice::Offline] {
            assert_eq!(Choice::parse(choice.as_str()), Some(choice));
            assert_eq!(
                serde_json::to_string(&choice).expect("json"),
                format!("\"{}\"", choice.as_str())
            );
        }
        assert_eq!(Choice::parse("away"), None);
    }
}
