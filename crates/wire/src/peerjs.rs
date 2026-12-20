use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The key every client uses (the PeerJS default).
pub const KEY: &str = "peerjs";
pub const HEARTBEAT: &str = "HEARTBEAT";
pub const OFFER: &str = "OFFER";
pub const ANSWER: &str = "ANSWER";
pub const CANDIDATE: &str = "CANDIDATE";
pub const LEAVE: &str = "LEAVE";
pub const EXPIRE: &str = "EXPIRE";
/// Asks a peer to open a pipe to `src` through this instance. Clients that do not know it ignore it.
pub const PIPE: &str = "PIPE";

#[derive(Deserialize, Serialize)]
pub struct Incoming {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dst: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

#[derive(Deserialize, Serialize)]
pub struct Relayed<S = String, P = Value> {
    #[serde(rename = "type")]
    pub kind: S,
    pub src: S,
    pub dst: S,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<P>,
}
