//! The parts of the Meshtastic protobufs used by the stream client.
//! Field numbers and wire types follow meshtastic/protobufs, files
//! meshtastic/{mesh,config,channel,portnums}.proto. Unknown payloads are
//! ignored. There is no configuration-write variant in this adapter.
use prost::{Message, Oneof};
use zeroize::Zeroize;

#[derive(Message)]
pub(super) struct ToRadio {
    #[prost(message, optional, tag = "1")]
    pub packet: Option<MeshPacket>,
    #[prost(uint32, optional, tag = "3")]
    pub want_config_id: Option<u32>,
}

#[derive(Message)]
pub(super) struct FromRadio {
    #[prost(oneof = "Event", tags = "2,3,4,5,7,8,10")]
    pub event: Option<Event>,
}

#[derive(Oneof)]
pub(super) enum Event {
    #[prost(message, tag = "2")]
    Packet(MeshPacket),
    #[prost(message, tag = "3")]
    MyInfo(MyNodeInfo),
    #[prost(message, tag = "4")]
    NodeInfo(NodeInfo),
    #[prost(message, tag = "5")]
    Config(Config),
    #[prost(uint32, tag = "7")]
    Complete(u32),
    #[prost(bool, tag = "8")]
    Rebooted(bool),
    #[prost(message, tag = "10")]
    Channel(Channel),
}

#[derive(Message)]
pub(super) struct MyNodeInfo {
    #[prost(uint32, tag = "1")]
    pub my_node_num: u32,
}

#[derive(Message)]
pub(super) struct NodeInfo {
    #[prost(uint32, tag = "1")]
    pub num: u32,
    #[prost(message, optional, tag = "2")]
    pub user: Option<User>,
}

#[derive(Message)]
pub(super) struct User {
    #[prost(bool, tag = "6")]
    pub is_licensed: bool,
}

#[derive(Message)]
pub(super) struct Config {
    #[prost(message, optional, tag = "6")]
    pub lora: Option<LoRaConfig>,
}

#[derive(Message)]
pub(super) struct LoRaConfig {
    #[prost(bool, tag = "1")]
    pub use_preset: bool,
    #[prost(uint32, tag = "2")]
    pub modem_preset: u32,
    #[prost(uint32, tag = "7")]
    pub region: u32,
    #[prost(bool, tag = "9")]
    pub tx_enabled: bool,
    #[prost(bool, tag = "105")]
    pub config_ok_to_mqtt: bool,
}

#[derive(Message)]
pub(super) struct Channel {
    #[prost(int32, tag = "1")]
    pub index: i32,
    #[prost(message, optional, tag = "2")]
    pub settings: Option<ChannelSettings>,
    #[prost(uint32, tag = "3")]
    pub role: u32,
}

#[derive(Message)]
pub(super) struct ChannelSettings {
    #[prost(bytes = "vec", tag = "2")]
    pub psk: Vec<u8>,
    #[prost(string, tag = "3")]
    pub name: String,
}

impl Drop for ChannelSettings {
    fn drop(&mut self) {
        self.psk.zeroize();
    }
}

#[derive(Message)]
pub(super) struct MeshPacket {
    #[prost(fixed32, tag = "1")]
    pub from: u32,
    #[prost(fixed32, tag = "2")]
    pub to: u32,
    #[prost(uint32, tag = "3")]
    pub channel: u32,
    #[prost(oneof = "Payload", tags = "4,5")]
    pub payload: Option<Payload>,
    #[prost(fixed32, tag = "6")]
    pub id: u32,
    #[prost(uint32, tag = "9")]
    pub hop_limit: u32,
    #[prost(bool, tag = "10")]
    pub want_ack: bool,
    #[prost(bool, tag = "14")]
    pub via_mqtt: bool,
    #[prost(bool, tag = "17")]
    pub pki_encrypted: bool,
}

#[derive(Oneof)]
pub(super) enum Payload {
    #[prost(message, tag = "4")]
    Decoded(Data),
    #[prost(bytes = "vec", tag = "5")]
    Encrypted(Vec<u8>),
}

#[derive(Message)]
pub(super) struct Data {
    #[prost(uint32, tag = "1")]
    pub portnum: u32,
    #[prost(bytes = "vec", tag = "2")]
    pub payload: Vec<u8>,
    #[prost(uint32, optional, tag = "9")]
    pub bitfield: Option<u32>,
}
