//! One projection for initial snapshots and live delivery, after the channel gate.
use super::{Access, AppState, WsEvent, ws_voice_channel};
use crate::ws::VoiceStageState;

fn public_stage(stage: &VoiceStageState) -> VoiceStageState {
    VoiceStageState {
        mode: stage.mode.clone(),
        live: stage.live,
        topic: stage.topic.clone().filter(|_| stage.live),
        ..VoiceStageState::default()
    }
}

// The ordinary voice stream also names participants. Don't send the
// roster, mute list or media updates beside a topic-only preview. An
// empty roster must still get through so a vacated stage disappears.
pub(in crate::ws) fn private_roster(state: &AppState, access: &Access, event: &WsEvent) -> bool {
    let (server, id) = match event {
        WsEvent::VoiceState {
            server,
            channel_id,
            users,
            ..
        } if !users.is_empty() => (server, *channel_id),
        WsEvent::VoiceAudio {
            server, channel_id, ..
        }
        | WsEvent::VoiceMuted {
            server, channel_id, ..
        } => (server, *channel_id),
        _ => return false,
    };
    (access.user.is_none() || !access.member_servers.contains(server)) && state.hub.stage_live(id)
}

// None means the shared frame already contains only what this socket may see.
// A guest or a signed-in public reader sees the live badge and topic only.
pub(in crate::ws) async fn for_viewer(
    state: &AppState,
    access: &Access,
    event: &WsEvent,
) -> Option<WsEvent> {
    let WsEvent::VoiceStage {
        server,
        channel_id,
        stage,
    } = event
    else {
        return None;
    };
    let member = access
        .user
        .as_deref()
        .filter(|_| access.member_servers.contains(server));
    let shown = if let Some(user) = member {
        if stage.hands.iter().all(|hand| hand == user) {
            return None;
        }
        // A listener can see their own raised hand. Never disclose the
        // rest of the queue when a fresh moderator check cannot complete.
        if state.hub.in_room(server, *channel_id, user)
            && let Ok(channel) =
                ws_voice_channel(&crate::ws::LAYER, &state.db, user, *channel_id).await
            && crate::api::rooms::events::moderator(&state.db, &channel, user)
                .await
                .is_ok()
        {
            return None;
        }
        let mut mine = stage.clone();
        mine.hands.retain(|hand| hand == user);
        mine
    } else {
        public_stage(stage)
    };
    Some(WsEvent::VoiceStage {
        server: server.clone(),
        channel_id: *channel_id,
        stage: shown,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_view_includes_no_stage_or_event_membership() {
        let mut stage = VoiceStageState {
            live: true,
            mode: "stage".into(),
            topic: Some("News".into()),
            event_id: Some(42),
            speakers: vec!["speaker".into()],
            muted: vec!["muted".into()],
            spotlight: vec!["speaker:screen".into()],
            hands: vec!["listener".into()],
        };
        let public = public_stage(&stage);
        assert!(public.live);
        assert_eq!(public.topic.as_deref(), Some("News"));
        assert!(public.event_id.is_none());
        assert!(public.speakers.is_empty() && public.spotlight.is_empty());
        assert!(public.muted.is_empty() && public.hands.is_empty());
        stage.live = false;
        assert!(public_stage(&stage).topic.is_none());
    }
}
