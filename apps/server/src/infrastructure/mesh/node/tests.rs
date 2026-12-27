//! Peer ends of in-memory streams only. No radio or network is needed.
use super::*;
use futures_util::FutureExt;
use prost::Message;
use tokio::io::{AsyncWriteExt, DuplexStream, duplex};
use wire::{ChannelSettings, Config, LoRaConfig, MyNodeInfo, NodeInfo, User};

#[test]
fn endpoints_are_local_and_do_not_resolve_names() {
    assert!(Endpoint::parse("tcp:127.0.0.1:4403").is_ok());
    assert!(Endpoint::parse("tcp:[::1]:4403").is_ok());
    for invalid in [
        "",
        "tcp:localhost:4403",
        "127.0.0.1:4403",
        "tcp:192.168.1.10:4403",
        "tcp:127.0.0.1:0",
        "tcp:0.0.0.0:4403",
        "tcp:[::1%7]:4403",
        "tcp://127.0.0.1:4403",
    ] {
        assert!(Endpoint::parse(invalid).is_err(), "{invalid}");
    }
}

fn payload() -> Vec<u8> {
    let mut data = vec![0; rchat_mesh::budget::FRAME_MAX];
    data[0] = (frame::VERSION << 6) | frame::Kind::Msg as u8;
    data
}

fn packet() -> MeshPacket {
    MeshPacket {
        from: 3000,
        to: BROADCAST,
        channel: 2,
        payload: Some(Payload::Decoded(Data {
            portnum: PORT,
            payload: payload(),
            bitfield: None,
        })),
        ..Default::default()
    }
}

fn config() -> Vec<Event> {
    vec![
        Event::MyInfo(MyNodeInfo { my_node_num: 1234 }),
        Event::Config(Config {
            lora: Some(LoRaConfig {
                use_preset: true,
                modem_preset: 0,
                region: 1,
                tx_enabled: true,
                config_ok_to_mqtt: false,
            }),
        }),
        Event::Channel(Channel {
            index: 2,
            role: SECONDARY,
            settings: Some(ChannelSettings {
                psk: vec![7; 16],
                name: "RChat".to_owned(),
            }),
        }),
        Event::NodeInfo(NodeInfo {
            num: 1234,
            user: Some(User { is_licensed: false }),
        }),
    ]
}

async fn reply(peer: &mut Stream<DuplexStream>, events: Vec<Event>, stale: bool) {
    let request: ToRadio = peer.read().await.unwrap();
    assert!(request.packet.is_none());
    let id = request.want_config_id.unwrap();
    assert_ne!(id, 0);
    for event in events
        .into_iter()
        .chain([Event::Complete(if stale { 0 } else { id })])
    {
        peer.write(&FromRadio { event: Some(event) }).await.unwrap();
    }
}

async fn connect() -> (Node<DuplexStream>, Stream<DuplexStream>) {
    let (client, server) = duplex(4096);
    let mut peer = Stream::new(server);
    let (node, ()) = tokio::join!(Node::inspect(client), reply(&mut peer, config(), false));
    (node.unwrap(), peer)
}

/// Send an actual encrypted message through the stream codec in both
/// directions. A receiving radio supplies the observed sender number.
pub(in crate::infrastructure::mesh) async fn via_node(from: u32, frame: &[u8]) -> Packet {
    let (mut node, mut peer) = connect().await;
    assert_ne!(node.info().number, from);
    let (result, ()) = tokio::join!(node.send(frame, 3), reply(&mut peer, config(), false));
    result.unwrap();
    let mut packet = peer.read::<ToRadio>().await.unwrap().packet.unwrap();
    packet.from = from;
    peer.write(&FromRadio {
        event: Some(Event::Packet(packet)),
    })
    .await
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), node.recv())
        .await
        .expect("the radio admitted this packet")
        .unwrap()
}

#[tokio::test]
async fn stale_partial_licensed_or_unsupported_config_never_opens_a_link() {
    for bad in 0..9 {
        let mut events = config();
        match bad {
            0 => {
                events.pop();
            }
            1 => {
                if let Event::NodeInfo(owner) = &mut events[3] {
                    owner.user.as_mut().unwrap().is_licensed = true;
                }
            }
            2 => {
                if let Event::NodeInfo(owner) = &mut events[3] {
                    owner.num = 41;
                }
            }
            3 => {
                if let Event::Channel(channel) = &mut events[2] {
                    channel.role = 1;
                }
            }
            4 => {
                if let Event::Channel(channel) = &mut events[2] {
                    channel.settings.as_mut().unwrap().psk = vec![0];
                }
            }
            5 => {
                if let Event::Config(c) = &mut events[1] {
                    c.lora.as_mut().unwrap().modem_preset = 2;
                }
            }
            6 => {
                if let Event::Config(c) = &mut events[1] {
                    c.lora.as_mut().unwrap().use_preset = false;
                }
            }
            7 => {
                if let Event::Config(c) = &mut events[1] {
                    c.lora.as_mut().unwrap().region = 0;
                }
            }
            _ => {}
        }
        let (client, server) = duplex(4096);
        let mut peer = Stream::new(server);
        let (node, ()) = tokio::join!(Node::inspect(client), reply(&mut peer, events, bad == 8));
        assert!(node.is_err(), "accepted invalid snapshot {bad}");
    }
}

#[tokio::test]
async fn only_local_rchat_broadcasts_reach_admission() {
    let (mut node, mut peer) = connect().await;
    let info = node.info();
    assert_eq!(info.channel, 2);
    assert_eq!(info.number, 1234);
    assert_eq!(info.preset.name, "LONG_FAST");
    assert!(peer.read::<ToRadio>().now_or_never().is_none());
    for other in [
        MeshPacket {
            from: info.number,
            ..packet()
        },
        MeshPacket {
            to: info.number,
            ..packet()
        },
        MeshPacket {
            channel: 0,
            ..packet()
        },
        MeshPacket {
            via_mqtt: true,
            ..packet()
        },
        MeshPacket {
            payload: Some(Payload::Encrypted(payload())),
            ..packet()
        },
        MeshPacket {
            payload: Some(Payload::Decoded(Data {
                portnum: 301,
                payload: payload(),
                bitfield: None,
            })),
            ..packet()
        },
        MeshPacket {
            payload: Some(Payload::Decoded(Data {
                portnum: PORT,
                payload: vec![0; 220],
                bitfield: None,
            })),
            ..packet()
        },
    ] {
        assert!(incoming(other, info).is_none());
    }
    peer.write(&FromRadio {
        event: Some(Event::Packet(packet())),
    })
    .await
    .unwrap();
    let received = node.recv().await.unwrap();
    assert_eq!(received.from, 3000);
    assert_eq!(received.frame, payload());
    peer.write(&FromRadio {
        event: Some(Event::Rebooted(true)),
    })
    .await
    .unwrap();
    assert!(node.recv().await.is_err());
    assert!(node.send(&payload(), 3).await.is_err());
    assert!(peer.read::<ToRadio>().now_or_never().is_none());
}

#[tokio::test]
async fn send_rechecks_owner_and_never_sends_on_a_licensed_radio() {
    let (mut node, mut peer) = connect().await;
    let body = payload();
    assert!(node.send(&body, 8).await.is_err());
    assert!(node.send(b"plain", 3).await.is_err());
    assert!(peer.read::<ToRadio>().now_or_never().is_none());
    let mut events = config();
    events.insert(0, Event::Packet(packet()));
    let (result, ()) = tokio::join!(node.send(&body, 3), reply(&mut peer, events, false));
    result.unwrap();
    let sent = peer.read::<ToRadio>().await.unwrap();
    assert!(sent.want_config_id.is_none());
    let outbound = sent.packet.unwrap();
    assert_eq!(
        (outbound.to, outbound.channel, outbound.hop_limit),
        (BROADCAST, 2, 3)
    );
    assert!(!outbound.want_ack);
    let Some(Payload::Decoded(data)) = outbound.payload else {
        panic!("missing payload")
    };
    assert_eq!(data.portnum, 300);
    assert_eq!(data.bitfield, Some(0));
    assert_eq!(data.payload, body);
    assert_eq!(node.recv().await.unwrap().from, 3000);

    let mut changed = config();
    changed[3] = Event::NodeInfo(NodeInfo {
        num: 1234,
        user: Some(User { is_licensed: true }),
    });
    let (result, ()) = tokio::join!(node.send(&body, 3), reply(&mut peer, changed, false));
    assert!(result.is_err());
    assert!(peer.read::<ToRadio>().now_or_never().is_none());
}

#[tokio::test]
async fn frame_reader_recovers_after_noise_and_survives_cancellation() {
    let (client, mut peer) = duplex(2048);
    let mut input = Stream::new(client);
    // Literal stream bytes for FromRadio.my_info.my_node_num = 42.
    let bytes = [0x66, 0x94, 0x94, 0xc3, 0, 4, 0x1a, 0x02, 0x08, 0x2a];
    for b in &bytes[..bytes.len() - 1] {
        peer.write_all(&[*b]).await.unwrap();
        assert!(input.read::<FromRadio>().now_or_never().is_none());
    }
    peer.write_all(&[0x2a]).await.unwrap();
    let packet = input.read::<FromRadio>().await.unwrap();
    assert_eq!(packet.encode_to_vec(), &bytes[6..]);

    for invalid in [
        &[0x94, 0xc3, 0, 0][..],
        &[0x94, 0xc3, 2, 1],
        &[0x94, 0xc3, 0, 1, 0xff],
    ] {
        let (client, mut peer) = duplex(2048);
        peer.write_all(invalid).await.unwrap();
        let mut input = Stream::new(client);
        assert_eq!(
            input.read::<FromRadio>().await.unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }
}

#[tokio::test]
async fn a_channel_swap_or_operator_policy_change_stops_the_pending_send() {
    for change in 0..3 {
        let (mut node, mut peer) = connect().await;
        let mut changed = config();
        if change == 0 {
            let Event::Channel(channel) = &mut changed[2] else {
                unreachable!()
            };
            channel.settings.as_mut().unwrap().psk[0] ^= 1;
        } else {
            let Event::Config(settings) = &mut changed[1] else {
                unreachable!()
            };
            let radio = settings.lora.as_mut().unwrap();
            if change == 1 {
                radio.tx_enabled = false;
            } else {
                radio.config_ok_to_mqtt = true;
            }
        }
        let data = payload();
        let (result, ()) = tokio::join!(node.send(&data, 3), reply(&mut peer, changed, false));
        assert!(result.is_err());
        assert!(peer.read::<ToRadio>().now_or_never().is_none());
    }
}

#[test]
fn protocol_numbers_match_independent_stream_records() {
    // Literal wire messages are intentional. Using our own encoder for both
    // halves of a fixture cannot catch a wrong field number or wire type.
    let request = ToRadio {
        packet: None,
        want_config_id: Some(7),
    };
    assert_eq!(request.encode_to_vec(), [0x18, 7]);
    let event = |raw: &[u8]| FromRadio::decode(raw).unwrap().event.unwrap();
    assert!(matches!(event(&[0x38, 7]), Event::Complete(7)));
    let Event::NodeInfo(owner) = event(&[0x22, 6, 0x08, 42, 0x12, 2, 0x30, 1]) else {
        panic!("owner")
    };
    assert_eq!(owner.num, 42);
    assert!(owner.user.unwrap().is_licensed);
    let Event::Config(config) = event(&[
        0x2a, 13, 0x32, 11, 0x08, 1, 0x10, 3, 0x38, 1, 0x48, 1, 0xc8, 6, 1,
    ]) else {
        panic!("radio")
    };
    let radio = config.lora.unwrap();
    assert!(radio.use_preset && radio.tx_enabled && radio.config_ok_to_mqtt);
    assert_eq!(radio.region, 1);
    assert_eq!(preset(radio.modem_preset).unwrap().name, "MEDIUM_SLOW");
    let Event::Channel(channel) = event(&[
        0x52, 16, 0x08, 1, 0x12, 10, 0x12, 1, 1, 0x1a, 5, b'R', b'C', b'h', b'a', b't', 0x18, 2,
    ]) else {
        panic!("channel")
    };
    assert_eq!(secondary(&channel).unwrap().unwrap().0, 1);

    let mut data = vec![
        0x12, 63, 0x0d, 0x44, 0x33, 0x22, 0x11, 0x15, 0xff, 0xff, 0xff, 0xff, 0x18, 2, 0x22, 49,
        0x08, 0xac, 2, 0x12, 42, 0x41,
    ];
    data.extend([0; 41]);
    data.extend([0x48, 0]);
    let Event::Packet(packet) = event(&data) else {
        panic!("packet")
    };
    assert_eq!(packet.from, 0x1122_3344);
    assert_eq!(packet.to, BROADCAST);
    assert_eq!(packet.channel, 2);
    let Some(Payload::Decoded(message)) = packet.payload else {
        panic!("body")
    };
    assert_eq!(message.portnum, 300);
    assert_eq!(message.bitfield, Some(0));
    assert_eq!(message.payload.len(), 42);
}
