//! The celebrations whose seasonal effects the app may play, as the operator limits them.

use rchat_settings::{Env, items as st};
use serde::Serialize;
use utoipa::ToSchema;

macro_rules! seasons {
    ($($variant:ident => $id:tt),+ $(,)?) => {
        /// A celebration with seasonal effects.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
        pub enum Season {
            $(#[serde(rename = $id)] $variant),+
        }

        impl Season {
            pub const ALL: [Season; [$(Season::$variant),+].len()] = [$(Season::$variant),+];

            pub const fn id(self) -> &'static str {
                match self {
                    $(Season::$variant => $id),+
                }
            }
        }
    };
}

seasons! {
    NewYear => "new_year",
    LunarNewYear => "lunar_new_year",
    Valentines => "valentines",
    LeapDay => "leap_day",
    PiDay => "pi_day",
    StPatricks => "st_patricks",
    Holi => "holi",
    MarchEquinox => "march_equinox",
    Easter => "easter",
    AprilFools => "april_fools",
    EarthDay => "earth_day",
    EidAlFitr => "eid_al_fitr",
    JuneSolstice => "june_solstice",
    EidAlAdha => "eid_al_adha",
    MidAutumn => "mid_autumn",
    SeptemberEquinox => "september_equinox",
    Halloween => "halloween",
    Diwali => "diwali",
    DayOfTheDead => "day_of_the_dead",
    Thanksgiving => "thanksgiving",
    Hanukkah => "hanukkah",
    DecemberSolstice => "december_solstice",
    Christmas => "christmas",
    Friday13 => "friday_13",
}

/// Every celebration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub enum Every {
    #[serde(rename = "all")]
    All,
}

/// Every celebration, or the ones the operator allows, in calendar order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seasons {
    All(Every),
    Only(Vec<Season>),
}

impl Default for Seasons {
    fn default() -> Seasons {
        Seasons::All(Every::All)
    }
}

impl Seasons {
    /// `FUN_SEASONS`: `all`, or a comma list of celebration ids. An unknown id is an error that
    /// lists the ids.
    pub fn load(e: &Env) -> anyhow::Result<Seasons> {
        const NAME: &str = st::FUN_SEASONS.env();
        let raw = e.value(&st::FUN_SEASONS).unwrap_or_default();
        let raw = raw.trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("all") {
            return Ok(Seasons::All(Every::All));
        }
        let mut chosen = Vec::new();
        for word in raw.split(',').map(str::trim).filter(|w| !w.is_empty()) {
            let Some(season) = Season::ALL.into_iter().find(|s| s.id() == word) else {
                let ids: Vec<&str> = Season::ALL.iter().map(|s| s.id()).collect();
                anyhow::bail!(
                    "{NAME} has an unknown celebration \"{word}\". Use all, or a comma list of: {}",
                    ids.join(", ")
                );
            };
            chosen.push(season);
        }
        Ok(Seasons::Only(
            Season::ALL
                .into_iter()
                .filter(|s| chosen.contains(s))
                .collect(),
        ))
    }
}

/// `all`, or the ids of the allowed celebrations (each a `Season`). A client ignores an id it
/// does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
pub enum AllowedSeasons {
    All(Every),
    Only(Vec<String>),
}

/// What the instance allows of the app's fun effects.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct InstanceFx {
    /// The celebrations whose seasonal effects may play.
    #[schema(example = "all")]
    pub seasons: AllowedSeasons,
}

impl From<&Seasons> for InstanceFx {
    fn from(seasons: &Seasons) -> InstanceFx {
        InstanceFx {
            seasons: match seasons {
                Seasons::All(every) => AllowedSeasons::All(*every),
                Seasons::Only(list) => {
                    AllowedSeasons::Only(list.iter().map(|s| s.id().to_string()).collect())
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load(value: Option<&str>) -> anyhow::Result<Seasons> {
        let read = move |name: &str| match name {
            "FUN_SEASONS" => value.map(str::to_string),
            _ => None,
        };
        Seasons::load(&Env::new(&read))
    }

    #[test]
    fn unset_blank_and_all_allow_every_celebration() {
        for value in [None, Some(""), Some("  "), Some("all"), Some(" ALL ")] {
            assert_eq!(load(value).unwrap(), Seasons::All(Every::All));
        }
        assert_eq!(
            serde_json::to_value(InstanceFx::from(&load(None).unwrap())).unwrap(),
            serde_json::json!({ "seasons": "all" })
        );
    }

    #[test]
    fn a_list_keeps_known_ids_once_in_calendar_order() {
        let seasons = load(Some("christmas, halloween,,christmas ,friday_13")).unwrap();
        assert_eq!(
            seasons,
            Seasons::Only(vec![Season::Halloween, Season::Christmas, Season::Friday13])
        );
        assert_eq!(
            serde_json::to_value(InstanceFx::from(&seasons)).unwrap(),
            serde_json::json!({ "seasons": ["halloween", "christmas", "friday_13"] })
        );
    }

    #[test]
    fn an_unknown_id_is_refused_with_the_ids() {
        let error = load(Some("halloween,festivus")).unwrap_err().to_string();
        assert!(error.starts_with("FUN_SEASONS has an unknown celebration \"festivus\""));
        for season in Season::ALL {
            assert!(error.contains(season.id()), "{}", season.id());
        }
    }
}
