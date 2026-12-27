//! Convenience paths for operations whose generated names carry a noun.
//! The generated command still owns validation, confirmation and dispatch.
use super::{Command, Exit, Result, requests::ApiArgs};
use clap::{Args, Subcommand};
use rchat_cli_core::api::{self, Entry};
use std::collections::BTreeMap;

#[derive(Args)]
pub(super) struct Verb {
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    #[command(external_subcommand)]
    Call(Vec<String>),
}

macro_rules! groups {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Subcommand)]
        pub(super) enum Group {
            $(
                #[command(name = $name, about = concat!("List or run ", $name, " operations."))]
                $variant(Verb),
            )+
        }
        pub(super) const GROUPS: &[&str] = &[$($name),+];

        impl Group {
            pub(super) fn command(self) -> Result<Option<Command>> {
                match self {
                    $(Self::$variant(verb) => resolve($name, verb),)+
                }
            }
        }
    };
}

groups!(
    Server => "server",
    Channel => "channel",
    Message => "message",
    Dm => "dm",
    Friend => "friend",
    Member => "member",
    User => "user",
    Role => "role",
    Poll => "poll",
    Webhook => "webhook",
    Report => "report",
    Forum => "forum",
    Letter => "letter",
    Widget => "widget",
    Encryption => "e2ee",
);

fn action_name<'a>(noun: &str, id: &'a str) -> Option<&'a str> {
    match (noun, id) {
        ("friend", "send_request") => return Some("request"),
        ("friend", "accept_request") => return Some("accept"),
        ("friend", "deny_request") => return Some("deny"),
        ("friend", "cancel_request") => return Some("cancel"),
        ("server", "list_my_servers") => return Some("list"),
        ("server", "remote_servers") => return Some("list_remote"),
        ("server", "remote_server") => return Some("get_remote"),
        ("message", "add_reaction") => return Some("react"),
        ("message", "remove_reaction") => return Some("unreact"),
        ("e2ee", "e2ee_me") => return Some("status"),
        _ => {}
    }
    let noun = if noun == "letter" { "letters" } else { noun };
    id.strip_prefix(&format!("{noun}_"))
        .or_else(|| id.strip_suffix(&format!("_{noun}")))
        .or_else(|| id.strip_suffix(&format!("_{noun}s")))
}

pub(super) fn operations(noun: &str) -> Result<BTreeMap<String, Entry>> {
    let mut names = BTreeMap::new();
    for entry in api::entries(false) {
        let Some(verb) = action_name(noun, entry.op.id) else {
            continue;
        };
        if entry.skipped().is_none() && names.insert(verb.replace('_', "-"), entry).is_some() {
            eprintln!("Two operations have the same short name. Use rchat-cli api.");
            return Err(Exit::Conflict);
        }
    }
    Ok(names)
}

fn resolve(noun: &str, verb: Verb) -> Result<Option<Command>> {
    let operations = operations(noun)?;
    let Some(Action::Call(mut args)) = verb.action else {
        use std::io::{self, Write};
        let mut out = io::stdout().lock();
        if noun == "dm" {
            writeln!(
                out,
                "dm call\tStart or answer a voice call. Use --open for the browser."
            )
            .map_err(|_| Exit::Error)?;
        }
        for (verb, entry) in operations {
            writeln!(out, "{noun} {verb}\t{}", entry.summary).map_err(|_| Exit::Error)?;
        }
        return Ok(None);
    };
    if noun == "dm" && args.first().is_some_and(|verb| verb == "call") {
        return super::voice::dm_call(args);
    }
    let entry = operations
        .get(args.first().ok_or(Exit::Usage)?)
        .ok_or_else(|| {
            eprintln!("Unknown operation. Run rchat-cli {noun} to see the available commands.");
            Exit::Usage
        })?;
    args[0] = entry.name();
    Ok(Some(Command::Api(ApiArgs::view(args))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dm_calls_use_the_browser_handoff() {
        let call = |args: &[&str]| Verb {
            action: Some(Action::Call(args.iter().map(|s| s.to_string()).collect())),
        };
        assert!(matches!(
            resolve("dm", call(&["call", "@alex", "--watch"])),
            Ok(Some(Command::Voice(_)))
        ));
        assert!(matches!(
            resolve("dm", call(&["call", "@alex", "--token", "value"])),
            Err(Exit::Usage)
        ));
        assert!(!operations("dm").unwrap().contains_key("call"));
    }
    #[test]
    fn generated_actions_are_unique_and_preserve_their_operation() {
        for noun in GROUPS {
            let entries = operations(noun).unwrap();
            assert!(!entries.is_empty());
            for entry in entries.values() {
                assert!(!entry.op.path.starts_with("/admin/"));
                assert!(entry.guard().is_ok());
            }
        }
        for (group, verb, id) in [
            ("message", "delete", "delete_message"),
            ("friend", "accept", "accept_request"),
            ("e2ee", "status", "e2ee_me"),
            ("server", "join", "join_server"),
            ("server", "list-remote", "remote_servers"),
            ("server", "get-remote", "remote_server"),
            ("letter", "list", "letters_list"),
        ] {
            assert_eq!(operations(group).unwrap()[verb].op.id, id);
        }
    }
}
