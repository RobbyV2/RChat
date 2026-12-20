//! Streamer mode follows selected executable names on this computer.

use serde::{Deserialize, Deserializer, Serialize, de};
#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
use std::collections::BTreeMap;
use std::fmt;

const MAX_PROGRAMS: usize = 32;
const MAX_NAME: usize = 96;
#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
const MAX_CHOICES: usize = 256;

#[derive(Serialize)]
struct Family {
    name: &'static str,
    aliases: &'static [&'static str],
}

static FAMILIES: &[Family] = &[
    Family {
        name: "OBS Studio",
        aliases: &[
            "obs",
            "obs.exe",
            "obs32.exe",
            "obs64.exe",
            "obs-studio",
            "obs-studio.exe",
        ],
    },
    Family {
        name: "XSplit",
        aliases: &["xsplit.exe", "xsplit.core.exe", "xsplit.broadcaster.exe"],
    },
];

fn family(name: &str) -> Option<&'static str> {
    FAMILIES
        .iter()
        .find(|family| {
            family.name.eq_ignore_ascii_case(name)
                || family
                    .aliases
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(name))
        })
        .map(|family| family.name)
}

fn program(name: &str) -> Option<String> {
    let name = name.trim();
    if matches!(name, "" | "." | "..")
        || name.encode_utf16().count() > MAX_NAME
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._+-()[]".contains(c))
    {
        return None;
    }
    Some(family(name).unwrap_or(name).to_owned())
}

/// Names kept in the private desktop settings, never paths or command lines.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Programs(Vec<String>);

impl fmt::Debug for Programs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Programs")
            .field("count", &self.0.len())
            .finish()
    }
}

impl Default for Programs {
    fn default() -> Self {
        Self(
            FAMILIES
                .iter()
                .map(|family| family.name.to_owned())
                .collect(),
        )
    }
}

#[derive(Serialize)]
pub struct Selection {
    selected: Programs,
    families: &'static [Family],
}

impl<'de> Deserialize<'de> for Programs {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Names;
        impl<'de> de::Visitor<'de> for Names {
            type Value = Programs;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of program names")
            }

            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Programs, A::Error> {
                let mut names: Vec<String> = Vec::new();
                while let Some(raw) = seq.next_element::<String>()? {
                    if names.len() >= MAX_PROGRAMS {
                        return Err(de::Error::custom("Too many programs"));
                    }
                    let name =
                        program(&raw).ok_or_else(|| de::Error::custom("Invalid program name"))?;
                    if names
                        .iter()
                        .any(|n| n.to_lowercase() == name.to_lowercase())
                    {
                        return Err(de::Error::custom("Duplicate program"));
                    }
                    names.push(name);
                }
                if names.is_empty() {
                    return Err(de::Error::custom("Choose at least one program"));
                }
                Ok(Programs(names))
            }
        }
        deserializer.deserialize_seq(Names)
    }
}

impl Programs {
    pub fn selection(&self) -> Selection {
        Selection {
            selected: self.clone(),
            families: FAMILIES,
        }
    }

    // Only new, custom names need approval. The two built-in families are already
    // part of the desktop detection preference.
    pub fn additions(&self, old: &Self) -> Vec<&str> {
        self.0
            .iter()
            .map(String::as_str)
            .filter(|name| family(name).is_none() && !old.matches(name))
            .collect()
    }

    fn matches(&self, name: &str) -> bool {
        let key = family(name).unwrap_or(name).to_lowercase();
        self.0.iter().any(|chosen| chosen.to_lowercase() == key)
    }
}

#[derive(Serialize)]
pub struct Choices {
    names: Vec<String>,
    limited: bool,
}

#[cfg(any(test, not(any(target_os = "android", target_os = "ios"))))]
fn choices(names: impl IntoIterator<Item = String>) -> Choices {
    let mut listed = BTreeMap::new();
    let mut limited = false;
    for name in names {
        listed.entry(name.to_lowercase()).or_insert(name);
        if listed.len() > MAX_CHOICES {
            listed.pop_last();
            limited = true;
        }
    }
    Choices {
        names: listed.into_values().collect(),
        limited,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
mod desktop {
    use super::*;
    use sysinfo::{ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind};

    // Use the executable's basename where available. Linux truncates process names at 15 bytes.
    // A missing owner or a failed scan is not evidence that a stream ended.
    fn inspect<T>(read: impl FnOnce(&mut dyn Iterator<Item = String>) -> T) -> Option<T> {
        let mut system = System::new();
        let owners = ProcessRefreshKind::nothing()
            .without_tasks()
            .with_user(UpdateKind::Always);
        system.refresh_processes_specifics(ProcessesToUpdate::All, true, owners);
        let pid = sysinfo::get_current_pid().ok()?;
        let owner = system.process(pid)?.user_id()?.clone();
        let ours: Vec<_> = system
            .processes()
            .values()
            .filter(|process| process.pid() != pid && process.user_id() == Some(&owner))
            .map(sysinfo::Process::pid)
            .collect();
        // Only request executable information for our user. Recheck ownership after
        // refreshing because a process can exit and its PID can be reused.
        if !ours.is_empty()
            && system.refresh_processes_specifics(
                ProcessesToUpdate::Some(&ours),
                true,
                owners.with_exe(UpdateKind::OnlyIfNotSet),
            ) == 0
        {
            return None;
        }
        let mut names = ours.into_iter().filter_map(|pid| {
            let process = system.process(pid)?;
            if process.user_id() != Some(&owner)
                || matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                )
            {
                return None;
            }
            let name = process
                .exe()
                .and_then(|path| path.file_name())
                .unwrap_or(process.name());
            program(name.to_str()?)
        });
        Some(read(&mut names))
    }

    pub fn running(selected: &Programs) -> Option<bool> {
        // inspect has already normalized executable aliases. Fold each choice once per
        // scan, independent of how many processes the current user has.
        let keys: std::collections::HashSet<_> =
            selected.0.iter().map(|s| s.to_lowercase()).collect();
        inspect(|names| {
            for name in names {
                if keys.contains(&name.to_lowercase()) {
                    return true;
                }
            }
            false
        })
    }

    pub fn running_programs() -> Option<Choices> {
        inspect(|names| choices(names))
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use desktop::{running, running_programs};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_capture_families_only() {
        let programs = Programs::default();
        for name in [
            "obs",
            "OBS64.EXE",
            "obs-studio",
            "XSplit.Core.exe",
            "xsplit.broadcaster.exe",
        ] {
            assert!(programs.matches(name), "{name}");
        }
        for name in [
            "obsidian",
            "bash",
            "obs-browser-page",
            "",
            "notxsplit",
            "obs.exe.bak",
        ] {
            assert!(!programs.matches(name), "{name}");
        }
    }

    #[test]
    fn custom_programs_replace_the_defaults_and_match_whole_names() {
        let selected: Programs =
            serde_json::from_str(r#"[" My Recorder.exe ", "录屏", "obs64.exe"]"#).unwrap();
        assert_eq!(
            selected.additions(&Programs::default()),
            ["My Recorder.exe", "录屏"]
        );
        assert!(selected.additions(&selected).is_empty());
        assert!(Programs::default().additions(&selected).is_empty());
        let prior = serde_json::from_str(r#"["my recorder.exe"]"#).unwrap();
        assert_eq!(selected.additions(&prior), ["录屏"]);
        assert!(selected.matches("MY RECORDER.exe"));
        assert!(selected.matches("录屏"));
        assert!(selected.matches("OBS"));
        assert!(!selected.matches("XSplit"));
        assert!(!selected.matches("my recorder.exe helper"));
        assert_eq!(
            serde_json::to_value(&selected).unwrap(),
            serde_json::json!(["My Recorder.exe", "录屏", "OBS Studio"])
        );
        assert!(!format!("{selected:?}").contains("Recorder"));
    }

    #[test]
    fn invalid_choices_are_refused_at_the_boundary() {
        for bad in [
            "",
            ".",
            "..",
            "../x",
            "C:\\a.exe",
            "a\nb",
            "a\u{202e}exe",
            "*.exe",
            "x?y",
            "a@b.com",
        ] {
            assert!(program(bad).is_none());
        }
        for invalid in [
            r#"[]"#,
            r#"["obs", "obs64.exe"]"#,
            r#"["a", "A"]"#,
            r#"["x", 1]"#,
        ] {
            assert!(serde_json::from_str::<Programs>(invalid).is_err());
        }
        assert!(program(&"x".repeat(MAX_NAME + 1)).is_none());
        let too_many: Vec<_> = (0..=MAX_PROGRAMS).map(|i| format!("tool{i}")).collect();
        assert!(serde_json::from_value::<Programs>(serde_json::json!(too_many)).is_err());
    }

    #[test]
    fn picker_is_sorted_unique_and_bounded_independently_of_matching() {
        let listed = choices(["Z", "Beta", "beta", "aa"].map(String::from));
        assert_eq!(listed.names, ["aa", "Beta", "Z"]);
        assert!(!listed.limited);
        let full = choices((0..=MAX_CHOICES).rev().map(|i| format!("tool{i:04}")));
        assert_eq!(full.names.len(), MAX_CHOICES);
        assert_eq!(full.names[0], "tool0000");
        assert!(full.limited);
    }
}
