use serde::{Deserialize, Serialize};

/// How people join a server: `name` (anyone who knows its name), `invite` (only with an invite
/// link, or a password the managers made), `password` (its name and its password) or `closed`
/// (nobody new).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = JoinMode))]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Name,
    Invite,
    Password,
    Closed,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Name => "name",
            Mode::Invite => "invite",
            Mode::Password => "password",
            Mode::Closed => "closed",
        }
    }

    pub fn parse(stored: &str) -> Option<Mode> {
        match stored {
            "name" => Some(Mode::Name),
            "invite" => Some(Mode::Invite),
            "password" => Some(Mode::Password),
            "closed" => Some(Mode::Closed),
            _ => None,
        }
    }

    /// Whether people find the server by its name (on a hosted server its key is its lowercase
    /// name; a P2P room's link is enough). Only these may be listed in search.
    pub fn by_name(self) -> bool {
        match self {
            Mode::Name | Mode::Password => true,
            Mode::Invite | Mode::Closed => false,
        }
    }
}

/// Whether a server of `mode` may be listed in server search.
pub fn listable(mode: Mode) -> bool {
    mode.by_name()
}

/// What someone shows to join.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proof {
    /// Nothing: the server's name, or a P2P room's link.
    None,
    /// An invite: a link or a P2P code, or an extra password the managers made.
    Code,
    /// The server's own password.
    Password,
    /// A P2P invite to a contact.
    Contact,
}

/// Whether a server of `mode` lets someone in with `proof`.
pub fn admits(mode: Mode, proof: Proof) -> bool {
    match (mode, proof) {
        (Mode::Closed, _) => false,
        (Mode::Name, _) => true,
        (Mode::Invite, Proof::Code | Proof::Contact) => true,
        (Mode::Invite, Proof::None | Proof::Password) => false,
        (Mode::Password, Proof::Code | Proof::Contact | Proof::Password) => true,
        (Mode::Password, Proof::None) => false,
    }
}

/// What a change of join mode does besides the mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switch {
    /// The invites made so far stop working: the server opened to everyone, or closed.
    pub revoke_codes: bool,
    /// The server gets an invite link of its own.
    pub standing_link: bool,
}

/// What switching from `from` to `to` does.
pub fn switch(from: Mode, to: Mode) -> Switch {
    let changed = from != to;
    Switch {
        revoke_codes: changed && matches!(to, Mode::Name | Mode::Closed),
        standing_link: changed && to == Mode::Invite,
    }
}

#[cfg(test)]
mod tests {
    use super::{Mode, Proof, Switch, admits, listable, switch};

    const CASES: &str = include_str!("../../../assets/join_mode_cases.json");

    fn mode(name: &serde_json::Value) -> Mode {
        Mode::parse(name.as_str().expect("mode")).expect("a mode")
    }

    fn proof(name: &serde_json::Value) -> Proof {
        match name.as_str().expect("proof") {
            "none" => Proof::None,
            "code" => Proof::Code,
            "password" => Proof::Password,
            "contact" => Proof::Contact,
            other => panic!("proof {other}"),
        }
    }

    #[test]
    fn the_cases_hold() {
        let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
        for c in cases["admits"].as_array().expect("admits") {
            assert_eq!(
                admits(mode(&c["mode"]), proof(&c["proof"])),
                c["ok"].as_bool().expect("ok"),
                "{c}"
            );
        }
        for c in cases["modes"].as_array().expect("modes") {
            let m = mode(&c["mode"]);
            assert_eq!(
                listable(m),
                c["listable"].as_bool().expect("listable"),
                "{c}"
            );
            assert_eq!(Mode::parse(m.as_str()), Some(m));
        }
        for c in cases["switch"].as_array().expect("switch") {
            assert_eq!(
                switch(mode(&c["from"]), mode(&c["to"])),
                Switch {
                    revoke_codes: c["revoke_codes"].as_bool().expect("revoke"),
                    standing_link: c["standing_link"].as_bool().expect("standing"),
                },
                "{c}"
            );
        }
        assert_eq!(Mode::parse("Name"), None);
    }
}
