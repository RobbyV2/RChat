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

/// Why a post through a webhook of a P2P room is refused before it is queued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PostRefusal {
    /// Neither text nor a card.
    Empty,
    /// The queued form is larger than the room takes.
    TooLarge,
}

impl PostRefusal {
    pub const fn text(self) -> &'static str {
        match self {
            PostRefusal::Empty => "Send content or an embed",
            PostRefusal::TooLarge => "This post is too large for a P2P server",
        }
    }
}

/// Checks a post for a P2P room: `queued` is the size in bytes of the form the keeper device
/// signs, `most` the largest a room message may be. The text is never filtered.
pub fn check_post(
    content: &str,
    cards: usize,
    queued: usize,
    most: usize,
) -> Result<(), PostRefusal> {
    if content.trim().is_empty() && cards == 0 {
        return Err(PostRefusal::Empty);
    }
    if queued > most {
        return Err(PostRefusal::TooLarge);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_post_needs_content_and_a_fitting_size() {
        assert_eq!(check_post(" ", 0, 10, 100), Err(PostRefusal::Empty));
        assert_eq!(check_post("", 1, 10, 100), Ok(()));
        assert_eq!(check_post("hi", 0, 100, 100), Ok(()));
        assert_eq!(check_post("hi", 0, 101, 100), Err(PostRefusal::TooLarge));
    }
}
