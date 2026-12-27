use super::*;
use std::net::{Ipv6Addr, SocketAddrV6};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream, duplex};

const V4: SocketAddr = SocketAddr::new(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), 4444);
const V6: SocketAddr = SocketAddr::new(std::net::IpAddr::V6(Ipv6Addr::LOCALHOST), 4444);
const NONCE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn host() -> String {
    format!("{}q.b32.i2p", "x".repeat(51))
}

#[test]
fn destination_is_canonical_down_to_the_unused_base32_bits() {
    // A 256-bit destination hash fills one bit of its final base32 digit.
    for last in "abcdefghijklmnopqrstuvwxyz234567".chars() {
        let name = format!("{}{last}.b32.i2p", "2".repeat(51));
        assert_eq!(valid_host(&name), matches!(last, 'a' | 'q'));
    }
    assert!(valid_host(&host()));
    for length in [0, 51, 53, 56, 63] {
        assert!(!valid_host(&format!("{}.b32.i2p", "a".repeat(length))));
    }
}

async fn no_dial(_: SocketAddr) -> io::Result<DuplexStream> {
    panic!("invalid configuration reached the I2P connector");
}

#[tokio::test]
async fn invalid_endpoints_hosts_and_challenges_are_rejected_before_connecting() {
    let name = host();
    for endpoint in [
        "0.0.0.0:4444".parse().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
        "127.0.0.2:4444".parse().unwrap(),
        "10.0.0.1:4444".parse().unwrap(),
        "192.0.2.1:4444".parse().unwrap(),
        "[::]:4444".parse().unwrap(),
        "[::1]:0".parse().unwrap(),
        "[::ffff:127.0.0.1]:4444".parse().unwrap(),
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 4444, 0, 1)),
        SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 4444, 1, 0)),
    ] {
        let error = via_proxy(endpoint, &name, NONCE, no_dial)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    for invalid in [
        "other.example".to_owned(),
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "named.i2p".to_owned(),
        name.to_uppercase(),
        format!("{name}."),
        format!("{name}:80"),
        format!("http://{name}"),
        format!("user@{name}"),
        format!("{name}@other.example"),
        format!("{name}/somewhere"),
        format!("{name}?outproxy=1"),
        format!("{name}#fragment"),
        format!("{name}\r\nHost: other.example"),
        name.replacen('x', "0", 1),
        name.replacen('x', "é", 1),
        name.replacen('x', "%78", 1),
    ] {
        let error = via_proxy(V4, &invalid, NONCE, no_dial).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
    for invalid in [
        NONCE[1..].to_owned(),
        format!("{NONCE}0"),
        NONCE.to_uppercase(),
        "g".repeat(64),
        format!("{}\r\n", &NONCE[..62]),
    ] {
        let error = via_proxy(V6, &name, &invalid, no_dial).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
    }
}

/// A duplex peer sees exactly the bytes that would reach the selected proxy.
/// No listener, resolver or ambient HTTP client participates in this test.
async fn exchange(endpoint: SocketAddr, reply: &[u8]) -> io::Result<Vec<u8>> {
    let name = host();
    let (client, mut proxy) = duplex(4096);
    let probe = via_proxy(endpoint, &name, NONCE, |target| async move {
        assert_eq!(target, endpoint);
        Ok(client)
    });
    let peer = async {
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"\r\n\r\n") {
            assert!(bytes.len() < 4096);
            bytes.push(proxy.read_u8().await.unwrap());
        }
        let head = String::from_utf8(bytes).unwrap();
        let mut lines = head.split("\r\n");
        assert_eq!(
            lines.next().unwrap(),
            format!("GET http://{name}/.well-known/rchat-card HTTP/1.1")
        );
        let mut hosts = Vec::new();
        let mut challenges = Vec::new();
        for line in lines.take_while(|line| !line.is_empty()) {
            let (key, value) = line.split_once(':').unwrap();
            match key.to_ascii_lowercase().as_str() {
                "host" => hosts.push(value.trim()),
                "x-rchat-challenge" => challenges.push(value.trim()),
                "connection" => assert_eq!(value.trim(), "close"),
                "accept" => assert_eq!(value.trim(), "application/vnd.rchat.card"),
                "content-length" => assert_eq!(value.trim(), "0"),
                _ => panic!("unexpected {key} header"),
            }
        }
        assert_eq!(hosts, [name.as_str()]);
        assert_eq!(challenges, [NONCE]);
        proxy.write_all(reply).await.unwrap();
        proxy.shutdown().await.unwrap();
    };
    let (result, ()) = tokio::join!(probe, peer);
    result
}

#[tokio::test]
async fn the_proxy_receives_only_the_card_request_and_returns_the_exact_proof_and_bytes() {
    let proof = "a1".repeat(32);
    let card = b"\x00\xff\xfc\r\n\x01";
    let mut response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.rchat.card\r\n\
         X-RChat-Proof: {proof}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        card.len(),
    )
    .into_bytes();
    response.extend_from_slice(card);
    let mut expected = proof.into_bytes();
    expected.extend_from_slice(card);
    for endpoint in [V4, V6] {
        assert_eq!(exchange(endpoint, &response).await.unwrap(), expected);
    }
}

#[tokio::test]
async fn redirects_and_location_headers_are_rejected_even_with_a_well_formed_proof() {
    for status in ["302 Found", "200 OK"] {
        let response = format!(
            "HTTP/1.1 {status}\r\nLocation: https://elsewhere.invalid/\r\n\
             Content-Type: application/vnd.rchat.card\r\nX-RChat-Proof: {}\r\n\
             Content-Length: 1\r\nConnection: close\r\n\r\nx",
            "f".repeat(64),
        );
        assert!(exchange(V4, response.as_bytes()).await.is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn a_failed_or_silent_local_proxy_never_tries_another_route() {
    let offline = via_proxy(V4, &host(), NONCE, |target| async move {
        assert_eq!(target, V4);
        Err::<DuplexStream, _>(io::Error::from(ErrorKind::ConnectionRefused))
    })
    .await
    .unwrap_err();
    assert_eq!(offline.kind(), ErrorKind::ConnectionRefused);
    let silent = via_proxy(V6, &host(), NONCE, |_| {
        std::future::pending::<io::Result<DuplexStream>>()
    })
    .await
    .unwrap_err();
    assert_eq!(silent.kind(), ErrorKind::TimedOut);
}
