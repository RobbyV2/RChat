const AUTHOR_PREFIX: &str = "@webhook:";

/// The events an outgoing webhook can subscribe to.
pub const EVENTS: [&str; 8] = [
    "message.created",
    "message.updated",
    "message.deleted",
    "member.joined",
    "member.left",
    "reaction.added",
    "reaction.removed",
    "poll.ended",
];

/// The message author key of an incoming webhook. It starts with `@`, which usernames cannot
/// contain, so it never names an account.
pub fn author_key(id: i64) -> String {
    format!("{AUTHOR_PREFIX}{id}")
}

/// The webhook id of an author key.
pub fn hook_of(author: &str) -> Option<i64> {
    author.strip_prefix(AUTHOR_PREFIX)?.parse().ok()
}
