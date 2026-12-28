//! Familiar view names with the same generated argument, scope, output and
//! confirmation policies as the underlying operations.
use super::{Command, Page, requests::ApiArgs};
use clap::{Args, Subcommand};

#[derive(Subcommand)]
pub(super) enum View {
    /// List channels in a server.
    Channels { server: String },
    /// List a server's roles.
    Roles { server: String },
    /// Show the latest replies to a message.
    Thread {
        message: i64,
        #[arg(long)]
        before: Option<i64>,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Show unread counts.
    #[command(after_help = rchat_cli_core::api::READ_STATE_HELP)]
    Unread,
    /// Show notifications for this account.
    Inbox {
        /// Include notifications for threads and posts you follow.
        #[arg(long, value_parser = ["follows"], required_if_eq("kind", "following"))]
        include: Option<String>,
        /// Restrict notifications to one category. Following also requires --include follows.
        #[arg(long, value_parser = ["mentions", "replies", "reactions", "friends", "events", "following"])]
        kind: Option<String>,
        /// Show only notifications from a named server.
        #[arg(long, conflicts_with = "dms")]
        server: Option<String>,
        /// Show notifications from direct messages.
        #[arg(long)]
        dms: bool,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// List friend requests.
    Requests {
        #[arg(long)]
        outgoing: bool,
        #[command(flatten)]
        page: Page,
    },
    /// List blocked accounts.
    Blocked(Page),
    /// Search the messages visible to this account.
    Search {
        query: String,
        #[arg(long)]
        server: Option<String>,
        #[arg(long)]
        channel: Option<i64>,
        #[arg(long)]
        from: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Show who reacted to a message.
    Reactions { message: i64, emoji: String },
    /// Show the voters on a poll.
    Voters {
        poll: i64,
        #[arg(long)]
        option: Option<i64>,
        #[command(flatten)]
        page: Page,
    },
    /// Read the server audit log.
    Audit(ServerPage),
    /// List banned accounts.
    Bans(ServerPage),
    /// List webhooks for a server.
    Webhooks { server: String },
    /// List Letters from a folder.
    Letters {
        #[arg(long)]
        folder: Option<String>,
        #[arg(long)]
        limit: Option<u32>,
        #[arg(long)]
        offset: Option<u32>,
    },
}

#[derive(Args)]
pub(super) struct ServerPage {
    server: String,
    #[command(flatten)]
    page: Page,
}

fn argument(words: &mut Vec<String>, flag: &str, value: Option<impl ToString>) {
    if let Some(value) = value {
        words.push(format!("--{flag}={}", value.to_string()));
    }
}

impl Page {
    fn add_to(self, words: &mut Vec<String>) {
        if self.all {
            words.push("--all".into());
        }
        argument(words, "limit", self.limit);
    }
}

impl View {
    pub(super) fn command(self) -> Command {
        let words = match self {
            Self::Channels { server } => {
                return Command::Api(ApiArgs::project(server, "channels"));
            }
            Self::Roles { server } => return Command::Api(ApiArgs::project(server, "roles")),
            Self::Unread => vec!["unreads".into()],
            Self::Thread {
                message,
                before,
                limit,
            } => {
                let mut words = vec!["thread-messages".into(), message.to_string()];
                argument(&mut words, "limit", limit);
                argument(&mut words, "before", before);
                words
            }
            Self::Inbox {
                include,
                kind,
                server,
                dms,
                unread,
                limit,
                cursor,
            } => {
                let mut words = vec!["list-inbox".into()];
                argument(&mut words, "include", include);
                argument(&mut words, "kind", kind);
                argument(&mut words, "server", server);
                argument(&mut words, "dms", dms.then_some(true));
                argument(&mut words, "unread", unread.then_some(true));
                argument(&mut words, "limit", limit);
                argument(&mut words, "cursor", cursor);
                words
            }
            Self::Requests { outgoing, page } => {
                let mut words = vec!["list-requests".into(), format!("--incoming={}", !outgoing)];
                page.add_to(&mut words);
                words
            }
            Self::Blocked(page) => return page.command("list-blocks", None),
            Self::Audit(s) => return s.page.command("list-audit", Some(s.server)),
            Self::Bans(s) => return s.page.command("list-bans", Some(s.server)),
            Self::Webhooks { server } => vec!["list-webhooks".into(), server],
            Self::Reactions { message, emoji } => {
                vec!["list-reactors".into(), message.to_string(), emoji]
            }
            Self::Voters { poll, option, page } => {
                let mut words = vec!["list-voters".into(), poll.to_string()];
                argument(&mut words, "option", option);
                page.add_to(&mut words);
                words
            }
            Self::Letters {
                folder,
                limit,
                offset,
            } => {
                let mut words = vec!["letters-list".into()];
                argument(&mut words, "folder", folder);
                argument(&mut words, "limit", limit);
                argument(&mut words, "offset", offset);
                words
            }
            Self::Search {
                query,
                server,
                channel,
                from,
                all,
            } => {
                let mut words = vec!["search-messages".into(), format!("--q={query}")];
                argument(&mut words, "server", server);
                argument(&mut words, "channel-id", channel);
                argument(&mut words, "from", from);
                if all {
                    words.push("--all".into());
                }
                words
            }
        };
        Command::Api(ApiArgs::view(words))
    }
}
