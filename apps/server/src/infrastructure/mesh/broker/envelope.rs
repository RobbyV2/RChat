//! Wire-compatible subset of Meshtastic's meshtastic/mqtt.proto (ServiceEnvelope)
//! and meshtastic/mesh.proto (MeshPacket, Data), from meshtastic/protobufs.
//! Only the AES-CTR broadcast profile on the encrypted RChat channel is
//! supported. The channel key does not authenticate a user. Only a verified
//! inner RChat frame can post or update a device's radio contact.

use aes::cipher::{KeyIvInit, StreamCipher};
use prost::Message;
use rchat_mesh::frame::{self, Kind};
use zeroize::Zeroizing;

use super::config::{Broker, Downlink, node};

const CHANNEL: &str = "RChat";
const PORT: u32 = 300;
const OK_TO_MQTT: u32 = 1;
const MAX_ENVELOPE: usize = 512;
const MAX_DATA: usize = 233;

#[derive(Message)]
struct ServiceEnvelope {
    #[prost(message, optional, tag = "1")]
    packet: Option<MeshPacket>,
    #[prost(string, tag = "2")]
    channel_id: String,
    #[prost(string, tag = "3")]
    gateway_id: String,
}

#[derive(Message)]
struct MeshPacket {
    #[prost(fixed32, tag = "1")]
    from: u32,
    #[prost(fixed32, tag = "2")]
    to: u32,
    #[prost(uint32, tag = "3")]
    channel: u32,
    // Keep these alternatives separate so a mixed envelope is also refused.
    #[prost(bytes = "vec", optional, tag = "4")]
    decoded: Option<Vec<u8>>,
    #[prost(bytes = "vec", tag = "5")]
    encrypted: Vec<u8>,
    #[prost(fixed32, tag = "6")]
    id: u32,
    #[prost(uint32, tag = "9")]
    hop_limit: u32,
    #[prost(bool, tag = "10")]
    want_ack: bool,
    #[prost(bool, tag = "14")]
    via_mqtt: bool,
    #[prost(bool, tag = "17")]
    pki_encrypted: bool,
}

#[derive(Message)]
struct Data {
    #[prost(uint32, tag = "1")]
    portnum: u32,
    #[prost(bytes = "vec", tag = "2")]
    payload: Vec<u8>,
    #[prost(bool, tag = "3")]
    want_response: bool,
    #[prost(uint32, optional, tag = "9")]
    bitfield: Option<u32>,
}

fn channel(key: &[u8]) -> u32 {
    u32::from(
        CHANNEL
            .bytes()
            .chain(key.iter().copied())
            .fold(0u8, |a, b| a ^ b),
    )
}

// Meshtastic channel encryption uses an eight-byte LE packet number,
// four-byte LE source and a zero initial block counter.
fn crypt(key: &[u8], id: u32, from: u32, bytes: &mut [u8]) -> Option<()> {
    let mut iv = [0u8; 16];
    iv[..4].copy_from_slice(&id.to_le_bytes());
    iv[8..12].copy_from_slice(&from.to_le_bytes());
    match key.len() {
        16 => ctr::Ctr128BE::<aes::Aes128>::new_from_slices(key, &iv)
            .ok()?
            .try_apply_keystream(bytes)
            .ok(),
        32 => ctr::Ctr128BE::<aes::Aes256>::new_from_slices(key, &iv)
            .ok()?
            .try_apply_keystream(bytes)
            .ok(),
        _ => None,
    }
}

pub(super) struct Received {
    pub from: u32,
    pub frame: Vec<u8>,
    pub return_path: bool,
}

/// A topic selects no destination. Check it against the operator filter
/// and the exact gateway in the envelope before opening the channel layer.
pub(super) fn incoming(broker: &Broker, topic: &str, bytes: &[u8]) -> Option<Received> {
    if bytes.len() > MAX_ENVELOPE {
        return None;
    }
    let source = topic.strip_prefix(&broker.prefix)?;
    let gateway = node(source)?;
    let envelope = ServiceEnvelope::decode(bytes).ok()?;
    if envelope.channel_id != CHANNEL || envelope.gateway_id != source {
        return None;
    }
    let packet = envelope.packet?;
    if packet.to != u32::MAX
        || matches!(packet.from, 0 | u32::MAX)
        || packet.id == 0
        || packet.channel != channel(&broker.key)
        || packet.via_mqtt
        || packet.pki_encrypted
        || packet.hop_limit > 7
        || packet.want_ack
        || packet.decoded.is_some()
        || !(1..=MAX_DATA).contains(&packet.encrypted.len())
        || broker
            .transmit
            .as_ref()
            .is_some_and(|tx| tx.sender == packet.from || tx.sender == gateway)
    {
        return None;
    }
    let mut data = Zeroizing::new(packet.encrypted);
    crypt(&broker.key, packet.id, packet.from, &mut data)?;
    let data = Data::decode(data.as_slice()).ok()?;
    if data.portnum != PORT || data.want_response || data.bitfield != Some(OK_TO_MQTT) {
        return None;
    }
    let head = frame::split(&data.payload)?.head;
    if head.p2p || head.kind != Kind::Msg as u8 {
        return None;
    }
    Some(Received {
        from: packet.from,
        frame: data.payload,
        return_path: broker
            .transmit
            .as_ref()
            .is_some_and(|tx| tx.gateway == gateway),
    })
}

/// Always construct a new envelope. In particular no received routing,
/// coordinates, RSSI, timestamp, hop metadata or request IDs are copied.
pub(super) fn outgoing(
    broker: &Broker,
    tx: &Downlink,
    id: u32,
    frame: Vec<u8>,
) -> Option<(String, Vec<u8>)> {
    let head = frame::split(&frame)?.head;
    if head.p2p || head.kind != Kind::Msg as u8 || id == 0 {
        return None;
    }
    let mut data = Data {
        portnum: PORT,
        payload: frame,
        bitfield: Some(0),
        want_response: false,
    }
    .encode_to_vec();
    if data.len() > MAX_DATA {
        return None;
    }
    crypt(&broker.key, id, tx.sender, &mut data)?;
    let packet = MeshPacket {
        from: tx.sender,
        to: u32::MAX,
        channel: channel(&broker.key),
        id,
        encrypted: data,
        via_mqtt: true,
        hop_limit: 0,
        ..Default::default()
    };
    let gateway_id = format!("!{:08x}", tx.sender);
    let topic = format!("{}{gateway_id}", broker.prefix);
    let bytes = ServiceEnvelope {
        packet: Some(packet),
        channel_id: CHANNEL.to_string(),
        gateway_id,
    }
    .encode_to_vec();
    (bytes.len() <= MAX_ENVELOPE).then_some((topic, bytes))
}

#[cfg(test)]
pub(super) fn from_radio(broker: &Broker, from: u32, frame: Vec<u8>) -> Vec<u8> {
    let mut encrypted = Data {
        portnum: PORT,
        payload: frame,
        bitfield: Some(OK_TO_MQTT),
        ..Default::default()
    }
    .encode_to_vec();
    crypt(&broker.key, 71, from, &mut encrypted).unwrap();
    ServiceEnvelope {
        packet: Some(MeshPacket {
            from,
            to: u32::MAX,
            channel: channel(&broker.key),
            id: 71,
            encrypted,
            ..Default::default()
        }),
        channel_id: CHANNEL.to_string(),
        gateway_id: "!11223344".to_string(),
    }
    .encode_to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::mesh::broker::Config;

    const TOPIC: &str = "msh/US/2/e/RChat/!11223344";
    // Independent AES-128-CTR record (key 00..0f, IV
    // 78563412000000000403020100000000). The inner bytes test framing
    // only. Authentication of a real packet is covered in broker::tests.
    const WIRE: &str = concat!(
        "0a470d0403020115ffffffff186c2a32",
        "0959cc190b095af050ec5ef82d1cf11a4fae057bdd0bf76defc42c6834bf1932",
        "58d6efb279d74aa6961305b7507a222ead62",
        "35785634124803120552436861741a09213131323233333434"
    );

    fn config() -> Config {
        Config::parse(r#"[{"url":"mqtt://127.0.0.1","topic":"msh/US/2/e/RChat/#",
            "psk":"AAECAwQFBgcICQoLDA0ODw==",
            "downlink":{"sender":"!1234abcd","gateway_id":"!11223344","is_licensed":false,"preset":"LONG_FAST"}}]"#).unwrap()
    }

    #[test]
    fn the_channel_layer_recovers_the_only_authorized_payload() {
        let settings = config();
        let broker = &settings.0[0];
        let bytes = hex::decode(WIRE).unwrap();
        let received = incoming(broker, TOPIC, &bytes).unwrap();
        assert_eq!(received.from, 0x01020304);
        assert!(received.return_path);
        assert_eq!(
            hex::encode(&received.frame),
            "410102030405060708090a0000000b00000c000102030405060708090a0b0c0d0e0f101112131415161718"
        );
        for topic in [
            "msh/EU/2/e/RChat/!11223344",
            "msh/US/2/e/RChat/!22334455",
            "msh/US/2/e/RChat/!11223344/more",
            "msh/US/2/e/RChat/",
        ] {
            assert!(incoming(broker, topic, &bytes).is_none());
        }
        let mut envelope = ServiceEnvelope::decode(bytes.as_slice()).unwrap();
        envelope.gateway_id = "!22334455".to_owned();
        let other = incoming(
            broker,
            "msh/US/2/e/RChat/!22334455",
            &envelope.encode_to_vec(),
        )
        .unwrap();
        assert!(!other.return_path);
        assert_eq!(other.frame, received.frame);
    }

    #[test]
    fn no_decoded_packets_missing_consent_other_ports_or_rebroadcasts() {
        let settings = config();
        let broker = &settings.0[0];
        let bytes = hex::decode(WIRE).unwrap();
        for change in 0..11 {
            let mut envelope = ServiceEnvelope::decode(bytes.as_slice()).unwrap();
            let p = envelope.packet.as_mut().unwrap();
            match change {
                0 => p.decoded = Some(vec![]),
                1 => p.via_mqtt = true,
                2 => p.pki_encrypted = true,
                3 => p.to = 23,
                4 => p.channel ^= 1,
                5 => p.hop_limit = 8,
                6 => p.from = 0,
                _ => {
                    crypt(&broker.key, p.id, p.from, &mut p.encrypted).unwrap();
                    let mut data = Data::decode(p.encrypted.as_slice()).unwrap();
                    match change {
                        7 => data.bitfield = None,
                        8 => data.bitfield = Some(0),
                        9 => data.portnum = 3,
                        _ => data.payload[0] |= 0x20,
                    }
                    p.encrypted = data.encode_to_vec();
                    crypt(&broker.key, p.id, p.from, &mut p.encrypted).unwrap();
                }
            }
            assert!(
                incoming(broker, TOPIC, &envelope.encode_to_vec()).is_none(),
                "case {change}"
            );
        }
        assert!(incoming(broker, TOPIC, &[0; 513]).is_none());
    }

    #[test]
    fn a_new_downlink_uses_no_heard_identifiers_or_return_flags() {
        let settings = config();
        let broker = &settings.0[0];
        let frame = incoming(broker, TOPIC, &hex::decode(WIRE).unwrap())
            .unwrap()
            .frame;
        let (topic, bytes) =
            outgoing(broker, broker.transmit.as_ref().unwrap(), 73, frame.clone()).unwrap();
        assert_eq!(topic, "msh/US/2/e/RChat/!1234abcd");
        assert!(incoming(broker, &topic, &bytes).is_none());
        let mut packet = ServiceEnvelope::decode(bytes.as_slice())
            .unwrap()
            .packet
            .unwrap();
        assert_eq!(packet.from, 0x1234abcd);
        assert_eq!(packet.hop_limit, 0);
        assert!(packet.via_mqtt && packet.decoded.is_none() && !packet.want_ack);
        crypt(&broker.key, packet.id, packet.from, &mut packet.encrypted).unwrap();
        let data = Data::decode(packet.encrypted.as_slice()).unwrap();
        assert_eq!(data.bitfield, Some(0));
        assert_eq!(data.portnum, PORT);
        assert_eq!(data.payload, frame);
    }
}
