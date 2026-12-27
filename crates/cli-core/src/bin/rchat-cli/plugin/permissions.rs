//! Local review decisions. The Wasm host never exposes account capabilities.
use super::{Exit, Result, confirm, problem};
use rchat_plugin_manifest::Permissions;
use std::collections::BTreeSet;

pub(super) type Grants = BTreeSet<String>;

// Match the exact-host subset of plugins/perm_text.ts. No wildcard suffixes
// without the public-suffix policy, and no URL aliases for an IP address.
fn exact_host(host: &str) -> bool {
    host.len() <= 253
        && (host == "localhost" || host.contains('.'))
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && url::Host::parse(host).is_ok_and(|parsed| parsed.to_string() == host)
}

// Only offer powers with a terminal review. In particular, page code,
// clipboard access, capture and call controls have no CLI grant.
fn description(permission: &str) -> Option<&'static str> {
    Some(match permission {
        "read:profile" => "See your names, avatars and instances",
        "read:settings" => "See app settings, including appearance and calls",
        "read:places" => "See your servers, channels, DMs, unread counts and open places",
        "read:people" => "See members, friends, profiles and who is online",
        "read:calls" => "See who is in calls and who is talking",
        "read:command_log" => "Read your command log",
        "read:accessibility" => "See accessibility settings that may reveal a disability",
        "read:messages" => {
            "High risk. Read visible messages and encrypted message senders and times"
        }
        "read:p2p" => "High risk. See P2P identities, contacts, servers and messages",
        "read:encrypted" => "Critical. Read encrypted messages and see and hear encrypted calls",
        "act:navigate" => "Open places and panels",
        "act:settings" => "Change app settings, including appearance and calls",
        "act:account" => "Change your profile and status",
        "act:report" => "Send reports for you",
        "act:send" => "High risk. Send, edit and delete messages and react as you",
        "act:social" => "High risk. Send friend requests, open DMs and block people",
        "act:manage" => "High risk. Use your moderator and manager powers",
        "act:p2p" => "High risk. Act as your P2P identities",
        "ui:notify" => "Show notifications and toasts",
        "ui:open" => "Open links in your browser when you click them",
        "signals" => "Exchange data with other devices and reveal you use this plugin",
        "storage:sync" => "Store data on your instances where they can read it",
        "files:open" => "Read files you choose",
        "files:save" => "Save files where you choose",
        "net:*" => "Critical. Send and receive data from any website",
        p if p.strip_prefix("net:").is_some_and(exact_host) => {
            "High risk. Exchange data with this host"
        }
        _ => return None,
    })
}

fn declared(perms: &Permissions) -> impl Iterator<Item = &String> {
    perms.required.iter().chain(&perms.optional)
}

// Listing a repository skips incompatible releases without printing a
// diagnostic for each one. Direct inspection still explains each refusal.
pub(super) fn refusal(perms: &Permissions) -> Option<&'static str> {
    if declared(perms).any(|p| description(p).is_none()) {
        return Some("This plugin asks for a permission this build cannot grant.");
    }
    for required in [true, false] {
        let available = |wanted: &str| {
            perms.required.iter().any(|p| p == wanted)
                || (!required && perms.optional.iter().any(|p| p == wanted))
        };
        if available("read:encrypted") && !available("read:messages") {
            return Some("Encrypted access requires message access.");
        }
    }
    None
}

pub(super) fn validate(perms: &Permissions) -> Result<()> {
    match refusal(perms) {
        Some(message) => Err(problem(Exit::Refused, message)),
        None => Ok(()),
    }
}

pub(super) fn check(perms: &Permissions, grants: &Grants) -> Result<()> {
    if grants.len() > 128 {
        return Err(problem(
            Exit::Limit,
            "At most 128 permissions can be granted.",
        ));
    }
    if grants
        .iter()
        .any(|grant| !declared(perms).any(|p| p == grant))
    {
        return Err(problem(
            Exit::Refused,
            "The plugin did not request that permission.",
        ));
    }
    if grants.contains("read:encrypted") && !grants.contains("read:messages") {
        return Err(problem(
            Exit::Refused,
            "Grant read:messages before read:encrypted.",
        ));
    }
    Ok(())
}

pub(super) fn change(
    perms: &Permissions,
    grants: &Grants,
    permission: &str,
    grant: bool,
) -> Result<Grants> {
    let mut next = grants.clone();
    if grant {
        if !next.insert(permission.to_owned()) {
            return Err(problem(
                Exit::Conflict,
                "This permission is already granted.",
            ));
        }
    } else {
        if !next.remove(permission) {
            return Err(problem(Exit::Missing, "This permission is not granted."));
        }
        if permission == "read:messages" {
            next.remove("read:encrypted");
        }
    }
    check(perms, &next)?;
    Ok(next)
}

fn warn_egress(grants: &Grants) {
    if grants
        .iter()
        .any(|g| g.starts_with("read:") || g == "files:open")
        && grants.iter().any(|g| {
            g.starts_with("net:")
                || matches!(
                    g.as_str(),
                    "act:account"
                        | "act:report"
                        | "act:send"
                        | "act:social"
                        | "act:manage"
                        | "act:p2p"
                        | "ui:open"
                        | "signals"
                        | "storage:sync"
                )
        })
    {
        eprintln!(
            "Together, these permissions could let the plugin share what it reads with others."
        );
    }
}

pub(super) fn review(
    grants: &Grants,
    ask: &Grants,
    plan: &super::dependencies::Plan,
) -> Result<()> {
    let mut all = grants.clone();
    for dep in &plan.order {
        eprintln!(
            "Dependency  {}  {}  {}\nPackage SHA-256  {}",
            dep.id,
            dep.version,
            dep.signer.as_deref().unwrap_or("unsigned"),
            dep.hash
        );
        for grant in &dep.grants {
            eprintln!("  {grant}  {}", description(grant).ok_or(Exit::Refused)?);
        }
        all.extend(dep.grants.iter().cloned());
    }
    if grants.is_empty() {
        eprintln!("This plugin has no grants.");
    } else {
        eprintln!("This plugin's permissions");
        for grant in grants {
            eprintln!("  {grant}  {}", description(grant).ok_or(Exit::Refused)?);
        }
    }
    warn_egress(&all);
    for grant in ask {
        if matches!(grant.as_str(), "read:encrypted" | "net:*") {
            confirm(grant)?;
        }
    }
    Ok(())
}
