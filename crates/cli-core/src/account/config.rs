//! Non-secret CLI preferences. The account book serializes changes. Unknown
//! values from a newer client survive writes but never enter command output.
use super::{LocalBook, local::read_private};
use crate::Exit;
use std::{
    env,
    io::{self, Write},
    path::Path,
};
use toml::{Table, Value};

pub const FILE: &str = "config.toml";
pub const MAX_BYTES: usize = 65536;

#[derive(Clone, Copy)]
enum Kind {
    Choices(&'static [&'static str]),
    Bool,
    Port,
    Minutes,
    HistoryDays,
    DeviceName,
    Wait,
}

pub struct Setting {
    pub key: &'static str,
    pub default: &'static str,
    pub help: &'static str,
    kind: Kind,
}

impl Setting {
    fn parse(&self, text: &str) -> Result<Value, Exit> {
        match self.kind {
            Kind::Choices(options) if options.contains(&text) => Ok(Value::String(text.to_owned())),
            Kind::Bool => text
                .parse::<bool>()
                .map(Value::Boolean)
                .map_err(|_| Exit::Usage),
            Kind::Port => text
                .parse::<u16>()
                .ok()
                .filter(|port| *port >= 1024)
                .map(|port| Value::Integer(port.into()))
                .ok_or(Exit::Usage),
            Kind::Minutes => text
                .parse::<u16>()
                .map(|minutes| Value::Integer(minutes.into()))
                .map_err(|_| Exit::Usage),
            Kind::HistoryDays => text
                .parse::<u16>()
                .ok()
                .filter(|days| *days <= 3650)
                .map(|days| Value::Integer(days.into()))
                .ok_or(Exit::Usage),
            Kind::DeviceName
                if text.trim() == text
                    && text.chars().count() <= 128
                    && crate::clean::text(text, crate::clean::Mode::Name) == text
                    && rchat_identity::codes::secret_kind_of(text).is_none() =>
            {
                Ok(Value::String(text.to_owned()))
            }
            Kind::Wait => text
                .parse::<i64>()
                .ok()
                .filter(|s| (1..=60).contains(s))
                .map(Value::Integer)
                .ok_or(Exit::Usage),
            _ => Err(Exit::Usage),
        }
    }

    fn read(&self, value: &Value) -> Option<String> {
        let text = match value {
            Value::String(s) => s.clone(),
            Value::Boolean(b) => b.to_string(),
            Value::Integer(n) => n.to_string(),
            _ => return None,
        };
        (self.parse(&text).ok()?.eq(value)).then_some(text)
    }
}

pub const CONFIG: &[Setting] = &[
    Setting {
        key: "history.days",
        kind: Kind::HistoryDays,
        default: "90",
        help: "Retain the latest 4,096 API operation names and outcomes for 0 to 3650 days. Zero disables history.",
    },
    Setting {
        key: "confirm",
        kind: Kind::Choices(&["danger", "always"]),
        default: "danger",
        help: "Confirm protected operations, or always confirm writes made through the API commands.",
    },
    Setting {
        key: "voice.input",
        kind: Kind::DeviceName,
        default: "",
        help: "Name of the default voice input device. Empty uses the system default.",
    },
    Setting {
        key: "voice.output",
        kind: Kind::DeviceName,
        default: "",
        help: "Name of the default voice output device. Empty uses the system default.",
    },
    Setting {
        key: "output",
        kind: Kind::Choices(&["json", "ndjson", "plain", "table"]),
        default: "json",
        help: "Format for API and view results, json, ndjson, plain or table.",
    },
    Setting {
        key: "secrets",
        kind: Kind::Choices(&["keychain", "passphrase"]),
        default: "keychain",
        help: "New folders use the system keychain or a local passphrase. Existing keys are never replaced.",
    },
    Setting {
        key: "notify.desktop",
        kind: Kind::Bool,
        default: "true",
        help: "Show desktop notifications from the daemon.",
    },
    Setting {
        key: "sso.port",
        kind: Kind::Port,
        default: "auto",
        help: "SSO callback port, 1024 to 65535. Unset for automatic selection.",
    },
    Setting {
        key: "tui.mouse",
        kind: Kind::Bool,
        default: "true",
        help: "Capture mouse input in full-screen chat.",
    },
    Setting {
        key: "tui.streamer",
        kind: Kind::Bool,
        default: "false",
        help: "Hide names and addresses in full-screen chat.",
    },
    Setting {
        key: "tui.theme",
        kind: Kind::Choices(&["auto", "dark", "light"]),
        default: "auto",
        help: "Full-screen palette, auto, dark or light.",
    },
    Setting {
        key: "voice.idle_leave",
        kind: Kind::Minutes,
        default: "60",
        help: "Leave a call after this many minutes without a key press. Set 0 to stay connected.",
    },
    Setting {
        key: "wait.p2p",
        kind: Kind::Wait,
        default: "30",
        help: "Wait 1 to 60 seconds for a peer to acknowledge a message.",
    },
    Setting {
        key: "web.port",
        kind: Kind::Port,
        default: "auto",
        help: "Loopback web port, 1024 to 65535. Unset for automatic selection.",
    },
];

fn lookup(key: &str) -> Result<&'static Setting, Exit> {
    CONFIG.iter().find(|s| s.key == key).ok_or(Exit::Usage)
}

fn field<'a>(data: &'a Table, key: &str) -> Option<&'a Value> {
    match key.split_once('.') {
        Some((section, name)) => data.get(section)?.as_table()?.get(name),
        None => data.get(key),
    }
}

fn put(data: &mut Table, key: &str, value: Option<Value>) -> Result<(), Exit> {
    let (fields, name) = if let Some((section, name)) = key.split_once('.') {
        let fields = data
            .entry(section)
            .or_insert_with(|| Value::Table(Table::new()));
        (fields.as_table_mut().ok_or(Exit::Conflict)?, name)
    } else {
        (data, key)
    };
    if let Some(value) = value {
        fields.insert(name.to_owned(), value);
    } else {
        fields.remove(name);
    }
    Ok(())
}

fn parse(bytes: &[u8]) -> Result<Table, Exit> {
    if bytes.len() > MAX_BYTES {
        return Err(Exit::Limit);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| Exit::Usage)?;
    toml::from_str(text).map_err(|_| {
        eprintln!("Invalid CLI preferences. Check config.toml syntax.");
        Exit::Usage
    })
}

pub struct Preferences(Table);

impl Preferences {
    pub fn load(root: &Path) -> Result<Self, Exit> {
        let data = match read_private(&root.join(FILE), MAX_BYTES) {
            Ok(bytes) => parse(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Table::new(),
            Err(_) => {
                eprintln!(
                    "Cannot read private CLI preferences. Check the file type, size and permissions."
                );
                return Err(Exit::Refused);
            }
        };
        let mut unknown = false;
        for (key, value) in &data {
            if let Some(section) = value.as_table() {
                unknown |= section
                    .keys()
                    .any(|name| lookup(&format!("{key}.{name}")).is_err());
            } else {
                unknown |= lookup(key).is_err() || key.contains('.');
            }
        }
        if unknown {
            eprintln!("Ignoring unknown CLI preferences. Unrecognized settings are preserved.");
        }
        Ok(Self(data))
    }

    pub fn get(&self, key: &str) -> Result<String, Exit> {
        let setting = lookup(key)?;
        let var = format!("RCHAT_CLI_{}", key.replace('.', "_").to_ascii_uppercase());
        if let Some(text) = env::var_os(&var) {
            let text = text.into_string().map_err(|_| Exit::Usage)?;
            setting
                .parse(&text)
                .inspect_err(|_| eprintln!("Invalid {var} value."))?;
            return Ok(text);
        }
        if let Some(value) = field(&self.0, key) {
            if let Some(text) = setting.read(value) {
                return Ok(text);
            }
            eprintln!("Ignoring an invalid value for {key}. Using its default.");
        }
        Ok(setting.default.into())
    }

    pub fn port(&self, key: &str) -> Result<Option<u16>, Exit> {
        match self.get(key)?.as_str() {
            "auto" => Ok(None),
            port => port.parse().map(Some).map_err(|_| Exit::Usage),
        }
    }

    pub fn export(&self) -> Result<String, Exit> {
        let mut data = Table::new();
        for setting in CONFIG {
            if let Some(value) = field(&self.0, setting.key)
                && setting.read(value).is_some()
            {
                put(&mut data, setting.key, Some(value.clone()))?;
            }
        }
        toml::to_string(&data).map_err(|_| Exit::Error)
    }
}

impl LocalBook {
    pub fn preferences(&self) -> Result<Preferences, Exit> {
        Preferences::load(&self.root)
    }

    fn write_preferences(&self, data: &Table) -> Result<(), Exit> {
        let text = toml::to_string(data).map_err(|_| Exit::Error)?;
        if text.len() > MAX_BYTES {
            return Err(Exit::Limit);
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.root).map_err(|_| Exit::Error)?;
        tmp.write_all(text.as_bytes()).map_err(|_| Exit::Error)?;
        tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
        tmp.persist(self.root.join(FILE)).map_err(|_| Exit::Error)?;
        #[cfg(unix)]
        std::fs::File::open(&self.root)
            .and_then(|root| root.sync_all())
            .map_err(|_| Exit::Error)?;
        Ok(())
    }

    pub fn set_preference(&self, key: &str, text: Option<&str>) -> Result<(), Exit> {
        let setting = lookup(key)?;
        let value = text
            .map(|s| setting.parse(s))
            .transpose()
            .inspect_err(|_| eprintln!("{}", setting.help))?;
        let mut data = self.preferences()?.0;
        put(&mut data, key, value)?;
        self.write_preferences(&data)
    }

    /// Merge a complete validated input in one write. Reject private or
    /// unknown fields rather than copying arbitrary data from another client.
    pub fn import_preferences(&self, bytes: &[u8]) -> Result<(), Exit> {
        self.merge_preferences(self.preferences()?.0, parse(bytes)?)
    }

    /// Recheck the original settings under the book lock after the editor exits.
    pub fn apply_edited_preferences(&self, original: &str, file: &Path) -> Result<(), Exit> {
        let current = self.preferences()?;
        if current.export()? != original {
            return Err(Exit::Conflict);
        }
        let edited = read_private(file, MAX_BYTES).map_err(|_| Exit::Refused)?;
        let mut data = current.0;
        for setting in CONFIG {
            if field(&data, setting.key).is_some() {
                put(&mut data, setting.key, None)?;
            }
        }
        self.merge_preferences(data, parse(&edited)?)
    }

    fn merge_preferences(&self, mut data: Table, input: Table) -> Result<(), Exit> {
        for (key, value) in input {
            if key.contains('.') {
                return Err(Exit::Usage);
            }
            let mut merge = |key: &str, value: Value| {
                lookup(key)?.read(&value).ok_or(Exit::Usage)?;
                put(&mut data, key, Some(value))
            };
            if let Value::Table(fields) = value {
                if fields.is_empty()
                    && !CONFIG.iter().any(|s| {
                        s.key
                            .split_once('.')
                            .is_some_and(|(section, _)| section == key)
                    })
                {
                    return Err(Exit::Usage);
                }
                for (name, value) in fields {
                    merge(&format!("{key}.{name}"), value)?;
                }
            } else {
                merge(&key, value)?;
            }
        }
        self.write_preferences(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_leave_accepts_whole_minutes_and_zero_disables_it() {
        let setting = lookup("voice.idle_leave").unwrap();
        assert_eq!(setting.parse(setting.default), Ok(Value::Integer(60)));
        for minutes in [0, 1, 65_535] {
            assert_eq!(
                setting.parse(&minutes.to_string()),
                Ok(Value::Integer(minutes))
            );
        }
        for bad in ["-1", "0.5", "65536"] {
            assert_eq!(setting.parse(bad), Err(Exit::Usage));
        }
    }

    #[test]
    fn editor_cannot_overwrite_a_newer_preference() {
        let dir = tempfile::tempdir().unwrap();
        let book = LocalBook::open(dir.path()).unwrap();
        let mut file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        writeln!(file, "[tui]\nmouse = false").unwrap();
        let original = book.preferences().unwrap().export().unwrap();
        book.set_preference("web.port", Some("8123")).unwrap();
        assert_eq!(
            book.apply_edited_preferences(&original, file.path()),
            Err(Exit::Conflict)
        );
        let latest = book.preferences().unwrap().export().unwrap();
        book.apply_edited_preferences(&latest, file.path()).unwrap();
        let prefs = book.preferences().unwrap();
        assert!(field(&prefs.0, "web.port").is_none());
        assert_eq!(field(&prefs.0, "tui.mouse"), Some(&Value::Boolean(false)));
    }

    #[test]
    fn editing_preserves_unknown_settings_and_export_only_includes_known_fields() {
        let dir = tempfile::tempdir().unwrap();
        let book = LocalBook::open(dir.path()).unwrap();
        let path = dir.path().join(FILE);
        book.write_preferences(&parse(b"future = 'private'\n[tui]\nmouse = true").unwrap())
            .unwrap();
        book.set_preference("tui.theme", Some("light")).unwrap();
        let prefs = book.preferences().unwrap();
        assert_eq!(prefs.0["future"].as_str(), Some("private"));
        assert!(!prefs.export().unwrap().contains("private"));
        assert_eq!(prefs.0["tui"]["theme"].as_str(), Some("light"));
        book.set_preference("tui.mouse", None).unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            book.import_preferences(b"[sso]\nport = 1024\n[tui]\nmouse = '1'"),
            Err(Exit::Usage)
        );
        assert_eq!(book.import_preferences(b"token='secret'"), Err(Exit::Usage));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        book.import_preferences(b"[sso]\nport = 1024\n[tui]\nmouse = false")
            .unwrap();
        assert_eq!(
            book.preferences().unwrap().0["sso"]["port"].as_integer(),
            Some(1024)
        );
        assert_eq!(
            book.set_preference("web.port", Some("1023")),
            Err(Exit::Usage)
        );
        assert_eq!(
            book.set_preference("wait.p2p", Some("61")),
            Err(Exit::Usage)
        );
    }

    #[cfg(unix)]
    #[test]
    fn never_follow_a_config_link() {
        let dir = tempfile::tempdir().unwrap();
        let book = LocalBook::open(dir.path()).unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "unrelated").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(FILE)).unwrap();
        assert_eq!(
            book.set_preference("tui.theme", Some("dark")),
            Err(Exit::Refused)
        );
        assert_eq!(std::fs::read_to_string(target).unwrap(), "unrelated");
    }
}
