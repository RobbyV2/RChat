const AUTHOR_PREFIX: &str = "@webhook:";

/// The events an outgoing webhook can subscribe to.
pub const EVENTS: [&str; 9] = [
    "message.created",
    "message.updated",
    "message.deleted",
    "member.joined",
    "member.left",
    "reaction.added",
    "reaction.removed",
    "poll.ended",
    "automation.action",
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

/// What an outgoing delivery says about its event, whichever place it happened in. `M` is a
/// message, `U` a person and `I` an id as that place writes them.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug, PartialEq)]
pub enum Data<M, U, I> {
    Message(M),
    Deleted {
        channel_id: I,
        thread_root_id: Option<I>,
        ids: Vec<I>,
    },
    Joined(U),
    Left {
        username: String,
        kicked: bool,
        banned: bool,
    },
    Reaction {
        message_id: I,
        channel_id: Option<I>,
        thread_root_id: Option<I>,
        emoji: String,
        user: U,
        count: i64,
    },
    Automation {
        automation_id: I,
        trigger: String,
        channel_id: Option<I>,
        message_id: Option<I>,
        at: i64,
    },
    Ping {
        webhook_id: i64,
    },
}

/// The `data` object of a delivery.
#[cfg(not(target_arch = "wasm32"))]
pub fn data<M, U, I>(of: &Data<M, U, I>) -> serde_json::Value
where
    M: serde::Serialize,
    U: serde::Serialize,
    I: serde::Serialize,
{
    match of {
        Data::Message(message) => serde_json::json!({ "message": message }),
        Data::Deleted {
            channel_id,
            thread_root_id,
            ids,
        } => serde_json::json!({
            "channel_id": channel_id,
            "thread_root_id": thread_root_id,
            "ids": ids,
        }),
        Data::Joined(user) => serde_json::json!({ "user": user }),
        Data::Left {
            username,
            kicked,
            banned,
        } => serde_json::json!({
            "username": username,
            "kicked": kicked,
            "banned": banned,
        }),
        Data::Reaction {
            message_id,
            channel_id,
            thread_root_id,
            emoji,
            user,
            count,
        } => serde_json::json!({
            "message_id": message_id,
            "channel_id": channel_id,
            "thread_root_id": thread_root_id,
            "emoji": emoji,
            "user": user,
            "count": count,
        }),
        Data::Automation {
            automation_id,
            trigger,
            channel_id,
            message_id,
            at,
        } => serde_json::json!({
            "automation_id": automation_id,
            "trigger": trigger,
            "channel_id": channel_id,
            "message_id": message_id,
            "at": at,
        }),
        Data::Ping { webhook_id } => serde_json::json!({ "webhook_id": webhook_id }),
    }
}

/// The JSON body of a delivery. `server` is the server's name, or the id of a P2P room.
#[cfg(not(target_arch = "wasm32"))]
pub fn envelope(
    delivery: i64,
    hook: i64,
    server: &str,
    event: &str,
    created_at: i64,
    data: &serde_json::Value,
) -> String {
    serde_json::json!({
        "id": delivery,
        "webhook_id": hook,
        "type": event,
        "server": server,
        "created_at": created_at,
        "data": data,
    })
    .to_string()
}

/// The event name as deliveries carry it, for a name a queue stored.
pub fn known_event(event: &str) -> Option<&'static str> {
    EVENTS
        .iter()
        .chain(&["ping"])
        .copied()
        .find(|known| *known == event)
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

    #[test]
    fn deliveries_keep_one_shape_for_every_place() {
        let gone: Data<(), (), &str> = Data::Deleted {
            channel_id: "c",
            thread_root_id: None,
            ids: vec!["a", "b"],
        };
        let body = envelope(7, 3, "room", "message.deleted", 9, &data(&gone));
        assert_eq!(
            body,
            r#"{"created_at":9,"data":{"channel_id":"c","ids":["a","b"],"thread_root_id":null},"id":7,"server":"room","type":"message.deleted","webhook_id":3}"#
        );
        let left: Data<(), (), i64> = Data::Left {
            username: "ann".to_string(),
            kicked: true,
            banned: false,
        };
        assert_eq!(
            data(&left).to_string(),
            r#"{"banned":false,"kicked":true,"username":"ann"}"#
        );
        assert_eq!(known_event("ping"), Some("ping"));
        assert_eq!(known_event("poll.ended"), Some("poll.ended"));
        assert_eq!(known_event("other"), None);
    }
}
