//! Only resolution sees the stored rows. Decisions consume typed values.
//! Authorization to view another account's profile is independent of access
//! profiles and never follows from sharing a profile.

use crate::catalog::{Class, Creation, Direct, Joining, Limit, Remote, Scope, Switch, Visibility};
use rchat_identity::protections::{self, Account, Controls, Key, PasswordChange};
use rchat_settings::items;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub type Rows = BTreeMap<String, Value>;
pub type Servers = BTreeSet<String>;

#[derive(Default)]
pub struct Site {
    pub settings: Rows,
    pub limits: Rows,
    pub defaults: Rows,
}

#[derive(Clone, Copy)]
pub enum Profile<'a> {
    Default,
    Named(&'a Rows),
    Missing,
}

pub struct Exceptions<'a> {
    pub uid: i64,
    pub values: &'a Rows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Site,
    Default,
    Profile,
    Exception,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Warning {
    MissingProfile,
    MisboundExceptions,
    Invalid(Source, &'static str),
    Ignored(&'static str),
    Unenforceable(Key),
    UnknownOption,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub source: Source,
    pub capped: bool,
    pub(crate) off_site: bool,
}

struct Layers<'a> {
    site: &'a Site,
    profile: Option<&'a Rows>,
    exceptions: Option<&'a Rows>,
    missing: bool,
    warnings: BTreeSet<Warning>,
    origins: BTreeMap<&'static str, Origin>,
}

fn read<T>(v: &Value) -> Option<T>
where
    for<'a> T: Deserialize<'a>,
{
    T::deserialize(v).ok()
}

fn word<T>(v: &Value) -> Option<T>
where
    for<'a> T: Deserialize<'a>,
{
    v.as_str()?;
    read(v)
}

pub fn valid_key(key: &str) -> bool {
    // Name-joined servers use their lowercased display names as keys. They
    // can contain spaces, periods, and non-ASCII characters. The server's
    // 100-character limit counts Unicode scalar values, not UTF-8 bytes.
    !matches!(key, "" | "." | "..")
        && key.trim() == key
        && key.chars().nth(100).is_none()
        && !key
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

fn servers(value: &Value, max: usize) -> Option<Servers> {
    let list = value.as_array()?;
    if list.len() > max {
        return None;
    }
    list.iter()
        .map(|v| v.as_str().filter(|s| valid_key(s)).map(str::to_owned))
        .collect()
}

impl Layers<'_> {
    fn invalid<T>(&mut self, source: Source, key: &'static str, fallback: T) -> T {
        self.warnings.insert(Warning::Invalid(source, key));
        fallback
    }

    fn control<T: Copy>(
        &mut self,
        name: &'static str,
        default: T,
        deny: T,
        parse: impl Fn(&Value) -> Option<T>,
    ) -> T {
        match self.site.settings.get(name) {
            None => default,
            Some(raw) => parse(raw).unwrap_or_else(|| self.invalid(Source::Site, name, deny)),
        }
    }

    fn choose<T: Copy>(
        &mut self,
        name: &'static str,
        class: Class,
        default: T,
        deny: T,
        parse: impl Fn(&Value) -> Option<T>,
    ) -> T {
        let mut value = default;
        let mut source = Source::Default;
        let from_control = matches!(class, Class::Account | Class::Limit);
        for (layer, rows) in [
            (Source::Default, Some(&self.site.defaults)),
            (Source::Profile, self.profile),
            (Source::Exception, self.exceptions),
        ] {
            let Some(raw) = rows.and_then(|r| r.get(name)) else {
                continue;
            };
            if layer == Source::Default && from_control {
                self.warnings.insert(Warning::Ignored(name));
                continue;
            }
            source = layer;
            value = parse(raw).unwrap_or_else(|| self.invalid(layer, name, deny));
        }
        if self.missing {
            source = Source::Profile;
            value = deny;
        }
        self.origins.insert(
            name,
            Origin {
                source,
                capped: false,
                off_site: class == Class::Account && source == Source::Default,
            },
        );
        value
    }

    fn cap<T: PartialEq>(&mut self, name: &'static str, before: T, after: T, off_site: bool) -> T {
        let origin = self.origins.get_mut(name).expect("resolved value");
        origin.capped = before != after;
        origin.off_site = off_site;
        after
    }

    fn toggle(&mut self, flag: Switch) -> bool {
        let spec = flag.spec();
        let site = match flag {
            Switch::ProofOfWork => self.control(spec.control, spec.default, spec.deny, |raw| {
                match raw.as_str()? {
                    "both" | "accounts" => Some(true),
                    "guests" | "none" => Some(false),
                    _ => None,
                }
            }),
            _ if spec.class == Class::ProfileOnly => spec.default,
            _ => self.control(spec.control, spec.default, spec.deny, Value::as_bool),
        };
        let default = spec.class == Class::Cap || site;
        let chosen = self.choose(spec.key, spec.class, default, spec.deny, Value::as_bool);
        if spec.class == Class::Cap {
            self.cap(spec.key, chosen, chosen && site, !site)
        } else {
            chosen
        }
    }

    fn limit(&mut self, id: Limit) -> u32 {
        let spec = id.spec();
        let raw = self
            .site
            .limits
            .get(spec.env)
            .or_else(|| self.site.settings.get(spec.env));
        let site = match raw {
            None => spec.default,
            Some(v) => read(v)
                .filter(|n| spec.valid(*n, false))
                .unwrap_or_else(|| self.invalid(Source::Site, spec.key, spec.denied(spec.default))),
        };
        let chosen = self.choose(spec.key, Class::Limit, site, spec.denied(site), |v| {
            read(v).filter(|n| spec.valid(*n, true))
        });
        self.cap(spec.key, chosen, spec.lower(chosen, site), false)
    }

    fn list(&mut self, name: &'static str, auto: bool) -> Servers {
        let mut source = Source::Default;
        let limit = self
            .site
            .limits
            .get("PROFILE_SERVERS_MAX")
            .and_then(Value::as_u64)
            .filter(|n| (1..=5_000).contains(n))
            .unwrap_or(200) as usize;
        let (first, max) = if auto {
            if self.site.defaults.contains_key(name) {
                self.warnings.insert(Warning::Ignored(name));
            }
            (self.site.settings.get(items::DEFAULT_SERVERS.key()), 10)
        } else {
            (self.site.defaults.get(name), limit)
        };
        let mut result = match first {
            Some(raw) => {
                servers(raw, max).unwrap_or_else(|| self.invalid(source, name, Servers::new()))
            }
            None if auto => Servers::from(["rchat".into()]),
            None => Servers::new(),
        };
        if let Some(raw) = self.profile.and_then(|p| p.get(name)) {
            source = Source::Profile;
            result =
                servers(raw, limit).unwrap_or_else(|| self.invalid(source, name, Servers::new()));
        }
        if let Some(raw) = self.exceptions.and_then(|e| e.get(name)) {
            match servers(raw, 50) {
                Some(extra) if !extra.is_empty() => {
                    source = Source::Exception;
                    result.extend(extra);
                }
                Some(_) => {}
                None => {
                    self.warnings
                        .insert(Warning::Invalid(Source::Exception, name));
                }
            }
        }
        if self.missing {
            source = Source::Profile;
            result.clear();
        }
        self.origins.insert(
            name,
            Origin {
                source,
                capped: false,
                off_site: false,
            },
        );
        result
    }

    fn word<T>(&mut self, name: &'static str, default: T, deny: T) -> T
    where
        T: Copy + for<'a> Deserialize<'a>,
    {
        let site = self.control(name, default, deny, word);
        self.choose(name, Class::Account, site, deny, word)
    }

    fn capped_word<T>(&mut self, name: &'static str, site_default: T, open: T, deny: T) -> T
    where
        T: Copy + Ord + for<'a> Deserialize<'a>,
    {
        let site = self.control(name, site_default, deny, word);
        let own = self.choose(name, Class::Cap, open, deny, word);
        self.cap(name, own, own.max(site), site == deny)
    }
}

pub struct Effective {
    pub(crate) uid: i64,
    pub(crate) admin: bool,
    pub(crate) missing: bool,
    pub(crate) creation: Creation,
    pub(crate) joining: Joining,
    pub(crate) direct: Direct,
    pub(crate) visibility: Visibility,
    pub(crate) remote: Remote,
    pub(crate) scope: Scope,
    pub(crate) listed: Servers,
    pub(crate) auto: Servers,
    switches: BTreeMap<Switch, bool>,
    limits: BTreeMap<Limit, u32>,
    origins: BTreeMap<&'static str, Origin>,
    warnings: BTreeSet<Warning>,
    protections: Controls,
    requirements: Vec<Key>,
}

fn floor(v: &Value) -> Option<protections::Scope> {
    match v.as_str()? {
        "off" => Some(protections::Scope::Off),
        "admins" => Some(protections::Scope::Admins),
        "everyone" => Some(protections::Scope::Everyone),
        _ => None,
    }
}

fn password_change(v: &Value) -> Option<PasswordChange> {
    match v.as_str()? {
        "required" => Some(PasswordChange::Required),
        "encouraged" => Some(PasswordChange::Encouraged),
        _ => None,
    }
}

fn grace(v: &Value) -> Option<i64> {
    v.as_i64()
        .filter(|n| (0..=protections::MAX_GRACE_HOURS).contains(n))
}

impl Layers<'_> {
    fn protections(&mut self, admin: bool, backup_phrase: bool) -> (Controls, Vec<Key>) {
        use protections::Scope::{Admins, Everyone, Off};
        let defaults = Controls::default();
        let controls = Controls {
            backup_phrase,
            two_factor: self.control("two_factor", defaults.two_factor, false, Value::as_bool),
            protection_totp: self.control("protection_totp", Off, Everyone, floor),
            protection_backup_phrase: self.control(
                "protection_backup_phrase",
                Off,
                Everyone,
                floor,
            ),
            password_change: self.control(
                items::TEMP_PASSWORD_CHANGE.key(),
                defaults.password_change,
                PasswordChange::Required,
                password_change,
            ),
            protection_totp_grace_hours: self.control(
                "protection_totp_grace_hours",
                defaults.protection_totp_grace_hours,
                0,
                grace,
            ),
            protection_backup_phrase_grace_hours: self.control(
                "protection_backup_phrase_grace_hours",
                defaults.protection_backup_phrase_grace_hours,
                0,
                grace,
            ),
        };
        let scoped = |scope| scope == Everyone || (scope == Admins && admin);
        let mut required = vec![];
        for (key, name, site, enabled) in [
            (
                Key::NewPassword,
                "require_new_password",
                controls.password_change == PasswordChange::Required,
                true,
            ),
            (
                Key::Totp,
                "require_totp",
                scoped(controls.protection_totp),
                controls.two_factor,
            ),
            (
                Key::BackupPhrase,
                "require_backup_phrase",
                scoped(controls.protection_backup_phrase),
                backup_phrase,
            ),
        ] {
            let requested = self.choose(name, Class::Floor, false, true, Value::as_bool);
            if self.cap(name, requested, requested || site, false) {
                if enabled {
                    required.push(key);
                } else {
                    self.warnings.insert(Warning::Unenforceable(key));
                }
            }
        }
        (controls, required)
    }
}

impl Site {
    /// Resolve against the account returned by the primary, after reading
    /// the profile snapshot. A missing profile cannot inherit an open Default.
    pub fn resolve(
        &self,
        account: &Account,
        profile: Profile<'_>,
        exceptions: Option<Exceptions<'_>>,
    ) -> Effective {
        let mut warnings = BTreeSet::new();
        let wrong_account = exceptions.as_ref().is_some_and(|e| e.uid != account.uid);
        if wrong_account {
            warnings.insert(Warning::MisboundExceptions);
        }
        if matches!(profile, Profile::Missing) {
            warnings.insert(Warning::MissingProfile);
        }
        let mut layers = Layers {
            site: self,
            profile: match profile {
                Profile::Named(p) => Some(p),
                _ => None,
            },
            exceptions: exceptions.filter(|_| !wrong_account).map(|e| e.values),
            missing: matches!(profile, Profile::Missing) || wrong_account,
            origins: BTreeMap::new(),
            warnings,
        };
        let switches: BTreeMap<_, _> = Switch::ALL
            .iter()
            .map(|&flag| (flag, layers.toggle(flag)))
            .collect();
        let limits = Limit::ALL
            .iter()
            .map(|&id| (id, layers.limit(id)))
            .collect();
        let (protections, requirements) =
            layers.protections(account.is_site_admin, switches[&Switch::BackupPhrase]);
        let creation = layers.word(
            items::SERVER_CREATION.key(),
            Creation::Everyone,
            Creation::Nobody,
        );
        let joining = layers.word(
            items::SERVER_JOINING.key(),
            Joining::Everyone,
            Joining::Nobody,
        );
        let direct = layers.word(items::DM_CREATION.key(), Direct::Everyone, Direct::Nobody);
        let visibility = layers.capped_word(
            items::PROFILE_VISIBILITY.key(),
            Visibility::Shared,
            Visibility::Everyone,
            Visibility::Shared,
        );
        let remote = layers.capped_word("letters_remote", Remote::Off, Remote::Open, Remote::Off);
        let scope = layers.choose(
            "servers_scope",
            Class::ProfileOnly,
            Scope::Any,
            Scope::Listed,
            word,
        );
        let listed = layers.list("servers_listed", false);
        let auto = layers.list("servers_auto_join", true);
        for rows in [Some(&self.defaults), layers.profile, layers.exceptions]
            .into_iter()
            .flatten()
        {
            if rows
                .keys()
                .any(|k| !layers.origins.contains_key(k.as_str()))
            {
                layers.warnings.insert(Warning::UnknownOption);
            }
        }
        Effective {
            uid: account.uid,
            admin: account.is_site_admin,
            missing: layers.missing,
            creation,
            joining,
            direct,
            visibility,
            remote,
            scope,
            listed,
            auto,
            switches,
            limits,
            origins: layers.origins,
            warnings: layers.warnings,
            protections,
            requirements,
        }
    }
}

impl Effective {
    /// The resolved server list. Only trusted code applying a profile may
    /// use this directly. Public responses use the filtered page instead.
    pub fn auto_join(&self) -> &Servers {
        &self.auto
    }

    pub fn listed_keys(&self) -> Option<&Servers> {
        (self.scope == Scope::Listed).then_some(&self.listed)
    }

    pub fn creation(&self) -> Creation {
        self.creation
    }

    pub fn joining(&self) -> Joining {
        self.joining
    }

    pub fn direct(&self) -> Direct {
        self.direct
    }

    pub fn remote(&self) -> Remote {
        self.remote
    }

    pub fn enabled(&self, switch: Switch) -> bool {
        self.switches[&switch]
    }

    pub fn limit(&self, id: Limit) -> u32 {
        self.limits[&id]
    }

    pub fn warnings(&self) -> &BTreeSet<Warning> {
        &self.warnings
    }

    /// Sources are for the admin explain view only.
    pub fn origin(&self, key: &str) -> Option<Origin> {
        self.origins.get(key).copied()
    }

    pub fn required_protections(&self) -> &[Key] {
        &self.requirements
    }

    pub fn session(
        &self,
        account: &Account,
        session: &protections::Session,
        now: i64,
        rows: &BTreeMap<Key, protections::GraceRow>,
    ) -> Option<protections::Evaluation> {
        if self.missing || self.uid != account.uid || self.admin != account.is_site_admin {
            return None;
        }
        Some(protections::evaluate(
            &self.protections,
            account,
            session,
            now,
            rows,
            &self.requirements,
        ))
    }

    /// Account-visible scalar values. Server lists go through the subject
    /// gate separately. No profile ids, sources or administrator flags.
    pub fn values(&self) -> Rows {
        let mut out = Rows::new();
        for (&key, &value) in &self.switches {
            out.insert(key.spec().key.to_owned(), value.into());
        }
        for (&key, &value) in &self.limits {
            out.insert(key.spec().key.to_owned(), value.into());
        }
        for (name, value) in [
            ("server_creation", serde_json::json!(self.creation)),
            ("server_joining", serde_json::json!(self.joining)),
            ("dm_creation", serde_json::json!(self.direct)),
            ("profile_visibility", serde_json::json!(self.visibility)),
            ("letters_remote", serde_json::json!(self.remote)),
            ("servers_scope", serde_json::json!(self.scope)),
        ] {
            out.insert(name.to_owned(), value);
        }
        for requirement in protections::REQUIREMENTS.iter().filter(|r| r.built) {
            out.insert(
                format!("require_{}", requirement.key.name()),
                self.requirements.contains(&requirement.key).into(),
            );
        }
        out
    }
}
