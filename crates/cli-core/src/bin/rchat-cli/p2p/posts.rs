//! Live operations on messages obtained from this identity's visible history.
//! Only the SDK constructs, signs and transmits events.
use super::{Exit, Result, display, failure, identity, rooms};
use rchat_client::{Channel, Error, Identity, Message, Secret};
use rchat_p2p_native::core::proto::content;
use serde_json::json;
use std::time::Duration;
use tokio::time::{Instant, sleep_until, timeout_at};

#[derive(clap::Subcommand)]
pub(super) enum Action {
    /// Reply to a message with a live peer. Replies are not queued offline.
    Reply {
        #[command(flatten)]
        post: Post,
        /// Post under this top-level message instead of quoting it in the channel.
        #[arg(long, conflicts_with = "thread")]
        in_thread: bool,
        /// Omit or use - for a private prompt.
        text: Option<String>,
    },
    /// Edit your own message with a live peer. No storage receipt is available.
    Edit {
        #[command(flatten)]
        post: Post,
        /// Omit or use - for a private prompt.
        text: Option<String>,
    },
    /// Redact your own message after typing its ID. No storage receipt is available.
    #[command(alias = "redact")]
    Delete(Post),
    /// Add a reaction with a live peer. No storage receipt is available.
    React(Reaction),
    /// Remove your reaction with a live peer. No storage receipt is available.
    Unreact(Reaction),
}

#[derive(clap::Args)]
pub(super) struct Post {
    #[command(flatten)]
    target: rooms::Target,
    /// Exact signed message ID from p2p read.
    #[arg(value_parser = event_id)]
    message: String,
    /// Select a message inside this thread.
    #[arg(long, value_name = "ROOT", value_parser = event_id)]
    thread: Option<String>,
    /// For a server, dial a member using their saved DM room ID.
    #[arg(long, value_name = "DM_ROOM")]
    via: Option<String>,
    /// Seconds to connect and, for a reply, wait for a storage receipt.
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..=60))]
    wait: Option<u64>,
}

#[derive(clap::Args)]
pub(super) struct Reaction {
    #[command(flatten)]
    post: Post,
    /// One Unicode emoji.
    #[arg(value_parser = emoji)]
    emoji: String,
}

pub(super) fn event_id(value: &str) -> std::result::Result<String, &'static str> {
    content::is_event_id(&json!(value))
        .then(|| value.to_owned())
        .ok_or("Use a complete signed message ID from p2p read.")
}

fn emoji(value: &str) -> std::result::Result<String, &'static str> {
    emojis::get(value)
        .map(|e| e.as_str().to_owned())
        .ok_or("Use exactly one Unicode emoji.")
}

pub(super) async fn page(
    channel: &Channel,
    root: Option<&Message>,
    before: Option<i64>,
) -> Result<Vec<Message>> {
    let rows = match root {
        Some(post) => post.replies(before).await,
        None => channel.history(before).await,
    }
    .map_err(failure)?;
    let mut upper = before;
    for row in rows.iter().rev() {
        let raw = row.peer_raw().ok_or(Exit::Refused)?;
        if row.channel().place().id() != channel.place().id()
            || row.channel().id() != channel.id()
            || raw["c"]["thread"].as_str() != root.map(Message::id)
            || row.before() <= 0
            || upper.is_some_and(|limit| row.before() >= limit)
        {
            return Err(Exit::Conflict);
        }
        upper = Some(row.before());
    }
    Ok(rows)
}

// The SDK pages from newest to oldest, returning each page in receipt order.
// Search only the selected conversation, including for the root of a thread.
pub(super) async fn find(channel: &Channel, root: Option<&Message>, id: &str) -> Result<Message> {
    let mut before = None;
    loop {
        let rows = page(channel, root, before).await?;
        let Some(first) = rows.first() else {
            eprintln!("No visible message with that ID here. Check p2p read and --thread ROOT.");
            return Err(Exit::Missing);
        };
        before = Some(first.before());
        if let Some(post) = rows.into_iter().find(|row| row.id() == id) {
            return Ok(post);
        }
    }
}

enum Change {
    Reply(Secret<String>, bool),
    Edit(Secret<String>),
    Delete,
    React(String, bool),
}

impl Action {
    pub(super) fn wait(&mut self) -> &mut Option<u64> {
        let post = match self {
            Self::Reply { post, .. } | Self::Edit { post, .. } | Self::Delete(post) => post,
            Self::React(r) | Self::Unreact(r) => &mut r.post,
        };
        &mut post.wait
    }

    pub(super) async fn run(self, peer: &Identity) -> Result<()> {
        let (post, change) = match self {
            Self::Reply {
                post,
                in_thread,
                text,
            } => (post, Change::Reply(rooms::draft(text, false)?, in_thread)),
            Self::Edit { post, text } => (post, Change::Edit(rooms::draft(text, false)?)),
            Self::Delete(post) => (post, Change::Delete),
            Self::React(r) => (r.post, Change::React(r.emoji, true)),
            Self::Unreact(r) => (r.post, Change::React(r.emoji, false)),
        };
        let channel = post.target.resolve(peer).await?;
        let place = channel.place();
        let dm = rooms::contact(place, post.via.as_deref())?;
        let root = match post.thread.as_deref() {
            Some(id) => Some(find(&channel, None, id).await?),
            None => None,
        };
        let row = find(&channel, root.as_ref(), &post.message).await?;
        if matches!(change, Change::Edit(_) | Change::Delete) && row.author().username != peer.id()
        {
            eprintln!("You can only edit or delete your own P2P messages.");
            return Err(Exit::Refused);
        }
        // A retry replays the original signed post. Don't race it with an
        // edit, redaction or reply that could reach a recipient first.
        let pending = peer.pending().await.map_err(failure)?;
        if awaiting_post(&pending, place.id(), row.id(), post.thread.as_deref()) {
            eprintln!("The original message is still queued. Wait for delivery with p2p listen.");
            return Err(Exit::Conflict);
        }
        if matches!(change, Change::Delete) {
            eprintln!("This signs a redaction. Other peers may retain copies.");
            identity::confirm(row.id())?;
        }
        let deadline = Instant::now() + Duration::from_secs(post.wait.ok_or(Exit::Usage)?);
        timeout_at(deadline, rooms::connect(peer, dm))
            .await
            .map_err(|_| {
                eprintln!("Could not reach the contact in time. No change was sent.");
                Exit::Unreachable
            })??;
        let stop = crate::stop_signal()?;
        tokio::pin!(stop);
        let operation = match change {
            Change::Reply(text, in_thread) => {
                let reply = if in_thread {
                    row.thread(text.expose()).await
                } else {
                    row.reply(text.expose()).await
                }
                .map_err(write_failure)?;
                let stored = tokio::select! {
                    result = timeout_at(deadline, peer.wait_stored(place.id(), reply.id())) => matches!(result, Ok(Ok(()))),
                    _ = &mut stop => false,
                };
                let (result, status) =
                    rooms::delivery(reply.id(), place.id(), channel.id(), stored, false);
                display(&result)?;
                if !stored {
                    eprintln!(
                        "Saved locally without a storage receipt. Replies are not queued for retry."
                    );
                }
                return status;
            }
            Change::Edit(text) => {
                row.edit(text.expose()).await.map_err(write_failure)?;
                "edit"
            }
            Change::Delete => {
                row.delete().await.map_err(write_failure)?;
                "delete"
            }
            Change::React(key, true) => {
                row.react(&key).await.map_err(write_failure)?;
                "react"
            }
            Change::React(key, false) => {
                row.unreact(&key).await.map_err(write_failure)?;
                "unreact"
            }
        };
        // The transport queues frames asynchronously. Leave time to flush
        // before closing. The SDK tracks ACKs only for new posts, so the
        // original post's receipt must never stand in for this change.
        tokio::select! {
            _ = sleep_until(deadline.min(Instant::now() + Duration::from_secs(1))) => (),
            _ = &mut stop => (),
        }
        display(&json!({
            "room":place.id(), "channel":channel.id(), "target":row.id(),
            "operation":operation, "saved_locally":true, "peer_storage_confirmed":false
        }))?;
        eprintln!("Saved locally. P2P changes have no storage receipt or automatic retry.");
        Err(Exit::Partial)
    }
}

fn awaiting_post(pending: &[(String, String)], room: &str, id: &str, thread: Option<&str>) -> bool {
    pending
        .iter()
        .any(|(r, event)| r == room && (event == id || Some(event.as_str()) == thread))
}

fn write_failure(error: Error) -> Exit {
    match error {
        Error::Storage | Error::Peer | Error::Transport => {
            eprintln!("The change may already be saved. Check the conversation before retrying.");
            Exit::UnknownOutcome
        }
        other => failure(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reactions_accept_one_canonical_emoji_and_ids_are_exact() {
        assert_eq!(emoji("❤").unwrap(), "❤️");
        assert_eq!(emoji("👩‍🔬").unwrap(), "👩‍🔬");
        for bad in ["", "👍👍", ":wave:", "hello", "\x1b"] {
            assert!(emoji(bad).is_err());
        }
        let id = "A".repeat(43);
        assert_eq!(event_id(&id).unwrap(), id);
        assert!(event_id(&id[1..]).is_err());
        assert!(event_id(&format!("{id}=")).is_err());
    }

    #[test]
    fn a_pending_target_or_thread_root_blocks_only_the_matching_room() {
        let queue = [("dm".into(), "event".into())];
        assert!(awaiting_post(&queue, "dm", "event", None));
        assert!(awaiting_post(&queue, "dm", "reply", Some("event")));
        assert!(!awaiting_post(&queue, "server", "event", None));
        assert!(!awaiting_post(&queue, "dm", "other", None));
        assert_eq!(write_failure(Error::Transport), Exit::UnknownOutcome);
        assert_eq!(write_failure(Error::Storage), Exit::UnknownOutcome);
        assert_eq!(write_failure(Error::Content), Exit::Usage);
    }
}
