//! Feature switches: the registry's rule applied to the site's settings, and the values that
//! say a feature is on. Only `Switches::site` makes a `Switches`, and only `Switches` makes an
//! `On`, so work a switch turns off takes an `On` and has no path without one.

use std::marker::PhantomData;

use rchat_settings::features::{self as fs, Choice, FeatureSwitch, OffAt, State, Switch};

use crate::api::Settings;

/// The feature states of one place, as the gate decided them.
pub struct Switches {
    site: Settings,
}

/// The decision that the feature `F` is on in a place. It borrows the place's `Switches`, so it
/// cannot outlive the request that made them.
pub struct On<'a, F: Switch> {
    _at: PhantomData<(&'a Switches, F)>,
}

impl Switches {
    /// The site's switches alone, for what happens outside any place.
    pub fn site(settings: &Settings) -> Switches {
        Switches { site: *settings }
    }

    fn state_of(&self, f: &FeatureSwitch) -> State {
        fs::state_for(
            f,
            |at, feature| match at {
                OffAt::Site => Some(Choice::of(self.site.feature_on(feature).unwrap_or(false))),
                OffAt::Server | OffAt::Channel => None,
            },
            false,
        )
    }

    pub(crate) fn server_search(&self) -> Result<On<'_, fs::ServerSearch>, crate::api::ApiError> {
        self.part::<fs::ServerSearch>().ok_or_else(|| {
            crate::api::policy::refused(&rchat_settings::items::SERVER_SEARCH, super::not_found())
        })
    }

    /// `F` is on here, for work that answers in its own words while it is off.
    pub fn part<F: Switch>(&self) -> Option<On<'_, F>> {
        On::from_state(self.state_of(F::ITEM))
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
