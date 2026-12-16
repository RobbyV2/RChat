//! The limits a device runs under: every name of the registry with its default and the range an
//! instance or an account may move it in.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

const REGISTRY: &str = include_str!("../../../assets/p2p_limits.json");

/// What a name takes: its default, its smallest and largest value, and whole numbers only when
/// all three are whole (a count, a size or a time, not a share).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub default: f64,
    pub lo: f64,
    pub hi: f64,
    pub whole: bool,
}

/// A refresh and the expiry it renews, as registry names: `times` refreshes, each the sum of the
/// intervals in `refresh`, fit in the expiry, and with `below` end before it.
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Refresh {
    pub refresh: Vec<String>,
    pub expiry: String,
    pub times: u32,
    #[serde(default)]
    pub below: bool,
}

#[derive(Deserialize)]
struct File {
    local: BTreeMap<String, [f64; 3]>,
    start: Vec<String>,
    refresh: Vec<Refresh>,
}

/// The registry: every device limit by name (`section.key`, or `section.key.index` for a list).
pub struct Registry {
    ranges: BTreeMap<String, Range>,
    start_only: Vec<String>,
    refresh: Vec<Refresh>,
}

/// The registry this build was made with.
pub fn registry() -> &'static Registry {
    static MADE: OnceLock<Registry> = OnceLock::new();
    MADE.get_or_init(|| Registry::read(REGISTRY).expect("the limits registry is well formed"))
}

impl Registry {
    fn read(text: &str) -> Result<Registry, serde_json::Error> {
        let File {
            local,
            start,
            refresh,
        } = serde_json::from_str(text)?;
        let ranges = local
            .into_iter()
            .map(|(name, [default, lo, hi])| {
                let whole = [default, lo, hi].iter().all(|v| v.fract() == 0.0);
                (
                    name,
                    Range {
                        default,
                        lo,
                        hi,
                        whole,
                    },
                )
            })
            .collect();
        Ok(Registry {
            ranges,
            start_only: start,
            refresh,
        })
    }

    pub fn range(&self, name: &str) -> Option<&Range> {
        self.ranges.get(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.ranges.keys().map(String::as_str)
    }

    /// Names a device reads once, as the app starts, instead of from the account's limits.
    pub fn start_only(&self) -> &[String] {
        &self.start_only
    }

    pub fn refresh_rules(&self) -> &[Refresh] {
        &self.refresh
    }

    /// `value` as a value of `name`, inside its range. Nothing when `name` is no registry name
    /// or the value is not a number it takes (a fraction where it takes whole numbers).
    pub fn fit(&self, name: &str, value: f64) -> Option<f64> {
        let range = self.ranges.get(name)?;
        if !value.is_finite() || (range.whole && value.fract() != 0.0) {
            return None;
        }
        Some(value.clamp(range.lo, range.hi))
    }

    /// The limits of a device whose instance sets `instance`: each value cut to its range, names
    /// the registry does not have left out, and every refresh rule the values break put back to
    /// its defaults.
    pub fn local<'a>(&self, instance: impl IntoIterator<Item = (&'a str, f64)>) -> Local {
        let mut values: BTreeMap<String, f64> = self
            .ranges
            .iter()
            .map(|(name, range)| (name.clone(), range.default))
            .collect();
        for (name, value) in instance {
            if let Some(fitted) = self.fit(name, value) {
                values.insert(name.to_string(), fitted);
            }
        }
        // Every rule the values break goes back to its defaults, all at once, so a rule another
        // one mends first still counts as broken; a default brought back can break another rule
        // that shares the name, so this repeats until none is broken.
        loop {
            let broken: Vec<&Refresh> = self
                .refresh
                .iter()
                .filter(|rule| {
                    let sum: f64 = rule.refresh.iter().map(|name| values[name]).sum();
                    let interval = sum * f64::from(rule.times);
                    let expiry = values[&rule.expiry];
                    match rule.below {
                        true => interval >= expiry,
                        false => interval > expiry,
                    }
                })
                .collect();
            if broken.is_empty() {
                break;
            }
            for rule in broken {
                for name in rule.refresh.iter().chain([&rule.expiry]) {
                    values.insert(name.clone(), self.ranges[name].default);
                }
            }
        }
        Local { values }
    }
}

/// The limits one device runs under, by registry name.
#[derive(Clone, Debug, PartialEq)]
pub struct Local {
    values: BTreeMap<String, f64>,
}

impl Local {
    /// The value of a registry name.
    pub fn get(&self, name: &str) -> f64 {
        *self
            .values
            .get(name)
            .unwrap_or_else(|| panic!("{name} is no limit of the registry"))
    }

    /// The value of a registry name that takes whole numbers.
    pub fn whole(&self, name: &str) -> u64 {
        self.get(name) as u64
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, f64)> {
        self.values.iter().map(|(name, v)| (name.as_str(), *v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../../../assets/p2p/limits.json");

    fn vectors() -> Value {
        serde_json::from_str(VECTORS).expect("vectors")
    }

    #[test]
    fn the_registry_holds_every_name_with_a_default_in_its_range() {
        let reg = registry();
        let v = vectors();
        assert_eq!(reg.names().count() as u64, v["names"].as_u64().unwrap());
        let whole = reg.names().filter(|n| reg.range(n).unwrap().whole).count();
        assert_eq!(whole as u64, v["whole"].as_u64().unwrap());
        for name in reg.names() {
            let r = reg.range(name).unwrap();
            assert!(r.lo <= r.default && r.default <= r.hi, "{name}");
        }
        let start: Vec<&str> = v["start_only"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(reg.start_only(), start);
        for rule in reg.refresh_rules() {
            for name in rule.refresh.iter().chain([&rule.expiry]) {
                assert!(reg.range(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn a_value_is_cut_to_its_range_as_the_vectors_say() {
        let reg = registry();
        for case in vectors()["fits"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let want = case["fit"].as_f64();
            let got = match case["value"].get("is") {
                Some(Value::Number(n)) => reg.fit(name, n.as_f64().unwrap()),
                Some(_) => None,
                None => reg.fit(name, f64::NAN),
            };
            assert_eq!(got, want, "{case}");
        }
    }

    #[test]
    fn instance_values_give_the_limits_the_vectors_say() {
        let reg = registry();
        let defaults = reg.local([]);
        for case in vectors()["instances"].as_array().unwrap() {
            let values: Vec<(&str, f64)> = case["values"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, v)| (name.as_str(), v.as_f64().unwrap()))
                .collect();
            let local = reg.local(values);
            let changed: BTreeMap<&str, f64> = local
                .iter()
                .filter(|(name, v)| defaults.get(name) != *v)
                .collect();
            let want: BTreeMap<&str, f64> = case["changed"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(name, v)| (name.as_str(), v.as_f64().unwrap()))
                .collect();
            assert_eq!(changed, want, "{}", case["name"]);
        }
    }

    #[test]
    fn defaults_read_by_name() {
        let local = registry().local([]);
        assert_eq!(local.whole("session.pingMs"), 20_000);
        assert_eq!(local.get("share.room"), 0.25);
    }
}
