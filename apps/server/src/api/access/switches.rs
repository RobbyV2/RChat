//! Feature switches in a place: the registry's rule applied to the site's settings and the
//! place's choices, and the values that say a feature is on there. Only the gate makes a
//! `Switches` (`ServerAccess::switches`, `ResolvedChannel::switches`, `DmWrite::switches`,
//! `Switches::site`), and only `Switches` makes an `On`.

use std::collections::BTreeMap;
use std::marker::PhantomData;

use axum::http::StatusCode;
use rchat_settings::features::{
    self as fs, ALL, Choice, FeatureSwitch, Level, Link, OffAt, State, Switch,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::api::profiles::ProfilesMode;
use crate::api::{ApiError, Settings};

/// One explicit choice of a server or channel: a feature turned on or off there. A feature
/// without a choice follows its default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FeatureChoice {
    /// The feature's key (`attachments`, `calls`, ...).
    pub key: String,
    /// Whether the place turned it on (`true`) or off (`false`).
    pub on: bool,
}

/// The features turned on or off in a place, by key. Keys the place has no level for are
/// refused.
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct FeaturesPatch {
    /// The features to change, by key: `true` turns one on, `false` off.
    #[schema(example = json!({"attachments": false}))]
    pub features: BTreeMap<String, bool>,
}

/// A place's explicit feature choices, after a change.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PlaceFeatures {
    /// The place's explicit choices; a feature not listed follows its default.
    pub features: Vec<FeatureChoice>,
}

/// Choices by ordinal in the registry; keys this build does not know are left out.
pub(crate) fn choices(list: &[FeatureChoice]) -> Vec<Choice> {
    let mut out = vec![Choice::Unset; ALL.len()];
    for c in list {
        if let Some(f) = fs::by_key(&c.key) {
            out[f.ordinal()] = Choice::of(c.on);
        }
    }
    out
}

/// A server's choices of its linked features, read from their own columns.
pub(crate) fn linked(
    profiles: ProfilesMode,
    guest_chat: bool,
    guest_voice: bool,
    hide_members: bool,
) -> Vec<FeatureChoice> {
    ALL.iter()
        .filter_map(|f| match f.server {
            Level::Linked(link) => Some(FeatureChoice {
                key: f.key.to_string(),
                on: match link {
                    Link::ProfilesModeOff => profiles != ProfilesMode::Off,
                    Link::MemberListVisible => !hide_members,
                    Link::GuestChatOptIn => guest_chat,
                    Link::GuestVoiceOptIn => guest_voice,
                },
            }),
            Level::No | Level::Rows { default_on: _ } => None,
        })
        .collect()
}

/// The feature states of one place, as the gate decided them.
pub struct Switches {
    site: Settings,
    server: Option<Vec<Choice>>,
    channel: Option<Vec<Choice>>,
    text_only: bool,
}

/// The decision that the feature `F` is on in a place. It borrows the place's `Switches`, so it
/// cannot outlive the request that made them.
pub struct On<'a, F: Switch> {
    _at: PhantomData<(&'a Switches, F)>,
}

impl Switches {
    pub(in crate::api::access) fn of(
        settings: &Settings,
        server: Option<&[FeatureChoice]>,
        channel: Option<&[FeatureChoice]>,
        text_only: bool,
    ) -> Switches {
        Switches {
            site: *settings,
            server: server.map(choices),
            channel: channel.map(choices),
            text_only: text_only && channel.is_some(),
        }
    }

    /// The site's switches alone, for what happens outside any place.
    pub fn site(settings: &Settings) -> Switches {
        Switches::of(settings, None, None, false)
    }

    fn state_of(&self, f: &FeatureSwitch) -> State {
        fs::state_for(
            f,
            |at, feature| match at {
                OffAt::Site => Some(Choice::of(self.site.feature_on(feature).unwrap_or(false))),
                OffAt::Server => self
                    .server
                    .as_ref()
                    .map(|choices| choices[feature.ordinal()]),
                OffAt::Channel => self
                    .channel
                    .as_ref()
                    .map(|choices| choices[feature.ordinal()]),
            },
            self.text_only,
        )
    }

    pub(crate) fn server_search(&self) -> Result<On<'_, fs::ServerSearch>, crate::api::ApiError> {
        self.part::<fs::ServerSearch>().ok_or_else(|| {
            crate::api::policy::refused(&rchat_settings::items::SERVER_SEARCH, super::not_found())
        })
    }

    /// `F` is on here, or the refusal that says where it was turned off.
    pub fn on<F: Switch>(&self) -> Result<On<'_, F>, ApiError> {
        match self.state_of(F::ITEM) {
            State::On => Ok(On { _at: PhantomData }),
            State::Off {
                why: fs::Why::TextOnly,
                ..
            } => Err(text_only()),
            State::Off { at, .. } => Err(refusal(F::ITEM, at)),
        }
    }

    /// Checks a feature only when the caller supplies the optional part it controls.
    pub fn with<F: Switch, T>(&self, part: Option<T>) -> Result<Option<(On<'_, F>, T)>, ApiError> {
        part.map(|value| self.on::<F>().map(|on| (on, value)))
            .transpose()
    }

    /// `F` is on here, for a part a request leaves out while it is off.
    pub fn part<F: Switch>(&self) -> Option<On<'_, F>> {
        On::from_state(self.state_of(F::ITEM))
    }
}

/// The refusal a text-only channel uses for rich payloads.
pub(crate) fn text_only() -> ApiError {
    ApiError::off_server(
        StatusCode::BAD_REQUEST,
        "This channel only accepts text",
        "text_only",
    )
}

/// The refusal while `f` is off at `at`. A site switch answers 404 with `off_site`, a server or
/// channel choice 403 with `off_server` or `off_channel`, `control` the feature's key.
pub fn refusal(f: &'static FeatureSwitch, at: OffAt) -> ApiError {
    let text = fs::off_text(f, at);
    match (at, f.site) {
        (OffAt::Site, Some(site)) => ApiError::off_site(StatusCode::NOT_FOUND, text, site),
        (OffAt::Site, None) | (OffAt::Server, _) => {
            ApiError::off_server(StatusCode::FORBIDDEN, text, f.key)
        }
        (OffAt::Channel, _) => ApiError::off_channel(StatusCode::FORBIDDEN, text, f.key),
    }
}

#[cfg(test)]
impl Switches {
    pub(crate) fn fixture(settings: &Settings, server: &[FeatureChoice]) -> Switches {
        Switches::of(settings, Some(server), None, false)
    }
}

impl<'a, F: Switch> On<'a, F> {
    pub(crate) fn at_site(settings: &'a Settings) -> Option<Self> {
        On::from_state(Switches::site(settings).state_of(F::ITEM))
    }

    fn from_state(state: State) -> Option<Self> {
        match state {
            State::On => Some(On { _at: PhantomData }),
            State::Off { at: _, why: _ } => None,
        }
    }
}

#[cfg(test)]
impl<F: Switch> On<'static, F> {
    pub(crate) fn fixture() -> Self {
        On { _at: PhantomData }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_settings::features::{ALL, AssetUploads, Calls};

    #[test]
    fn every_site_switch_reads_its_value_from_settings() {
        let enabled = serde_json::to_value(Settings::DENY).expect("settings");
        let mut enabled = enabled.as_object().expect("object").clone();
        for feature in ALL.iter().filter(|feature| feature.site.is_some()) {
            assert_eq!(
                Settings::DENY.feature_on(feature),
                Some(false),
                "{}",
                feature.key
            );
            assert_eq!(
                enabled.insert(feature.key.to_owned(), true.into()),
                Some(false.into()),
                "{}",
                feature.key
            );
        }
        let settings: Settings = serde_json::from_value(enabled.into()).expect("enabled settings");
        for feature in ALL.iter().filter(|feature| feature.site.is_some()) {
            assert_eq!(settings.feature_on(feature), Some(true), "{}", feature.key);
        }
    }

    #[test]
    fn an_on_comes_only_from_a_switch_that_is_on() {
        let on = Settings {
            asset_uploads: true,
            calls: false,
            ..Settings::DENY
        };
        let switches = Switches::site(&on);
        assert!(switches.part::<AssetUploads>().is_some());
        assert!(switches.part::<Calls>().is_none());
        assert!(
            Switches::site(&Settings::DENY)
                .part::<AssetUploads>()
                .is_none()
        );
    }
}
