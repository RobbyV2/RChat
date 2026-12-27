//! Bind output consent, encryption policy and confirmation to a single invocation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use serde::Deserialize;
use zeroize::Zeroizing;

use crate::Exit;
use crate::clean::{Mode, text};
use crate::output::{Fields, Output, Reveal};

#[derive(Deserialize)]
struct Danger {
    irreversible: BTreeMap<String, String>,
    ordinary: BTreeSet<String>,
    none: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct Once {
    ops: BTreeMap<String, String>,
    not_once: BTreeMap<String, String>,
    commands: BTreeSet<String>,
}

static DANGER: LazyLock<Option<Danger>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../assets/cli/danger_ops.json")).ok()
});
static ONCE: LazyLock<Option<Once>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../../../assets/cli/once_ops.json")).ok());

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Tier {
    #[default]
    None,
    Ordinary,
    Irreversible(String),
}

impl Tier {
    pub fn stricter(self, other: Self) -> Result<Self, Exit> {
        match (&self, &other) {
            (Self::Irreversible(a), Self::Irreversible(b)) if a != b => Err(Exit::Usage),
            (Self::Irreversible(_), _) | (_, Self::None) => Ok(self),
            _ => Ok(other),
        }
    }
}

#[derive(Default)]
pub struct Marks {
    pub tier: Tier,
    pub once: bool,
    pub secret_response: bool,
    pub content: bool,
}

fn change_word(word: &str) -> bool {
    matches!(
        word,
        "delete"
            | "remove"
            | "purge"
            | "destroy"
            | "wipe"
            | "transfer"
            | "restore"
            | "forget"
            | "ban"
            | "unban"
            | "kick"
            | "leave"
            | "logout"
            | "block"
            | "unblock"
            | "revoke"
            | "reset"
            | "clear"
            | "close"
            | "reopen"
            | "cancel"
            | "deny"
            | "retract"
            | "unassign"
            | "unpin"
            | "timeout"
            | "grant"
            | "change"
    )
}

fn valid_word(word: &str) -> bool {
    (1..=128).contains(&word.len())
        && word.as_bytes()[0].is_ascii_lowercase()
        && word
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub struct Operation {
    id: String,
    tier: Tier,
    once: bool,
    content: bool,
    session: bool,
    fields: Fields,
}

impl Operation {
    pub fn derive(id: &str, marks: Marks, fields: Fields) -> Result<Self, Exit> {
        if id.len() > 128 || !valid_word(&id.replace('_', "-")) {
            return Err(Exit::Usage);
        }
        let id = id.replace('-', "_");
        let danger = DANGER.as_ref().ok_or(Exit::Error)?;
        let once = ONCE.as_ref().ok_or(Exit::Error)?;
        let floor = if let Some(verb) = danger.irreversible.get(&id) {
            Tier::Irreversible(verb.clone())
        } else if danger.ordinary.contains(&id) {
            Tier::Ordinary
        } else {
            if id.split('_').any(change_word)
                && !danger.none.contains_key(&id)
                && marks.tier == Tier::None
            {
                // Drop this operation from a runtime document until its tier is known.
                return Err(Exit::Usage);
            }
            Tier::None
        };
        let tier = floor.stricter(marks.tier)?;
        if let Tier::Irreversible(verb) = &tier
            && !valid_word(verb)
        {
            return Err(Exit::Usage);
        }
        let session = matches!(
            id.as_str(),
            "login"
                | "register"
                | "recover"
                | "create_session"
                | "finish"
                | "exchange_confirmation"
                | "exchange"
                | "forward_exchange"
                | "redeem_move_grant"
        );
        let once = marks.once
            || once.ops.contains_key(&id)
            || ((marks.secret_response || fields.marked()) && !once.not_once.contains_key(&id));
        let content = marks.content
            || matches!(
                id.as_str(),
                "send_channel_message"
                    | "send_dm_message"
                    | "send_thread_message"
                    | "edit_message"
                    | "forward_message"
                    | "create_poll"
                    | "add_option"
            );
        Ok(Self {
            id,
            tier,
            once,
            content,
            session,
            fields: if once || marks.secret_response {
                Fields::secret()
            } else {
                fields
            },
        })
    }

    /// Some endpoints combine several management actions. Bind the chosen action
    /// to its username before accepting a confirmation and reserve private output
    /// only when the response can contain a one-time password.
    pub fn site_action(mut self, action: &str, target: &str) -> Result<(Self, String), Exit> {
        if self.id != "admin_site_action" || !safe_target(target) {
            return Err(Exit::Usage);
        }
        match action {
            "temp_password" => {
                self.once = true;
                self.fields = Fields::secret();
            }
            "sign_out" | "delete" | "ban" => {}
            _ => return Err(Exit::Usage),
        }
        Ok((self, format!("{action}/{target}")))
    }

    pub fn once_command(path: &str) -> Result<bool, Exit> {
        Ok(ONCE.as_ref().ok_or(Exit::Error)?.commands.contains(path))
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn tier(&self) -> &Tier {
        &self.tier
    }

    pub fn carries_content(&self) -> bool {
        self.content
    }

    pub fn creates_session(&self) -> bool {
        self.session
    }

    pub fn shown_once(&self) -> bool {
        self.once
    }

    /// The caller resolves these facts for this exact destination and account. Only this
    /// callback can run the operation. A prompt or refused disclosure never reaches it.
    pub fn invoke(
        &self,
        request: Request<'_>,
        send: impl FnOnce(&str) -> Result<Vec<u8>, Exit>,
    ) -> Result<Output, Stop> {
        let permitted = self.authorize(&request)?;
        permitted.render(send(&self.id).map_err(Stop::Failed)?)
    }

    /// Reserve the same output policy for a command that must await the server.
    pub fn authorize(&self, request: &Request<'_>) -> Result<Authorized<'_>, Stop> {
        if self.once && request.reveal == Reveal::Withhold {
            return Err(Stop::Once);
        }
        if self.session && !request.terminal {
            return Err(Stop::Terminal);
        }
        if self.content {
            match request.place {
                Encryption::Clear => {}
                Encryption::Encrypted => return Err(Stop::Encrypted),
                Encryption::Unknown => return Err(Stop::UnknownEncryption),
            }
        }
        let tier = match &self.tier {
            Tier::None if request.always_confirm => &Tier::Ordinary,
            tier => tier,
        };
        confirm(tier, request)?;
        Ok(Authorized {
            fields: &self.fields,
            reveal: request.reveal,
        })
    }
}

pub struct Authorized<'a> {
    fields: &'a Fields,
    reveal: Reveal,
}

impl Authorized<'_> {
    pub fn render(self, response: Vec<u8>) -> Result<Output, Stop> {
        let bytes = Zeroizing::new(response);
        self.fields
            .render(&bytes, self.reveal)
            .map_err(Stop::Failed)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Encryption {
    #[default]
    Unknown,
    Encrypted,
    Clear,
}

impl Encryption {
    /// An instance-wide "on" switch alone says nothing about this particular place.
    pub fn resolve(place: Option<bool>, instance: Option<bool>) -> Self {
        match (place, instance) {
            (Some(true), _) => Self::Encrypted,
            (Some(false), _) | (None, Some(false)) => Self::Clear,
            _ => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub enum Consent<'a> {
    #[default]
    Absent,
    Yes,
    Flag {
        verb: &'a str,
        value: &'a str,
    },
    Typed(&'a str),
}

#[derive(Default)]
pub struct Request<'a> {
    pub terminal: bool,
    pub reveal: Reveal,
    pub place: Encryption,
    pub always_confirm: bool,
    pub target: Option<&'a str>,
    pub id_form: Option<&'a str>,
    pub consent: Consent<'a>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Terminal,
    Once,
    Encrypted,
    UnknownEncryption,
    Target,
    Confirm,
    TypeTarget { verb: String, shown: String },
    Declined,
    Failed(Exit),
}

impl Stop {
    pub fn exit(&self) -> Exit {
        match self {
            Self::Terminal => Exit::SignIn,
            Self::Once | Self::Target => Exit::Usage,
            Self::Encrypted | Self::UnknownEncryption => Exit::Refused,
            Self::Confirm | Self::TypeTarget { .. } | Self::Declined => Exit::Cancelled,
            Self::Failed(exit) => *exit,
        }
    }
}

fn safe_target(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.trim() == value
        && text(value, Mode::Name) == value
}

fn confirm(tier: &Tier, request: &Request<'_>) -> Result<(), Stop> {
    match tier {
        Tier::None => Ok(()),
        Tier::Ordinary => match request.consent {
            Consent::Yes => Ok(()),
            Consent::Typed("y" | "Y") if request.terminal => Ok(()),
            Consent::Absent if request.terminal => Err(Stop::Confirm),
            _ => Err(Stop::Declined),
        },
        Tier::Irreversible(verb) => {
            let alias = request.id_form.filter(|s| safe_target(s));
            let name = request.target.filter(|s| safe_target(s));
            let shown = name.or(alias).ok_or(Stop::Target)?;
            let answer = match request.consent {
                Consent::Typed(value) if request.terminal => value,
                Consent::Flag { verb: given, value } if given == verb.as_str() => value,
                Consent::Absent | Consent::Yes if request.terminal => {
                    return Err(Stop::TypeTarget {
                        verb: verb.clone(),
                        shown: shown.into(),
                    });
                }
                _ => return Err(Stop::Declined),
            };
            if Some(answer) == name || Some(answer) == alias {
                Ok(())
            } else {
                Err(Stop::Declined)
            }
        }
    }
}
