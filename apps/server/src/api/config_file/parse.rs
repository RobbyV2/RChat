//! File inputs never go into a settings row or an error. In particular, a TOML
//! error's Display includes a fragment of the input, possibly a registration code.
use super::*;
use crate::api::auth::{Work, off_runtime};
use crate::api::controls::Kind;
use crate::api::sso_rules::SsoGroupProfile;
use crate::secret::Secret;
use rchat_access_policy::catalog::{self, Class, Limit};
use rchat_access_policy::registration::Code;
use rchat_settings::{Env, items};
use std::path::PathBuf;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use toml::Value as Toml;
use zeroize::Zeroizing;

#[derive(Clone, Default)]
pub(crate) struct Source {
    path: Option<PathBuf>,
    inline: Option<Secret>,
    domains: crate::infrastructure::domains::FileAddresses,
    engines: crate::infrastructure::placement::engines::Engines,
    stores: Vec<String>,
    pub(crate) environment: Option<Arc<Secret<HashMap<String, String>>>>,
}

impl Source {
    pub(crate) fn load(
        env: &Env<'_>,
        placement: &crate::infrastructure::placement::Config,
    ) -> anyhow::Result<Self> {
        let path = env.raw(&items::RCHAT_CONFIG.setting).map(PathBuf::from);
        let inline = env
            .given(&items::RCHAT_CONFIG_TOML.setting)
            .filter(|s| !s.trim().is_empty())
            .map(Secret::new);
        anyhow::ensure!(
            path.is_none() || inline.is_none(),
            "Set only one of RCHAT_CONFIG and RCHAT_CONFIG_TOML"
        );
        let domains = crate::infrastructure::domains::FileAddresses::from_env(env);
        domains.validate(&BTreeMap::new())?;
        Ok(Self {
            path,
            inline,
            domains,
            engines: placement.engines.clone(),
            stores: placement.stores.clone(),
            environment: None,
        })
    }

    pub(crate) fn configured(&self) -> bool {
        self.path.is_some() || self.inline.is_some()
    }

    pub(super) fn with_path(mut self, path: Option<PathBuf>) -> Self {
        if path.is_some() {
            self.path = path;
            self.inline = None;
        }
        self
    }

    pub(super) fn name(&self) -> Option<String> {
        self.path
            .as_ref()
            .map(|p| p.display().to_string())
            .or_else(|| self.inline.as_ref().map(|_| "RCHAT_CONFIG_TOML".to_owned()))
    }

    pub(super) async fn read(&self, seeds: &ControlSeeds, limits: &Limits) -> anyhow::Result<File> {
        let path = self
            .name()
            .ok_or_else(|| anyhow::anyhow!("No config file is set"))?;
        let input = match (&self.path, &self.inline) {
            (Some(p), _) => Zeroizing::new(
                tokio::fs::read_to_string(p)
                    .await
                    .map_err(|e| anyhow::anyhow!("{path}:1: cannot read config file: {e}"))?,
            ),
            (_, Some(s)) => Zeroizing::new(s.expose().clone()),
            _ => unreachable!("name checked above"),
        };
        let mut file = parse(&input, path, seeds, limits)?;
        file.placement.engines = self.engines.clone();
        file.placement.stores = self.stores.clone();
        file.placement.validate()?;
        self.domains.validate(&file.domains)?;
        file.domain_primary = self.domains.authority();
        for (key, entry) in &mut file.codes {
            let section = format!("registration_codes.{key}");
            let raw = if let Some(text) = entry.code.take() {
                if self.inline.is_some() {
                    file.notes.warn(&section,"code","RCHAT_CONFIG_TOML holds a registration code; it is visible in the process environment.");
                }
                Some(text.into_inner())
            } else if let Some(p) = &entry.code_file {
                // Code::parse rejects inputs larger than 1,024 bytes. Read
                // one extra byte to distinguish oversized input from a valid prefix.
                use tokio::io::AsyncReadExt;
                let read = async {
                    let mut text = String::new();
                    tokio::fs::File::open(p)
                        .await?
                        .take(1025)
                        .read_to_string(&mut text)
                        .await?;
                    Ok::<_, std::io::Error>(text)
                };
                match read.await {
                    Ok(text) => Some(text),
                    Err(e) => {
                        file.notes.error(
                            &section,
                            "code_file",
                            format!("cannot read code_file: {e}"),
                        );
                        continue;
                    }
                }
            } else if let Some(name) = &entry.code_env {
                if name.is_empty() || name.contains(['=', '\0']) {
                    file.notes
                        .error(&section, "code_env", "invalid variable name");
                    continue;
                }
                match &self.environment {
                    Some(env) => env.expose().get(name).cloned(),
                    None => crate::config::process_env(name),
                }
            } else {
                // A lookup can only identify a row already present in this database.
                continue;
            };
            let field = if entry.code_env.is_some() {
                "code_env"
            } else if entry.code_file.is_some() {
                "code_file"
            } else {
                "code"
            };
            let Some(text) = raw.map(Zeroizing::new) else {
                file.notes.error(&section, field, "code_env is not set");
                continue;
            };
            if let Some(code) = Code::parse(&text) {
                entry.secret = Some(code);
            } else {
                file.notes.error(
                    &section,
                    field,
                    "Use four words from the list, or at least 12 characters (at most 200).",
                );
            }
        }
        file.notes.check()?;
        Ok(file)
    }
}

#[derive(Default)]
pub(super) struct Notes {
    path: String,
    lines: HashMap<String, usize>,
    errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Notes {
    fn at(&self, section: &str, key: &str, issue: impl std::fmt::Display) -> String {
        let field = if section.is_empty() {
            key.to_owned()
        } else {
            format!("{section}.{key}")
        };
        let line = self
            .lines
            .get(&field)
            .or_else(|| self.lines.get(section))
            .copied()
            .unwrap_or(1);
        let prefix = if section.is_empty() {
            String::new()
        } else {
            format!("[{section}] ")
        };
        format!("{}:{line}: {prefix}{issue}", self.path)
    }
    pub fn error(&mut self, section: &str, key: &str, issue: impl std::fmt::Display) {
        self.errors.push(self.at(section, key, issue));
    }
    pub fn warn(&mut self, section: &str, key: &str, issue: impl std::fmt::Display) {
        self.warnings.push(self.at(section, key, issue));
    }
    pub fn check(&self) -> anyhow::Result<()> {
        anyhow::ensure!(self.errors.is_empty(), "{}", self.errors.join("\n"));
        Ok(())
    }
    pub fn failure(
        &self,
        section: &str,
        key: &str,
        issue: impl std::fmt::Display,
    ) -> anyhow::Error {
        anyhow::anyhow!(self.at(section, key, issue))
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct Root {
    handoff: Vec<crate::infrastructure::domains::handoff::FilePair>,
    placement: crate::infrastructure::placement::live::File,
    domains: BTreeMap<String, crate::infrastructure::domains::DomainConfig>,
    version: Option<i64>,
    settings: toml::Table,
    site_admins: Admins,
    profiles: BTreeMap<String, Profile>,
    registration_codes: BTreeMap<String, Registration>,
    users: BTreeMap<String, Account>,
    sso: SignOn,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Admins {
    pub min: Option<i64>,
    pub exclusive: Option<bool>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(super) struct Profile {
    pub name: String,
    pub label: Option<String>,
    pub message: Option<String>,
    pub servers_listed: Vec<String>,
    pub servers_auto_join: Vec<String>,
    #[serde(flatten)]
    pub values: Rows,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Registration {
    pub profile: Option<String>,
    pub label: Option<String>,
    code: Option<Secret>,
    code_env: Option<String>,
    code_file: Option<PathBuf>,
    lookup: Option<String>,
    pub servers: Vec<String>,
    uses: Option<Toml>,
    expires: Option<Toml>,
    #[serde(skip)]
    secret: Option<Code>,
    #[serde(skip)]
    pub digest: String,
    #[serde(skip)]
    pub max_uses: Option<i64>,
    #[serde(skip)]
    pub deadline: Option<i64>,
}

impl Registration {
    pub fn is_exported_lookup(&self) -> bool {
        self.lookup.is_some()
    }

    pub fn expiry(&self, created_at: i64) -> Option<i64> {
        if self.expires.is_none() && self.max_uses == Some(1) {
            Some(created_at.saturating_add(7 * 86400))
        } else {
            self.deadline
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Account {
    pub uid: Option<i64>,
    pub profile: Option<String>,
    pub site_admin: Option<bool>,
    pub exceptions: Option<Rows>,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct SignOn {
    group_profiles: Option<Vec<SsoGroupProfile>>,
}

pub(super) struct File {
    pub handoff: Vec<crate::infrastructure::domains::handoff::FilePair>,
    pub placement: crate::infrastructure::placement::live::File,
    pub domains: BTreeMap<String, crate::infrastructure::domains::DomainConfig>,
    pub domain_primary: Option<String>,
    pub settings: BTreeMap<String, String>,
    pub admins: Admins,
    pub profiles: BTreeMap<String, Profile>,
    pub codes: BTreeMap<String, Registration>,
    pub users: BTreeMap<String, Account>,
    pub rules: Option<Vec<SsoGroupProfile>>,
    pub notes: Notes,
}

impl File {
    pub async fn derive(&mut self, pepper: Zeroizing<Vec<u8>>) -> anyhow::Result<()> {
        let pepper = Arc::new(pepper);
        let mut seen = BTreeSet::new();
        for (key, entry) in &mut self.codes {
            let section = format!("registration_codes.{key}");
            if let Some(code) = entry.secret.take() {
                let pepper = pepper.clone();
                entry.digest = off_runtime(Work::Server, move || code.lookup(&pepper))
                    .await
                    .map_err(|e| self.notes.failure(&section, "code", e))?
                    .map(|lookup| hex::encode(lookup.stored()))
                    .map_err(|_| {
                        self.notes
                            .failure(&section, "code", "could not derive registration lookup")
                    })?;
            }
            if !seen.insert(&entry.digest) {
                self.notes.error(
                    &section,
                    "code",
                    "two registration codes have the same text",
                );
            }
        }
        self.notes.check()
    }
}

pub(super) fn key_ok(key: &str) -> bool {
    (1..=40).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn clean(value: &mut Option<String>, max: usize) -> bool {
    *value = value
        .take()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    value
        .as_deref()
        .is_none_or(|v| v.chars().count() <= max && !v.chars().any(char::is_control))
}

pub(crate) fn setting(c: &Control, value: &Toml) -> Result<String, String> {
    let text = match (c.kind, value) {
        (Kind::Switch, Toml::Boolean(v)) => v.to_string(),
        (Kind::Number { .. }, Toml::Integer(v)) => v.to_string(),
        (Kind::Servers | Kind::Names | Kind::Targets, Toml::Array(values)) => {
            let entries = values
                .iter()
                .map(|v| {
                    v.as_str()
                        .filter(|s| !s.trim().is_empty() && !s.contains(','))
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("expected a list of names")?;
            if entries.is_empty() && c.kind == Kind::Targets {
                "none".to_owned()
            } else {
                entries.join(",")
            }
        }
        (Kind::Forms | Kind::Links | Kind::Suggestions, Toml::Array(_) | Toml::Table(_)) => {
            serde_json::to_string(value).map_err(|_| "invalid document")?
        }
        (
            Kind::Choice(_)
            | Kind::Text { .. }
            | Kind::Forms
            | Kind::Suggestions
            | Kind::Links
            | Kind::Targets,
            Toml::String(v),
        ) => v.clone(),
        _ => return Err("wrong type".into()),
    };
    c.parse(&text)
}

fn validate_options(
    notes: &mut Notes,
    section: &str,
    values: &Rows,
    limits: &Limits,
    exceptions: bool,
) {
    let default = section == "profiles.default";
    for (key, v) in values {
        if exceptions && matches!(key.as_str(), "servers_listed" | "servers_auto_join") {
            if !v
                .as_array()
                .is_some_and(|a| a.len() <= 50 && a.iter().all(Value::is_string))
            {
                notes.error(
                    section,
                    key,
                    format!("{key} must be a list of up to 50 server keys"),
                );
            }
            continue;
        }
        match catalog::validate(key, v) {
            None => notes.error(
                section,
                key,
                format!("unknown option {key} or invalid value"),
            ),
            Some(Class::Account) if default => {
                notes.error(section, key, format!("put {key} in [settings]"))
            }
            Some(Class::Limit) => {
                if let Some(r) = Limit::ALL.iter().map(|id| id.spec()).find(|r| r.key == key) {
                    if default {
                        notes.error(
                            section,
                            key,
                            format!("set {key} in the server config ({})", r.env),
                        );
                    } else if let Some(n) = limits
                        .rows()
                        .into_iter()
                        .find(|(s, _)| s.env == r.env)
                        .and_then(|(_, v)| v)
                        && let Some(v) = v.as_u64()
                        && r.lower(v as u32, n as u32) != v as u32
                    {
                        notes.warn(
                            section,
                            key,
                            format!("{key} exceeds {} and will be capped", r.env),
                        );
                    }
                }
            }
            Some(_) => {}
        }
    }
}

fn positions(
    table: &toml::de::DeTable<'_>,
    prefix: &str,
    starts: &[usize],
    lines: &mut HashMap<String, usize>,
) {
    for (k, v) in table {
        let name = format!("{prefix}{}", k.get_ref());
        lines.insert(
            name.clone(),
            starts.partition_point(|&s| s <= k.span().start),
        );
        if let Some(t) = v.get_ref().as_table() {
            positions(t, &format!("{name}."), starts, lines);
        }
    }
}

fn parse(input: &str, path: String, seeds: &ControlSeeds, limits: &Limits) -> anyhow::Result<File> {
    let starts: Vec<_> = std::iter::once(0)
        .chain(input.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let failure = |e: toml::de::Error| {
        let at = e.span().map_or(0, |s| s.start);
        let line = starts.partition_point(|&s| s <= at);
        // Serde's type errors can include string values. Keep only a short
        // identifier for unknown fields, never the source line or value.
        if let Some(key) = e
            .message()
            .strip_prefix("unknown field `")
            .and_then(|message| message.split_once('`'))
            .map(|(key, _)| key)
            .filter(|key| key_ok(key))
        {
            return anyhow::anyhow!("{path}:{line}: unknown field {key}");
        }
        anyhow::anyhow!("{path}:{line}: invalid TOML or wrong type")
    };
    let raw = toml::de::DeTable::parse(input).map_err(&failure)?;
    let mut notes = Notes::default();
    positions(raw.get_ref(), "", &starts, &mut notes.lines);
    let mut doc = Root::deserialize(toml::de::Deserializer::from(raw)).map_err(failure)?;
    notes.path = path;
    if doc.version != Some(1) {
        notes.error("", "version", "version = 1 is required");
    }
    if doc.site_admins.min.is_some_and(|v| !(0..=1).contains(&v)) {
        notes.error("site_admins", "min", "min must be 0 or 1");
    }
    let mut settings = BTreeMap::new();
    for (key, v) in doc.settings {
        let Some(control) = Control::find(&key) else {
            notes.error("settings", &key, format!("unknown setting {key}"));
            continue;
        };
        if seeds.pins(control.key) {
            notes.error(
                "settings",
                &key,
                format!(
                    "SETTINGS_PINNED names {}, which the config file also sets ({key})",
                    control.env
                ),
            );
        }
        match setting(control, &v) {
            Ok(value) => {
                settings.insert(key, value);
            }
            Err(e) => notes.error("settings", &key, format!("{key}: {e}")),
        }
    }
    let mut names = BTreeSet::new();
    for (key, p) in &mut doc.profiles {
        let section = format!("profiles.{key}");
        if !key_ok(key) {
            notes.error(&section, "", "invalid profile key");
        }
        if key == "default" {
            if !p.name.is_empty() && p.name != "Default" {
                notes.error(&section, "name", "Default cannot be renamed");
            }
            p.name = "Default".to_owned();
            if !p.servers_auto_join.is_empty() {
                notes.error(
                    &section,
                    "servers_auto_join",
                    "put default_servers in [settings]",
                );
            }
        }
        p.name = p.name.trim().to_owned();
        if p.name.is_empty() || p.name.chars().count() > 40 || p.name.chars().any(char::is_control)
        {
            notes.error(&section, "name", "name must have 1 to 40 characters");
        } else if !names.insert(p.name.to_lowercase())
            || (key != "default" && p.name.eq_ignore_ascii_case("default"))
        {
            notes.error(&section, "name", "profile names must be unique");
        }
        if !clean(&mut p.label, 40) {
            notes.error(&section, "label", "label must have at most 40 characters");
        }
        if !clean(&mut p.message, 200) {
            notes.error(
                &section,
                "message",
                "message must have at most 200 characters",
            );
        }
        if p.servers_listed.len() > limits.profile_servers_max
            || p.servers_auto_join.len() > limits.profile_servers_max
        {
            notes.error(&section, "servers_listed", "too many servers in a list");
        }
        validate_options(&mut notes, &section, &p.values, limits, false);
        // Omitting a list inherits Default. Keep explicit empty lists as
        // overrides so exporting and reapplying a file preserves that choice.
        if key != "default" {
            for (name, list) in [
                ("servers_listed", &p.servers_listed),
                ("servers_auto_join", &p.servers_auto_join),
            ] {
                if list.is_empty() && notes.lines.contains_key(&format!("{section}.{name}")) {
                    p.values.insert(name.to_owned(), Value::Array(Vec::new()));
                }
            }
        }
    }
    for (key, entry) in &mut doc.registration_codes {
        let section = format!("registration_codes.{key}");
        if !key_ok(key) {
            notes.error(&section, "", "invalid registration code key");
        }
        if !clean(&mut entry.label, 100) {
            notes.error(&section, "label", "label must have at most 100 characters");
        }
        if entry.servers.len() > 20 {
            notes.error(&section, "servers", "choose up to 20 servers");
        }
        let sources = [
            entry.code.is_some(),
            entry.code_file.is_some(),
            entry.code_env.is_some(),
            entry.lookup.is_some(),
        ];
        if sources.iter().filter(|x| **x).count() != 1 {
            notes.error(
                &section,
                "code",
                "set exactly one of code, code_file, code_env or lookup",
            );
        }
        if let Some(v) = &entry.lookup {
            if v.len() != 64 || !v.bytes().all(|b| b.is_ascii_hexdigit()) {
                notes.error(&section, "lookup", "invalid lookup");
            }
            entry.digest = v.to_ascii_lowercase();
        }
        entry.max_uses = match &entry.uses {
            None => Some(1),
            Some(Toml::Integer(n)) if *n > 0 => Some(*n),
            Some(Toml::String(s)) if s == "unlimited" => None,
            _ => {
                notes.error(
                    &section,
                    "uses",
                    "uses must be a positive integer or 'unlimited'",
                );
                None
            }
        };
        if let Some(v) = &entry.expires {
            match v {
                Toml::String(s) if s == "never" => {}
                Toml::Datetime(dt) => match OffsetDateTime::parse(&dt.to_string(), &Rfc3339) {
                    Ok(t) => entry.deadline = Some(t.unix_timestamp()),
                    Err(_) => notes.error(&section, "expires", "expires must include a timezone"),
                },
                _ => notes.error(
                    &section,
                    "expires",
                    "expires must be a date and time with timezone, or 'never'",
                ),
            }
        }
    }
    let mut users = BTreeMap::new();
    for (key, u) in doc.users {
        let name = key.to_lowercase();
        let section = format!("users.{key}");
        if crate::api::auth::username_key(&key).is_err() || users.contains_key(&name) {
            notes.error(&section, "", "invalid or duplicate username");
        }
        if u.uid.is_some_and(|n| n <= 0) {
            notes.error(&section, "uid", "uid must be positive");
        }
        if let Some(options) = &u.exceptions {
            validate_options(&mut notes, &section, options, limits, true);
        }
        users.insert(name, u);
    }
    if let Some(rules) = &mut doc.sso.group_profiles {
        if seeds.pins(sso_rules::GROUPS) {
            notes.error("sso", "group_profiles",
                "SETTINGS_PINNED names SSO_GROUP_PROFILES, which the config file also sets (group_profiles)");
        }
        if settings.contains_key(sso_rules::GROUPS) {
            notes.error("sso", "group_profiles", "set the group rules only once");
        }
        match sso_rules::encode_rules(rules) {
            Ok(value) => {
                settings.insert(sso_rules::GROUPS.to_owned(), value);
            }
            Err(e) => notes.error("sso", "group_profiles", e),
        }
    } else if let Some(raw) = settings.get(sso_rules::GROUPS) {
        doc.sso.group_profiles = Some(serde_json::from_str(raw)?);
    }
    notes.check()?;
    Ok(File {
        placement: doc.placement,
        handoff: doc.handoff,
        domains: doc.domains,
        domain_primary: None,
        settings,
        admins: doc.site_admins,
        profiles: doc.profiles,
        codes: doc.registration_codes,
        users,
        rules: doc.sso.group_profiles,
        notes,
    })
}
