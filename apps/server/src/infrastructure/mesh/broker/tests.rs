//! In-memory MQTT records and a temporary database. No sockets or DNS.
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::*;
use crate::api::test_util::{done, temp_state};

const FILTER: &str = "msh/US/2/e/RChat/#";
const TOPIC: &str = "msh/US/2/e/RChat/!11223344";
const KEY: &str = "AAECAwQFBgcICQoLDA0ODw==";

fn entry() -> serde_json::Value {
    serde_json::json!({
        "url":"mqtts://broker.example:8883",
        "topic":FILTER, "psk":KEY, "user":"test-user","password":"test-password",
        "downlink":{"sender":"!1234abcd","gateway_id":"!11223344",
                    "is_licensed":false,"preset":"LONG_FAST"}
    })
}

fn config(value: serde_json::Value) -> anyhow::Result<Config> {
    Config::parse(&serde_json::json!([value]).to_string())
}

/// Put a real device frame through both the MQTT and Meshtastic codecs.
pub(in crate::infrastructure::mesh) async fn via_mqtt(
    state: &AppState,
    from: u32,
    frame: Vec<u8>,
    receiver: Gateway,
) -> Uplink {
    let config = config(entry()).unwrap();
    let broker = &config.0[0];
    let envelope = envelope::from_radio(broker, from, frame);
    let wire = mqtt::publish(TOPIC, &envelope).unwrap();
    let mut stream = wire.as_slice();
    let record = mqtt::Reader::new().read(&mut stream).await.unwrap();
    let mqtt::Event::Publish { topic, body } = record.event().unwrap() else {
        panic!("expected a publication");
    };
    ingest(state, broker, receiver, topic, body).await.unwrap()
}

#[test]
fn selection_is_explicit_and_errors_do_not_echo_operator_secrets() {
    let empty = Config::load(&rchat_settings::Env::new(&|_| None)).unwrap();
    assert!(!empty.enabled());
    let valid = config(entry()).unwrap();
    assert!(valid.enabled());
    let text = format!("{valid:?}");
    for secret in [KEY, "test-user", "test-password", "broker.example", FILTER] {
        assert!(!text.contains(secret));
    }
    let mut local = entry();
    local["url"] = "mqtt://[::1]".into();
    local.as_object_mut().unwrap().remove("downlink");
    assert!(config(local).unwrap().0[0].transmit.is_none());
    assert!(link::Endpoint::parse("mqtt://127.0.0.1:1883").is_some());
    for bad in [
        "mqtt://broker.example",
        "mqtt://localhost",
        "mqtt://0.0.0.0:1883",
        "mqtt://192.168.0.2",
        "mqtt://127.0.0.1:0",
        "mqtts://169.254.169.254",
        "mqtts://user:test-password@broker.example",
        "mqtts://broker.example/path",
        "mqtts://broker.example?q=1",
        "mqtts://private.onion",
        "mqtts://10.0.0.1",
        "mqtts://broker.example:99999",
        "mqtts://broker.example#insecure",
        "mqtts://broker.example:8883\\@evil.example",
        "https://broker.example",
    ] {
        let mut invalid = entry();
        invalid["url"] = bad.into();
        let error = config(invalid).unwrap_err().to_string();
        assert!(!error.contains(bad) && !error.contains("test-password"));
    }
    for (field, bad) in [
        ("topic", "msh/+/2/e/RChat/#"),
        ("topic", "msh/US/2/e/Other/#"),
        ("topic", "msh/US/2/json/RChat/#"),
        ("topic", "msh/US/2/e/RChat/#/more"),
        ("psk", "AQ=="),
        ("psk", "AAAAAAAAAAAAAAAAAAAAAA=="),
    ] {
        let mut invalid = entry();
        invalid[field] = bad.into();
        assert!(config(invalid).is_err());
    }
    let mut licensed = entry();
    licensed["downlink"]["is_licensed"] = true.into();
    assert!(config(licensed).is_err());
    let mut missing = entry();
    missing["downlink"]
        .as_object_mut()
        .unwrap()
        .remove("is_licensed");
    assert!(config(missing).is_err());
    let mut partial = entry();
    partial.as_object_mut().unwrap().remove("password");
    assert!(config(partial).is_err());
    assert!(Config::parse(&serde_json::json!([entry(), entry()]).to_string()).is_err());
    assert!(Config::parse(&serde_json::json!(vec![entry(); 9]).to_string()).is_err());
}

// One byte at a time, independently of the MQTT record boundaries.
struct Tape<'a> {
    input: &'a [u8],
    output: Vec<u8>,
}

impl AsyncRead for Tape<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Some((&byte, tail)) = self.input.split_first() {
            buf.put_slice(&[byte]);
            self.input = tail;
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Tape<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.output.extend_from_slice(data);
        Poll::Ready(Ok(data.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn subscriptions_need_positive_acknowledgements_for_this_session() {
    let config = config(entry()).unwrap();
    let mut tape = Tape {
        input: &[0x20, 2, 0, 0, 0x90, 3, 0, 1, 0],
        output: vec![],
    };
    mqtt::Reader::new()
        .start(&mut tape, &config.0[0])
        .await
        .unwrap();
    assert!(tape.output.starts_with(&[0x10]));
    assert!(tape.output.windows(8).any(|w| w == b"\x00\x04MQTT\x04\xc2"));
    assert!(
        tape.output
            .windows(FILTER.len())
            .any(|w| w == FILTER.as_bytes())
    );
    for bad in [
        &[0x20u8, 2, 0, 5][..],
        &[0x20, 2, 1, 0],
        &[0x20, 2, 0, 0, 0x90, 3, 0, 1, 0x80],
        &[0x20, 2, 0, 0, 0x90, 3, 0, 2, 0],
        &[0x20, 2, 0, 0, 0x90, 3, 0, 1, 1],
    ] {
        let mut denied = Tape {
            input: bad,
            output: vec![],
        };
        assert!(
            mqtt::Reader::new()
                .start(&mut denied, &config.0[0])
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn mqtt_framing_is_bounded_and_retained_records_never_enter_the_mesh() {
    let bytes = mqtt::publish(TOPIC, &[4; 300]).unwrap();
    let mut reader = mqtt::Reader::new();
    let mut stream = bytes.as_slice();
    let packet = reader.read(&mut stream).await.unwrap();
    let mqtt::Event::Publish { topic, body } = packet.event().unwrap() else {
        panic!("publication")
    };
    assert_eq!(topic, TOPIC);
    assert_eq!(body, [4; 300]);
    assert!(stream.is_empty());
    let mut retained = bytes.to_vec();
    retained[0] = 0x31;
    let packet = reader.read(&mut retained.as_slice()).await.unwrap();
    assert!(matches!(packet.event(), Ok(mqtt::Event::Retained)));
    for mut invalid in [
        &[0x30u8, 0x80, 0][..],
        &[0x30, 0x81, 8],
        &[0x30, 0xff, 0xff, 1],
        &[0x30, 0x80],
        &[0x30, 3, 0, 1],
    ] {
        assert!(mqtt::Reader::new().read(&mut invalid).await.is_err());
    }
    for mut invalid in [
        &[0x30u8, 2, 0, 9][..],
        &[0x30, 3, 0, 1, b'#'],
        &[0x32, 0],
        &[0xd0, 1, 0],
    ] {
        assert!(
            mqtt::Reader::new()
                .read(&mut invalid)
                .await
                .unwrap()
                .event()
                .is_err()
        );
    }
}

#[tokio::test]
async fn one_copy_holds_the_subscription_and_packet_ids_survive_takeover() {
    let (state, path) = temp_state("mesh_mqtt_lease").await;
    let one = Lease([1; 16]);
    let two = Lease([2; 16]);
    assert!(one.renew(&state).await.unwrap());
    assert!(!two.renew(&state).await.unwrap());
    assert!(two.packet_id(&state, 17).await.is_err());
    let id = one.packet_id(&state, 17).await.unwrap();
    sqlx::query("UPDATE mesh_mqtt_lease SET expires_at=0")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(two.renew(&state).await.unwrap());
    assert!(one.packet_id(&state, 17).await.is_err());
    assert_eq!(two.packet_id(&state, 17).await.unwrap(), id + 1);
    sqlx::query("UPDATE mesh_mqtt_counters SET packet_id=4294967295 WHERE sender=17")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(two.packet_id(&state, 17).await.is_err());
    sqlx::query("INSERT INTO settings(key,value) VALUES('mesh','0') ON CONFLICT(key) DO UPDATE SET value='0'")
        .execute(&state.db).await.unwrap();
    assert!(!two.renew(&state).await.unwrap());
    done(state, path).await;
}
