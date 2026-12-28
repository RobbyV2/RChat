//! Discover commands from the bundled user API. Only the operation name is
//! translated. The API parser owns all arguments, policy checks and dispatch.
use super::{Command, Exit, Result, requests::ApiArgs};
use clap::{Args, Subcommand};
use rchat_cli_core::api::{self, Entry};
use std::{
    collections::BTreeMap,
    io::{self, Write},
    sync::LazyLock,
};

#[cfg(test)]
#[path = "actions/tests.rs"]
mod tests;

#[derive(Args)]
#[command(disable_help_flag = true, disable_help_subcommand = true)]
pub(super) struct Verb {
    /// List this group's actions and their summaries.
    #[arg(long, short = 'h')]
    help: bool,
    #[command(subcommand)]
    action: Option<Action>,
}

#[derive(Subcommand)]
enum Action {
    #[command(external_subcommand)]
    Call(Vec<String>),
}

// Keep the outer parser small. Even general help can run without parsing
// OpenAPI. Each tag supplies a default home for new operations in that tag.
macro_rules! groups {
    ($($variant:ident => $name:literal, $about:literal $(, $tag:literal)*;)+) => {
        #[derive(Subcommand)]
        pub(super) enum Group {
            $(
                #[command(name = $name, about = $about,
                    after_help = concat!("Run rchat-cli ", $name, " to list the available actions."))]
                $variant(Verb),
            )+
        }
        pub(super) const GROUPS: &[&str] = &[$($name),+];

        fn tag_group(tag: &str) -> &'static str {
            match tag {
                $($($tag => $name,)*)+
                _ => "service",
            }
        }

        impl Group {
            pub(super) fn command(self) -> Result<Option<Command>> {
                match self {
                    $(Self::$variant(verb) => resolve($name, verb),)+
                }
            }
        }
    };
}

groups! {
    ActivityPub => "activitypub", "Discover, follow and interact with ActivityPub accounts.", "ActivityPub";
    App => "app", "Manage workspace apps, records, documents and sheets.", "Apps";
    Application => "application", "Manage application registrations and authorizations.", "Applications";
    Auth => "auth", "List and run authentication operations.", "Auth";
    Automation => "automation", "Manage server automations.";
    Channel => "channel", "Manage channels, categories, follows and tickets.", "Channels";
    Dm => "dm", "Open direct conversations, read messages or start a call.", "Direct messages";
    Encryption => "e2ee", "Inspect and manage end-to-end encryption.", "End-to-end encryption";
    Federation => "federation", "Look up federated hosts, profiles and invites.";
    Feed => "feed", "Read the social feed and posts from followed accounts.";
    Find => "find", "Search messages, servers, users and listings.", "Search";
    Forum => "forum", "Manage forum posts, votes, tags and moderators.", "Forums";
    Friend => "friend", "Manage friends, requests and privacy.", "Friends";
    Instance => "instance", "Inspect this instance and its services.", "Instance";
    Invite => "invite", "Look up server invitations.", "Invites";
    Letter => "letter", "Read and manage Letters, drafts and rules.", "Letters";
    Media => "media", "Upload and download files, avatars and GIFs.", "Media";
    Member => "member", "List, search and manage server members.", "Members";
    Mesh => "mesh", "Manage mesh settings, devices and pairings.", "Mesh";
    Message => "message", "Read and manage messages, threads and reactions.", "Messages", "Threads", "Offline";
    Moderation => "moderation", "Review and moderate a server.", "Moderation";
    Notification => "notification", "List and mark inbox notifications as read.", "Inbox";
    Poll => "poll", "Manage polls, options and votes.", "Polls";
    Post => "post", "Read and manage profile posts, reactions and follows.";
    Profile => "profile", "View profiles and edit your account profile.";
    Push => "push", "Manage notification rules and push subscriptions.", "Push";
    Remote => "remote", "Browse and use remote servers through this instance.";
    Report => "report", "File and review reports.", "Reports";
    Role => "role", "Manage server roles and permissions.", "Roles";
    Scheduled => "scheduled", "Manage scheduled messages.", "Scheduled messages";
    Seal => "seal", "Manage encryption jobs.", "Encryption";
    Server => "server", "Join and manage servers.", "Servers";
    Service => "service", "Inspect service health and readiness.", "Health", "Realtime";
    Settings => "settings", "Read site settings and manage account preferences.", "Account";
    Trust => "trust", "Inspect and manage proof of work.", "Trust";
    User => "user", "Look up users and manage blocks.", "Users", "Blocking";
    Webhook => "webhook", "Manage webhooks, deliveries and subscriptions.", "Webhooks";
    Widget => "widget", "Manage widgets and guest access.", "Widgets";
}

// Keep every earlier shorthand, including operations from other tags such
// as `member ban` (Moderation) and `message send-dm` (Direct messages).
const ORIGINAL: &[&str] = &[
    "server", "channel", "message", "dm", "friend", "member", "user", "role", "poll", "webhook",
    "report", "forum", "letter", "widget", "e2ee",
];

fn shorten<'a>(noun: &str, id: &'a str) -> Option<&'a str> {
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
    let suffix = |s: &'a str| s.strip_suffix(noun)?.strip_suffix('_');
    id.strip_prefix(noun)
        .and_then(|rest| rest.strip_prefix('_'))
        .or_else(|| suffix(id))
        .or_else(|| suffix(id.strip_suffix('s')?))
}

// Some families span several tags, or share one with unrelated operations.
// Strip only whole words. For everything else keep the full operation ID.
pub(super) fn primary(tag: &str, id: &'static str) -> (&'static str, &'static str) {
    match id {
        "social_feed" => return ("feed", "list"),
        "get_settings" => return ("settings", "get"),
        "request" => return ("settings", "request_deletion"),
        "cancel" => return ("settings", "cancel_deletion"),
        "workspace_app" => return ("app", "get"),
        "workspace_apps" => return ("app", "list"),
        "list_inbox" => return ("notification", "list"),
        "instance" => return ("instance", "get"),
        "send_scheduled_now" => return ("scheduled", "send_now"),
        "list_runs" | "post_role_panel" => return ("automation", id),
        _ => {}
    }
    if let Some(verb) = id.strip_prefix("profile_posts_") {
        return ("post", shorten("post", verb).unwrap_or(verb));
    }
    for (prefix, noun) in [
        ("remote_", "remote"),
        ("app_", "app"),
        ("fed_", "federation"),
        ("search_", "find"),
        ("pow_", "trust"),
    ] {
        if let Some(verb) = id.strip_prefix(prefix) {
            return (noun, verb);
        }
    }
    if let Some(verb) = shorten("automation", id) {
        return ("automation", verb);
    }
    let noun = tag_group(tag);
    (noun, shorten(noun, id).unwrap_or(id))
}

fn aliases(id: &str) -> &'static [(&'static str, &'static str)] {
    match id {
        "social_feed" => &[("feed", "social")],
        "activitypub_feed" => &[("feed", "activitypub")],
        "profile_posts_following" => &[("feed", "following")],
        "profile_posts_remote_following" => &[("feed", "remote")],
        "profile_posts_saved" => &[("feed", "saved")],
        "profile_posts_list" => &[("profile", "posts")],
        "profile" => &[("profile", "get")],
        "me" => &[("profile", "me")],
        "patch_me" => &[("profile", "update")],
        "get_settings" => &[("instance", "settings")],
        "forum_posts_list" => &[("forum", "posts")],
        "send_channel_message" => &[("channel", "send")],
        "send_dm_message" => &[("dm", "send")],
        _ => &[],
    }
}

type Verbs = BTreeMap<String, &'static Entry>;
type Catalog = BTreeMap<&'static str, Verbs>;

#[derive(Default)]
struct Candidates(BTreeMap<(&'static str, String), Vec<&'static Entry>>);

impl Candidates {
    fn add(&mut self, noun: &'static str, verb: &str, entry: &'static Entry) {
        let entries = self.0.entry((noun, verb.replace('_', "-"))).or_default();
        if !entries.iter().any(|e| e.op.id == entry.op.id) {
            entries.push(entry);
        }
    }

    // Never let registry order decide what a short command means. Reserve
    // op- for the full names of ambiguous actions and built-in command names.
    fn finish(self) -> Result<Catalog> {
        let mut catalog = Catalog::new();
        for ((noun, verb), choices) in self.0 {
            let group = catalog.entry(noun).or_default();
            let use_id = choices.len() > 1
                || verb.starts_with("op-")
                || matches!(verb.as_str(), "" | "help")
                || (noun == "dm" && verb == "call");
            for entry in choices {
                let key = if use_id {
                    format!("op-{}", entry.name())
                } else {
                    verb.clone()
                };
                if let Some(other) = group.insert(key, entry)
                    && other.op.id != entry.op.id
                {
                    return Err(Exit::Conflict);
                }
            }
        }
        Ok(catalog)
    }
}

pub(super) fn catalog() -> Result<&'static Catalog> {
    static ENTRIES: LazyLock<Vec<Entry>> = LazyLock::new(|| {
        api::entries(false)
            .filter(|e| e.skipped().is_none())
            .collect()
    });
    static INDEX: LazyLock<Result<Catalog>> = LazyLock::new(|| {
        let mut names = Candidates::default();
        for entry in ENTRIES.iter() {
            let id = entry.op.id;
            let (noun, verb) = primary(entry.tag, id);
            names.add(noun, verb, entry);
            for &noun in ORIGINAL {
                if let Some(verb) = shorten(noun, id) {
                    names.add(noun, verb, entry);
                }
            }
            for &(noun, verb) in aliases(id) {
                names.add(noun, verb, entry);
            }
        }
        names.finish()
    });
    INDEX.as_ref().map_err(|&exit| exit)
}

pub(super) fn operations(noun: &str) -> Result<Verbs> {
    catalog()?.get(noun).cloned().ok_or(Exit::Usage)
}

fn list(noun: &str, operations: &Verbs, help: bool, mut out: impl Write) -> io::Result<()> {
    if help {
        writeln!(out, "Run rchat-cli {noun} <action> --help for arguments.")?;
    }
    if noun == "dm" {
        writeln!(
            out,
            "dm call\tStart or answer a voice call. Use --open for the browser."
        )?;
    }
    for (verb, entry) in operations {
        writeln!(out, "{noun} {verb}\t{}", entry.summary)?;
    }
    Ok(())
}

fn resolve(noun: &str, verb: Verb) -> Result<Option<Command>> {
    let call = verb.action.filter(|_| !verb.help);
    let Some(Action::Call(mut args)) = call else {
        let operations = catalog()?.get(noun).ok_or(Exit::Usage)?;
        return match list(noun, operations, verb.help, io::stdout().lock()) {
            Ok(()) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(None),
            Err(_) => Err(Exit::Error),
        };
    };
    let name = args.first().ok_or(Exit::Usage)?;
    if noun == "dm" && name == "call" {
        return super::voice::dm_call(args);
    }
    let entry = catalog()?
        .get(noun)
        .and_then(|verbs| verbs.get(name))
        .ok_or_else(|| {
            eprintln!("Unknown operation. Run rchat-cli {noun} to see the available commands.");
            Exit::Usage
        })?;
    if args.len() == 2 && matches!(args[1].as_str(), "--help" | "-h") {
        entry
            .command()?
            .bin_name(format!("rchat-cli {noun} {name}"))
            .print_long_help()
            .map_err(|_| Exit::Error)?;
        return Ok(None);
    }
    args[0] = entry.name();
    Ok(Some(Command::Api(ApiArgs::view(args))))
}
