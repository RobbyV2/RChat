use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

/// The cap of apps that take part in end-to-end encryption.
pub const E2EE_CAP: &str = "e2ee1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum CallPhase {
    Ringing,
    Active,
    Ended,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum CallKind {
    Rtc,
    P2p,
}

pub const P2P_IDS_CAP: usize = 256;
pub const PURGE_CHUNK: usize = 500;

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RefusedRequest {
    Call { attempt_id: u64 },
    VoiceJoin { channel_id: i64 },
    Other,
}

// Relay hosts declared once for several hosted files.
#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RelaySet {
    pub hosts: Vec<String>,
    pub ids: Vec<String>,
}

/// A moderation or participation command for a hosted stage. Older clients never send this
/// variant and continue to use ordinary voice controls. The server keeps all commands scoped to
/// the caller's current voice seat.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum VoiceStageAction {
    RaiseHand,
    LowerHand,
    Invite {
        username: String,
    },
    MoveUp {
        username: String,
    },
    MoveDown {
        username: String,
    },
    Mute {
        username: String,
        muted: bool,
    },
    Spotlight {
        users: Vec<String>,
    },
    Start {
        topic: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        event_id: Option<i64>,
    },
    End,
}

#[derive(Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Auth {
        #[serde(default)]
        token: Option<String>,
        /// What the app supports: `e2ee1` for end-to-end encryption.
        #[serde(default)]
        caps: Vec<String>,
        /// A general trust token, while the instance asks for them.
        #[serde(default)]
        trust: Option<String>,
        /// A guest's `X-Trust-Client` id, from a browser, which can't send the header here.
        #[serde(default)]
        client: Option<String>,
    },
    /// A new general trust token for the socket, after `trust_low` or before the old one ends.
    Trust {
        trust: String,
    },
    /// Forward a channel subscription, heartbeat, typing or call frame to its holder.
    Remote {
        host: String,
        channel_id: i64,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        msg: serde_json::Value,
    },
    Viewing {
        server: Option<String>,
    },
    Subscribe {
        servers: Vec<String>,
        #[serde(default)]
        grants: HashMap<String, String>,
    },
    VoiceJoin {
        channel_id: i64,
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        deafened: bool,
    },
    VoiceLeave,
    VoiceAudio {
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        deafened: bool,
        #[serde(default)]
        camera: bool,
        #[serde(default)]
        screen: bool,
    },
    VoiceStage {
        channel_id: i64,
        action: VoiceStageAction,
    },
    CallStart {
        attempt_id: Option<u64>,
        dm_id: i64,
        #[serde(default)]
        p2p: bool,
        #[serde(default)]
        video: bool,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    P2pHosting {
        peer_id: String,
        ids: Vec<String>,
        #[serde(default)]
        relays: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        relay_sets: Vec<RelaySet>,
    },
    P2pWho {
        hosters: Vec<String>,
    },
    P2pPeer {
        message_id: i64,
        peer_id: String,
    },
    CallAccept {
        attempt_id: Option<u64>,
        dm_id: i64,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    CallDecline {
        dm_id: i64,
    },
    CallLeave {
        dm_id: i64,
    },
    RtcSignal {
        to: String,
        channel_id: Option<i64>,
        dm_id: Option<i64>,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
    Typing {
        scope: String,
    },
    TypingStop {
        scope: String,
    },
    RoomFollow {
        publications: Vec<String>,
    },
    RoomVoiceJoin {
        publication: String,
        channel: String,
    },
    RoomVoiceLeave,
    RoomRtc {
        to: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
    E2eeVerify {
        to: String,
        #[serde(default)]
        device: Option<String>,
        txn: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
    E2eeCall {
        scope: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
}

impl ClientMsg {
    pub fn refusal_target(&self) -> RefusedRequest {
        match self {
            Self::CallStart {
                attempt_id: Some(id),
                ..
            }
            | Self::CallAccept {
                attempt_id: Some(id),
                ..
            } => RefusedRequest::Call { attempt_id: *id },
            Self::VoiceJoin {
                channel_id,
                muted: _,
                deafened: _,
            } => RefusedRequest::VoiceJoin {
                channel_id: *channel_id,
            },
            _ => RefusedRequest::Other,
        }
    }
}
