//! Run inside scripts/rig/proxies. The fixture rotates secrets on every run.
use rchat_forwarder::{
    Forwarder, Secrets,
    route::{Entry, Platform, Policy, guard::Destination, parse_settings},
};
use secrecy::SecretString;
use serde_json::json;
use std::{io, sync::Arc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
    let mut data = vec![0; 131073];
    getrandom::fill(&mut data).unwrap();
    let mut reply = vec![0; data.len()];
    let (mut read, mut write) = tokio::io::split(&mut stream);
    let (sent, received) = tokio::join!(write.write_all(&data), read.read_exact(&mut reply));
    sent.unwrap();
    assert_eq!(received.unwrap(), data.len());
    assert!(data == reply);
}
