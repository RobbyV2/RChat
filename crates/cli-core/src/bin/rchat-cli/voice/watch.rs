//! Subscribe to the selected account's live state without claiming a voice
//! seat. For calls, omit the peer IDs, relays and private call identifier.
use super::{Client, Exit, Result, Target, requests};
use rchat_cli_core::output::{Fields, Reveal};
use rchat_client::{
    Event, Subscriptions,
    wire::{WsEvent, close},
};
use serde_json::{Value, json};
use std::io::{self, Write};
use zeroize::Zeroizing;

pub(super) fn update(event: &WsEvent, target: Option<&Target>) -> Option<Value> {
    let channel = |key: Option<&str>, channel_id: i64| match target {
        Some(Target::Channel { server, id, .. }) => {
            *id == channel_id && key.is_none_or(|k| k == server)
        }
        Some(Target::Dm { .. }) => false,
        None => true,
    };
    let dm = |dm_id: i64| target.is_none_or(|t| matches!(t, Target::Dm { id, .. } if *id == dm_id));
    match event {
        WsEvent::VoiceState {
            server, channel_id, ..
        }
        | WsEvent::VoiceAudio {
            server, channel_id, ..
        }
        | WsEvent::VoiceMuted {
            server, channel_id, ..
        }
        | WsEvent::VoiceStage {
            server, channel_id, ..
        } if channel(Some(server), *channel_id) => serde_json::to_value(event).ok(),
        WsEvent::CallState {
            dm_id,
            dm_users,
            state,
            from,
            kind,
            video,
            answered_at,
            ..
        } if dm(*dm_id) => Some(json!({
            "type":"call_state", "dm_id":dm_id, "dm_users":dm_users,
            "state":state, "from":from, "kind":kind, "video":video, "answered_at":answered_at
        })),
        WsEvent::VoiceEnded { at, .. } => {
            // A direct removal names only the channel ID and the affected account.
            match (at.channel_id, at.dm_id) {
                (Some(id), None) if channel(at.server.as_deref(), id) => {
                    serde_json::to_value(event).ok()
                }
                (None, Some(id)) if dm(id) => serde_json::to_value(event).ok(),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) async fn run(client: &Client, target: Option<&Target>) -> Result<()> {
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let mut sub = Subscriptions::default();
    if let Some(Target::Channel { server, .. }) = target {
        sub = sub.subscribe(server);
    }
    let mut events = client.events(sub).await.map_err(requests::failure)?;
    let fields = Fields::default();
    let mut out = io::stdout().lock();
    loop {
        let item = tokio::select! {
            item = events.next() => item.ok_or(Exit::Unreachable)?,
            _ = &mut stop => return Ok(()),
        };
        match item.map_err(requests::failure)? {
            Event::Ready | Event::Resumed { .. } => {
                eprintln!("Watching voice activity. Ctrl+C stops the monitor only.");
            }
            Event::Disconnected { code } => match close::action(code) {
                close::Action::WaitForUse => {
                    eprintln!("Too many live connections. Close another client and try again.");
                    return Err(Exit::Busy);
                }
                close::Action::Authenticate | close::Action::ChangePassword => {
                    eprintln!("Sign in again before watching voice activity.");
                    return Err(Exit::SignIn);
                }
                _ => eprintln!("Disconnected ({code})."),
            },
            Event::Raw(event) => {
                let Some(update) = update(&event, target) else {
                    continue;
                };
                let bytes = Zeroizing::new(serde_json::to_vec(&update).map_err(|_| Exit::Error)?);
                let clean = fields.render(&bytes, Reveal::Withhold)?;
                let line = clean.public_json().ok_or(Exit::Error)?;
                if let Err(e) = writeln!(out, "{line}").and_then(|_| out.flush()) {
                    return if e.kind() == io::ErrorKind::BrokenPipe {
                        Ok(())
                    } else {
                        Err(Exit::Error)
                    };
                }
            }
            _ => {}
        }
    }
}
