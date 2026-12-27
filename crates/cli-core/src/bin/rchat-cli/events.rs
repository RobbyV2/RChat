//! Reuse the client's subscribed gateway and ordered event stream. Only the
//! wire event is rendered. Connection status is separate from NDJSON output.
use std::path::PathBuf;

use clap::Args;
use rchat_cli_core::api;
use rchat_client::{
    Client, Error, Event, Events, Subscriptions,
    wire::{At, WsEvent, close},
};
use serde_json::Value;

use super::{
    Exit, Result,
    messages::{Conversation, Place, channel_server, stream_line},
    requests,
};

/// The SDK reports a socket I/O error before Disconnected, then reconnects
/// with the existing subscriptions. Keep consuming that stream. Refusals and
/// failures to decode or validate an event are terminal.
pub(super) async fn next(events: &mut Events) -> Result<Event> {
    loop {
        match events.next().await {
            Some(Err(Error::Transport)) => continue,
            Some(item) => return item.map_err(requests::failure),
            None => return Err(Exit::Unreachable),
        }
    }
}

/// A reader such as `head -1` can exit while the topic is idle. Monitor
/// closure without writing heartbeat records or changing stdout's flags.
/// If the descriptor cannot be monitored, stream_line still handles EPIPE.
#[cfg(unix)]
async fn reader_closed(writer: impl std::os::fd::AsFd) {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use std::{fs::File, os::unix::fs::FileTypeExt};

    if let Ok(fd) = writer.as_fd().try_clone_to_owned() {
        let file = File::from(fd);
        if file.metadata().is_ok_and(|m| m.file_type().is_fifo()) {
            // Check only exceptional conditions. A pipe with a reader is
            // normally writable, so polling WRITABLE here would busy-loop.
            let timeout = Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            };
            let mut fds = [PollFd::new(&file, PollFlags::empty())];
            loop {
                match poll(&mut fds, Some(&timeout)) {
                    Ok(_)
                        if fds[0]
                            .revents()
                            .intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) =>
                    {
                        return;
                    }
                    Ok(_) | Err(rustix::io::Errno::INTR) => (),
                    Err(_) => break,
                }
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
    }
    std::future::pending().await
}

pub(super) fn stop_signal() -> Result<impl Future<Output = ()>> {
    let stop = crate::stop_signal()?;
    Ok(async move {
        #[cfg(unix)]
        tokio::select! {
            _ = stop => (),
            _ = reader_closed(std::io::stdout()) => (),
        }
        #[cfg(not(unix))]
        stop.await;
    })
}

pub(super) async fn until_stopped<T>(
    stop: impl Future<Output = ()>,
    operation: impl Future<Output = Result<T>>,
) -> Result<Option<T>> {
    tokio::select! {
        biased;
        _ = stop => Ok(None),
        result = operation => result.map(Some),
    }
}

/// An unattended stream cannot wake a connection that the server has parked
/// until the next explicit use. Return a useful exit code instead of hanging.
pub(crate) fn disconnected(code: u16) -> Result<()> {
    match close::action(code) {
        close::Action::WaitForUse => {
            eprintln!("Too many live connections. Close another client and try again.");
            Err(Exit::Busy)
        }
        close::Action::Authenticate | close::Action::ChangePassword => {
            eprintln!("Sign in again before following live events.");
            Err(Exit::SignIn)
        }
        _ => {
            eprintln!("Disconnected ({code}). Reconnecting.");
            Ok(())
        }
    }
}

#[derive(Args)]
pub(super) struct Filter {
    /// One or more wire event names.
    #[arg(long = "type", value_name = "NAME")]
    kinds: Vec<String>,
    /// Subscribe to a server's events.
    #[arg(long, conflicts_with = "dm")]
    server: Option<String>,
    /// Only events for this channel.
    #[arg(long, requires = "server", conflicts_with = "dm", value_parser = clap::value_parser!(i64).range(1..))]
    channel: Option<i64>,
    /// Only events for this direct message.
    #[arg(long, value_parser = clap::value_parser!(i64).range(1..))]
    dm: Option<i64>,
    /// Recover missed messages in the selected channel after this id.
    #[arg(long, requires = "channel", value_parser = clap::value_parser!(i64).range(0..))]
    after: Option<i64>,
}

impl Filter {
    fn accepts(&self, v: &Value) -> bool {
        (self.kinds.is_empty() || self.kinds.iter().any(|kind| v["type"] == *kind))
            && self.server.as_ref().is_none_or(|s| v["server"] == *s)
            && self.channel.is_none_or(|id| v["channel_id"] == id)
            && self.dm.is_none_or(|id| {
                v["dm_id"] == id
                    || (v["type"] == "message_updated"
                        && v["dm_id"].is_null()
                        && v["message"]["dm_id"] == id)
            })
    }

    pub(super) async fn run(
        self,
        instance: Option<String>,
        account: Option<String>,
        data_dir: Option<PathBuf>,
        guest: bool,
    ) -> Result<()> {
        until_stopped(stop_signal()?, async {
            let operation = api::entry(false, "me").ok_or(Exit::Error)?;
            let client = requests::connect(
                &operation,
                instance.as_deref(),
                account.as_deref(),
                data_dir,
                guest,
            )
            .await?;
            self.stream(client).await
        })
        .await
        .map(|_| ())
    }

    async fn stream(mut self, client: Client) -> Result<()> {
        self.server = self.server.map(|s| s.to_lowercase());
        if let (Some(server), Some(id), Some(_)) = (&self.server, self.channel, self.after)
            && channel_server(&client, id).await? != *server
        {
            eprintln!("Choose a channel on the selected server.");
            return Err(Exit::Usage);
        }
        let mut sub = Subscriptions::default();
        if let Some(server) = self.server.as_ref() {
            sub = match (self.channel, self.after) {
                (Some(channel), Some(after)) => sub.watch(server, channel, after),
                _ => sub.subscribe(server),
            };
        }
        let mut events = client.events(sub).await.map_err(requests::failure)?;
        loop {
            let event = match next(&mut events).await? {
                Event::Message { raw, .. } | Event::Raw(raw) => raw,
                Event::Disconnected { code } => {
                    disconnected(code)?;
                    continue;
                }
                Event::Ready => {
                    // watch() replays after reconnects. For the initial connection
                    // subscribe first, then fill the gap from the requested id.
                    if !self.catch_up(&client, stream_line).await? {
                        return Ok(());
                    }
                    if let (Some(server), Some(channel), Some(last)) =
                        (&self.server, self.channel, self.after)
                    {
                        events
                            .gateway()
                            .update(Subscriptions::default().watch(server, channel, last))
                            .map_err(requests::failure)?;
                    }
                    continue;
                }
                _ => continue,
            };
            let value = serde_json::to_value(event).map_err(|_| Exit::Error)?;
            if self.accepts(&value) && self.fresh(&value) && !stream_line(&value)? {
                return Ok(());
            }
        }
    }

    fn fresh(&mut self, value: &Value) -> bool {
        if let Some(last) = &mut self.after
            && value["type"] == "message"
            && value["message"]["thread_root_id"].is_null()
            && let Some(id) = value["message"]["id"].as_i64()
        {
            if id <= *last {
                return false;
            }
            *last = id;
        }
        true
    }

    async fn catch_up(
        &mut self,
        client: &Client,
        mut emit: impl FnMut(&Value) -> Result<bool>,
    ) -> Result<bool> {
        let (Some(server), Some(id), Some(after)) = (&self.server, self.channel, &mut self.after)
        else {
            return Ok(true);
        };
        if !self.kinds.is_empty() && !self.kinds.iter().any(|s| s == "message") {
            return Ok(true);
        }
        let chat = Conversation {
            client: client.clone(),
            place: Place::Channel(id),
            device: None,
        };
        loop {
            let rows = chat.history(None, Some(*after), Some(100)).await?;
            if rows.is_empty() {
                return Ok(true);
            }
            for message in rows {
                if message.id <= *after {
                    return Err(Exit::Error);
                }
                *after = message.id;
                let event = WsEvent::Message {
                    at: At {
                        server: Some(server.clone()),
                        channel_id: Some(id),
                        ..At::default()
                    },
                    message: Box::new(message),
                };
                if !emit(&serde_json::to_value(event).map_err(|_| Exit::Error)?)? {
                    return Ok(false);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(unix)]
    #[tokio::test]
    async fn idle_pipe_detects_a_reader_that_has_finished() {
        use tokio::time::{Duration, timeout};
        let (reader, writer) = std::io::pipe().unwrap();
        let closed = reader_closed(writer);
        tokio::pin!(closed);
        assert!(
            timeout(Duration::from_millis(10), &mut closed)
                .await
                .is_err()
        );
        drop(reader);
        timeout(Duration::from_secs(2), closed).await.unwrap();
    }

    #[test]
    fn filters_match_the_same_event_and_fail_closed_on_missing_locations() {
        let mut filter = Filter {
            kinds: vec!["message".into()],
            server: Some("club".into()),
            channel: Some(42),
            dm: None,
            after: Some(40),
        };
        assert!(filter.accepts(&json!({"type":"message","server":"club","channel_id":42})));
        for event in [
            json!({"type":"typing","server":"club","channel_id":42}),
            json!({"type":"message","server":"other","channel_id":42}),
            json!({"type":"message","server":"club"}),
            json!({"type":"message","dm_id":42}),
        ] {
            assert!(!filter.accepts(&event));
        }
        filter.server = None;
        filter.channel = None;
        filter.dm = Some(42);
        assert!(filter.accepts(&json!({"type":"message","dm_id":42})));
        assert!(!filter.accepts(&json!({"type":"message","channel_id":42})));
    }

    #[test]
    fn direct_message_edits_carry_the_destination_in_the_replacement_message() {
        let filter = Filter {
            kinds: vec![],
            server: None,
            channel: None,
            dm: Some(9),
            after: None,
        };
        assert!(filter.accepts(&json!({"type":"message_updated","message":{"dm_id":9}})));
        assert!(!filter.accepts(&json!({"type":"message_updated","message":{"dm_id":7}})));
        assert!(
            !filter.accepts(&json!({"type":"message_updated","dm_id":7,"message":{"dm_id":9}}))
        );
    }

    #[test]
    fn parked_connections_and_required_sign_ins_do_not_hang_streams() {
        assert_eq!(disconnected(close::CLOSE_TOO_MANY.0), Err(Exit::Busy));
        assert_eq!(disconnected(close::CLOSE_NO_AUTH.0), Err(Exit::SignIn));
        assert_eq!(
            disconnected(close::CLOSE_PASSWORD_CHANGE.0),
            Err(Exit::SignIn)
        );
        assert_eq!(disconnected(close::RESTART.0), Ok(()));
    }

    #[tokio::test]
    async fn catch_up_emits_ordered_events_then_suppresses_overlapping_live_posts() {
        use crate::messages::test_support::{client, message};
        use axum::{Json, Router, extract::Query, routing::get};
        use std::collections::HashMap;
        let client = client(Router::new().route(
            "/api/v1/channels/7/messages",
            get(|Query(q): Query<HashMap<String, i64>>| async move {
                Json(match q["after"] {
                    4 => vec![message(6), message(5)],
                    6 => vec![message(8)],
                    8 => vec![],
                    _ => panic!("unexpected resume point"),
                })
            }),
        ))
        .await;
        let mut filter = Filter {
            kinds: vec!["message".into()],
            server: Some("garden".into()),
            channel: Some(7),
            dm: None,
            after: Some(4),
        };
        let mut records = vec![];
        assert!(
            filter
                .catch_up(&client, |record| {
                    records.push(record.clone());
                    Ok(true)
                })
                .await
                .unwrap()
        );
        assert_eq!(
            records
                .iter()
                .map(|row| row["message"]["id"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            [5, 6, 8]
        );
        for record in records {
            assert!(filter.accepts(&record));
            assert!(!filter.fresh(&record));
        }
        assert!(filter.fresh(&json!({"type":"message","message":{"id":7,"thread_root_id":1}})));
        assert!(filter.fresh(&json!({"type":"message","message":{"id":9}})));
        assert!(!filter.fresh(&json!({"type":"message","message":{"id":9}})));
    }
}
