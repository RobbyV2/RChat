//! The arguments of a server command: what a run gave, checked against the command's own
//! definition the same way on both sides. Members and channels arrive as names the place
//! resolves; a role comes only from a choice whose options name their roles.

use std::collections::BTreeMap;

use crate::eval::{Event, Id};
use crate::model::{Arg, ArgKind, Trigger};

/// The longest member or channel argument.
pub const NAME_MAX: usize = 128;

/// Why a run's arguments don't fit its command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ArgProblem {
    Unknown(String),
    Missing(String),
    TooLong(String),
    NotANumber(String),
    OutOfRange(String),
    NotAChoice(String),
}

impl ArgProblem {
    /// What it says to the person who ran the command.
    pub fn text(&self) -> String {
        match self {
            ArgProblem::Unknown(n) => format!("This command has no {n}"),
            ArgProblem::Missing(n) => format!("Fill in {n}"),
            ArgProblem::TooLong(n) => format!("{n} is too long"),
            ArgProblem::NotANumber(n) => format!("{n} must be a whole number"),
            ArgProblem::OutOfRange(n) => format!("{n} is out of range"),
            ArgProblem::NotAChoice(n) => format!("Pick one of the choices for {n}"),
        }
    }

    /// The argument it is about.
    pub fn arg(&self) -> &str {
        match self {
            ArgProblem::Unknown(n)
            | ArgProblem::Missing(n)
            | ArgProblem::TooLong(n)
            | ArgProblem::NotANumber(n)
            | ArgProblem::OutOfRange(n)
            | ArgProblem::NotAChoice(n) => n,
        }
    }
}

/// The arguments `given` as command `args` takes them: trimmed, empty ones left out, each within
/// its kind's bounds, every required one there and no other.
pub fn checked(
    args: &[Arg],
    given: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, ArgProblem> {
    if let Some(name) = given.keys().find(|k| !args.iter().any(|a| &a.name == *k)) {
        return Err(ArgProblem::Unknown(name.clone()));
    }
    let mut out = BTreeMap::new();
    for a in args {
        let value = given.get(&a.name).map_or("", |v| v.trim());
        if value.is_empty() {
            if a.required {
                return Err(ArgProblem::Missing(a.name.clone()));
            }
            continue;
        }
        let long = |max: usize| value.chars().count() > max;
        match &a.kind {
            ArgKind::Text { max } if long(usize::from(*max)) => {
                return Err(ArgProblem::TooLong(a.name.clone()));
            }
            ArgKind::Member | ArgKind::Channel if long(NAME_MAX) => {
                return Err(ArgProblem::TooLong(a.name.clone()));
            }
            ArgKind::Number { min, max } => match value.parse::<i64>() {
                Ok(n) if n < *min || n > *max => {
                    return Err(ArgProblem::OutOfRange(a.name.clone()));
                }
                Ok(_) => {}
                Err(_) => return Err(ArgProblem::NotANumber(a.name.clone())),
            },
            ArgKind::Choice { options } if !options.iter().any(|o| o.label == value) => {
                return Err(ArgProblem::NotAChoice(a.name.clone()));
            }
            ArgKind::Text { .. } | ArgKind::Member | ArgKind::Channel | ArgKind::Choice { .. } => {}
        }
        out.insert(a.name.clone(), value.to_string());
    }
    Ok(out)
}

/// The role the choice argument `arg` of the event's command picked: the option the run chose,
/// when it names a role.
pub fn role_of(trigger: &Trigger, arg: &str, ev: &Event) -> Option<Id> {
    let Trigger::Command { args, .. } = trigger else {
        return None;
    };
    let picked = ev.args.get(arg)?;
    args.iter()
        .filter(|a| a.name == arg)
        .find_map(|a| match &a.kind {
            ArgKind::Choice { options } => options.iter().find(|o| &o.label == picked),
            ArgKind::Text { .. } | ArgKind::Member | ArgKind::Channel | ArgKind::Number { .. } => {
                None
            }
        })
        .and_then(|o| o.role.clone())
}

/// The arguments of the event's command, each by its kind: for templates, the place shows
/// members and channels by their names.
pub fn kinds<'a>(trigger: &'a Trigger, ev: &'a Event) -> Vec<(&'a str, &'a ArgKind, &'a str)> {
    let Trigger::Command { args, .. } = trigger else {
        return Vec::new();
    };
    args.iter()
        .filter_map(|a| {
            ev.args
                .get(&a.name)
                .map(|v| (a.name.as_str(), &a.kind, v.as_str()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ArgOption;

    fn arg(name: &str, required: bool, kind: ArgKind) -> Arg {
        Arg {
            name: name.into(),
            required,
            kind,
        }
    }

    fn given(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn defs() -> Vec<Arg> {
        vec![
            arg("who", true, ArgKind::Member),
            arg("note", false, ArgKind::Text { max: 5 }),
            arg("n", false, ArgKind::Number { min: 1, max: 9 }),
            arg(
                "team",
                false,
                ArgKind::Choice {
                    options: vec![
                        ArgOption {
                            label: "Red".into(),
                            role: Some(Id::Num(4)),
                        },
                        ArgOption {
                            label: "Blue".into(),
                            role: None,
                        },
                    ],
                },
            ),
        ]
    }

    #[test]
    fn arguments_are_trimmed_and_checked_against_their_kinds() {
        let d = defs();
        assert_eq!(
            checked(&d, &given(&[("who", " bob "), ("note", ""), ("n", "3")])),
            Ok(given(&[("who", "bob"), ("n", "3")]))
        );
        let refused = |pairs: &[(&str, &str)]| checked(&d, &given(pairs)).err();
        assert_eq!(refused(&[]), Some(ArgProblem::Missing("who".into())));
        assert_eq!(
            refused(&[("who", "bob"), ("x", "1")]),
            Some(ArgProblem::Unknown("x".into()))
        );
        assert_eq!(
            refused(&[("who", "bob"), ("note", "toolong")]),
            Some(ArgProblem::TooLong("note".into()))
        );
        assert_eq!(
            refused(&[("who", "bob"), ("n", "ten")]),
            Some(ArgProblem::NotANumber("n".into()))
        );
        assert_eq!(
            refused(&[("who", "bob"), ("n", "10")]),
            Some(ArgProblem::OutOfRange("n".into()))
        );
        assert_eq!(
            refused(&[("who", "bob"), ("team", "Green")]),
            Some(ArgProblem::NotAChoice("team".into()))
        );
        assert!(refused(&[("who", &"x".repeat(NAME_MAX + 1))]).is_some());
    }

    #[test]
    fn a_role_comes_only_from_the_option_picked() {
        let trigger = Trigger::Command {
            name: "team".into(),
            description: String::new(),
            args: defs(),
            channels: Default::default(),
        };
        let ev = |team: &str| Event {
            kind: "command".into(),
            args: given(&[("who", "bob"), ("team", team)]),
            ..Event::default()
        };
        assert_eq!(role_of(&trigger, "team", &ev("Red")), Some(Id::Num(4)));
        assert_eq!(role_of(&trigger, "team", &ev("Blue")), None);
        assert_eq!(role_of(&trigger, "who", &ev("Red")), None);
    }

    #[test]
    fn a_command_trigger_takes_its_own_runs_whose_arguments_fit() {
        let trigger = Trigger::Command {
            name: "thanks".into(),
            description: String::new(),
            args: defs(),
            channels: Default::default(),
        };
        let run = |name: &str, args: &[(&str, &str)]| Event {
            kind: "command".into(),
            channel: Some(Id::Num(3)),
            command: Some(name.into()),
            args: given(args),
            ..Event::default()
        };
        assert!(crate::eval::triggered(
            &trigger,
            &run("thanks", &[("who", "bob")])
        ));
        assert!(!crate::eval::triggered(
            &trigger,
            &run("other", &[("who", "bob")])
        ));
        assert!(!crate::eval::triggered(&trigger, &run("thanks", &[])));
        assert!(!crate::eval::triggered(
            &trigger,
            &Event {
                kind: "message_sent".into(),
                ..run("thanks", &[("who", "bob")])
            }
        ));
    }
}
