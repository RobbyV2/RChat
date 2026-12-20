//! Run inside scripts/rig/proxies. The fixture rotates secrets on every run.
use rchat_forwarder::{
    Forwarder, Secrets,
    route::{Entry, Platform, Policy, guard::Destination, parse_settings},
};
use secrecy::SecretString;
use serde_json::json;
use std::{io, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::{Duration, Instant, sleep_until};

struct Fixture(SecretString);

impl Secrets for Fixture {
    fn read(&self, _: &rchat_route::Hop) -> Option<SecretString> {
        Some(self.0.clone())
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    let fixture = Fixture(SecretString::from(line));
    let chain: Vec<_> = std::env::args()
        .skip(1)
        .enumerate()
        .map(|(index, name)| {
            let (kind, port) = match name.as_str() {
                "http" => ("http", 18101),
                "https" => ("http", 18102),
                "socks4a" => ("socks4a", 18103),
                "socks5" => ("socks5", 18104),
                "auth" => ("socks5", 18105),
                _ => ("shadowsocks", 18106),
            };
            let host = if index == 0 {
                "127.0.0.1".to_owned()
            } else {
                format!("{name}.test")
            };
            json!({
                "id":format!("fixture{index}"), "kind":kind, "host":host, "port":port,
                "user":(name == "auth").then_some("fixture"), "method":name, "tls":name == "https"
            })
        })
        .collect();
    let settings = json!({"v":1,"mode":"chain","chain":chain}).to_string();
    let policy = Policy::new(parse_settings(Some(settings.as_bytes())), Platform::Runtime);
    let f = Forwarder::new(policy, Arc::new(fixture));
    let dest = Destination::new("echo.test", 18080).unwrap();
    let mut stream = f
        .connect(Entry::Webview { own_ports: &[] }, dest)
        .await
        .unwrap();
    // The optional load run offers 125,000 bytes every 20 ms in each direction.
    // Pace writes independently of replies so the stream can have more than
    // one block in flight even when the proxy buffers data.
    let load = std::env::var("RCHAT_RIG_LOAD").as_deref() == Ok("1");
    let (length, rounds) = if load { (125000, 250_u64) } else { (131073, 1) };
    let mut data = vec![0; length];
    getrandom::fill(&mut data).unwrap();
    let mut reply = vec![0; data.len()];
    let (mut read, mut write) = tokio::io::split(&mut stream);
    let mut sent = Vec::with_capacity(rounds as usize);
    let mut received = Vec::with_capacity(rounds as usize);
    let mut expected = data.clone();
    let started = Instant::now();
    let send = async {
        for round in 1..=rounds {
            data[..8].copy_from_slice(&round.to_be_bytes());
            sent.push(Instant::now());
            write.write_all(&data).await.unwrap();
            if load {
                sleep_until(started + Duration::from_millis(round * 20)).await;
            }
        }
    };
    let receive = async {
        for round in 1..=rounds {
            expected[..8].copy_from_slice(&round.to_be_bytes());
            assert_eq!(read.read_exact(&mut reply).await.unwrap(), length);
            assert!(expected == reply);
            received.push(Instant::now());
        }
    };
    tokio::join!(send, receive);
    if load {
        let seconds = started.elapsed().as_secs_f64();
        let rate = (length * 8) as f64 * rounds as f64 / seconds / 1e6;
        let mut latency: Vec<_> = sent.into_iter().zip(received).map(|(a, b)| b - a).collect();
        latency.sort_unstable();
        println!(
            "seconds={seconds:.3} mbit_each_way={rate:.2} echo_p50={:?} echo_p95={:?}",
            latency[latency.len() / 2],
            latency[latency.len() * 95 / 100]
        );
    }
}
