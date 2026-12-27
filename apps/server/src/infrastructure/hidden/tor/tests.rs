use super::*;
use std::future::{Ready, ready};
use tokio::io::{DuplexStream, duplex};

// Synthetic v3 fixture used in crates/netcard/tests/cards.rs (32 bytes of 12).
const HOST: &str = "bqgaydambqgaydambqgaydambqgaydambqgaydambqgaydambqgctzyd.onion";
const NONCE: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";

fn never_connect(_: SocketAddr) -> Ready<io::Result<DuplexStream>> {
    panic!("invalid configuration reached the dialer")
}

#[tokio::test]
async fn rejects_invalid_service_nonce_or_endpoint_before_connecting() {
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, 9050));
    assert!(valid_host(HOST));
    for host in [
        HOST.to_uppercase(),
        HOST.replacen('b', "c", 1),         // checksum
        HOST.replace("d.onion", "c.onion"), // version
        format!("http://{HOST}"),
        format!("user@{HOST}"),
        format!("{HOST}:80"),
        format!("{HOST}/"),
        format!("sub.{HOST}"),
        format!("{HOST}."),
        format!("{HOST}\r\nHost: example.org"),
        "example.org".into(),
        "127.0.0.1".into(),
        "abcdefghijklmnop.onion".into(),
    ] {
        assert!(!valid_host(&host), "{host:?}");
        assert_eq!(
            check(endpoint, &host, NONCE, never_connect)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::InvalidInput
        );
    }
    for nonce in ["", &NONCE[1..], &NONCE.to_uppercase(), &"z".repeat(64)] {
        assert!(check(endpoint, HOST, nonce, never_connect).await.is_err());
    }
    for addr in [
        "127.0.0.1:0",
        "127.0.0.2:9050",
        "0.0.0.0:9050",
        "192.0.2.1:9050",
        "10.0.0.1:9050",
        "[::]:9050",
        "[::1%2]:9050",
        "[::ffff:127.0.0.1]:9050",
    ] {
        assert!(
            check(addr.parse().unwrap(), HOST, NONCE, never_connect)
                .await
                .is_err()
        );
    }
}

fn connect_frame() -> Vec<u8> {
    let mut expected = vec![5, 1, 0, 3, 62];
    expected.extend_from_slice(HOST.as_bytes());
    expected.extend_from_slice(&[0, 80]);
    expected
}

#[tokio::test]
async fn refuses_other_methods_failed_or_truncated_connect_before_http() {
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, 9050));
    for reply in [
        &[5, 255][..],
        &[5, 2],
        &[4, 0],
        &[5],
        &[5, 0, 5, 4, 0, 1],           // Tor cannot reach the service
        &[5, 0, 4, 0, 0, 1],           // wrong version
        &[5, 0, 5, 0, 1, 1],           // reserved byte
        &[5, 0, 5, 0, 0, 2],           // unknown address type
        &[5, 0, 5, 0, 0, 3, 0, 0, 80], // empty name
        &[5, 0, 5, 0, 0, 3, 255, b'a'],
        &[5, 0, 5, 0, 0, 1, 0, 0, 0, 0, 0], // short port
        &[5, 0, 5, 0, 0, 4, 0, 0],
    ] {
        let (client, mut proxy) = duplex(512);
        proxy.write_all(reply).await.unwrap();
        proxy.shutdown().await.unwrap();
        let result = check(endpoint, HOST, NONCE, |_| ready(Ok(client))).await;
        assert!(result.is_err());
        let mut sent = Vec::new();
        proxy.read_to_end(&mut sent).await.unwrap();
        let mut expected = vec![5, 1, 0];
        if reply.starts_with(&[5, 0]) {
            expected.extend(connect_frame());
        }
        assert_eq!(sent, expected);
    }
}

#[tokio::test(start_paused = true)]
async fn an_unresponsive_socks_port_times_out_and_closes() {
    let (client, mut proxy) = duplex(8);
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, 9050));
    let result = check(endpoint, HOST, NONCE, |_| ready(Ok(client))).await;
    assert_eq!(result.unwrap_err().kind(), ErrorKind::TimedOut);
    let mut sent = Vec::new();
    proxy.read_to_end(&mut sent).await.unwrap();
    assert_eq!(sent, [5, 1, 0]);
}

async fn receive_card_request(proxy: &mut DuplexStream, bound: &[u8]) {
    let mut greeting = [0; 3];
    proxy.read_exact(&mut greeting).await.unwrap();
    assert_eq!(greeting, [5, 1, 0]);
    proxy.write_all(&[5, 0]).await.unwrap();
    let mut connect = [0; 69];
    proxy.read_exact(&mut connect).await.unwrap();
    assert_eq!(connect.as_slice(), connect_frame());
    proxy.write_all(&[5, 0, 0]).await.unwrap();
    proxy.write_all(bound).await.unwrap();
    proxy.write_all(&[0, 0]).await.unwrap();
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        assert!(header.len() < 2048);
        header.push(proxy.read_u8().await.unwrap());
    }
    let header = String::from_utf8(header).unwrap();
    let mut lines = header.lines();
    assert_eq!(lines.next(), Some("GET /.well-known/rchat-card HTTP/1.1"));
    let fields: Vec<_> = lines.filter_map(|line| line.split_once(": ")).collect();
    let values = |key: &str| {
        fields
            .iter()
            .filter(|(name, _)| name.eq_ignore_ascii_case(key))
            .map(|(_, value)| *value)
            .collect::<Vec<_>>()
    };
    assert_eq!(values("host"), [HOST]);
    assert_eq!(values("x-rchat-challenge"), [NONCE]);
    assert_eq!(values("accept"), ["application/vnd.rchat.card"]);
    assert_eq!(values("connection"), ["close"]);
    for key in ["authorization", "proxy-authorization", "cookie", "referer"] {
        assert!(values(key).is_empty());
    }
}

#[tokio::test]
async fn forwards_the_exact_proof_and_binary_card_for_local_verification() {
    let endpoint = SocketAddr::from((Ipv4Addr::LOCALHOST, 9050));
    let (client, mut proxy) = duplex(8);
    let call = check(endpoint, HOST, NONCE, |addr| {
        assert_eq!(addr, endpoint);
        ready(Ok(client))
    });
    let proof = "f".repeat(64);
    let card = [0, 0xff, b'\r', b'\n', 1];
    let provider = async {
        receive_card_request(&mut proxy, &[1, 0, 0, 0, 0]).await;
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.rchat.card\r\n\
             Content-Length: {}\r\nX-RChat-Proof: {proof}\r\nConnection: close\r\n\r\n",
            card.len()
        );
        proxy.write_all(header.as_bytes()).await.unwrap();
        proxy.write_all(&card).await.unwrap();
        proxy.shutdown().await.unwrap();
    };
    let (result, ()) = tokio::join!(call, provider);
    assert_eq!(result.unwrap(), [proof.as_bytes(), &card].concat());
}

#[tokio::test]
async fn only_the_card_request_uses_the_tunnel_and_redirects_are_refused() {
    let endpoint = SocketAddr::from((Ipv6Addr::LOCALHOST, 9050));
    let mut v6 = [0; 17];
    v6[0] = 4;
    for (bound, status) in [
        (&[1, 0, 0, 0, 0][..], "302 Found"),
        (&v6, "307 Temporary Redirect"),
        (&[3, 3, b'f', b'o', b'o'], "200 OK"),
    ] {
        let (client, mut proxy) = duplex(512);
        let call = check(endpoint, HOST, NONCE, |addr| {
            assert_eq!(addr, endpoint);
            ready(Ok(client))
        });
        let provider = async move {
            receive_card_request(&mut proxy, bound).await;
            let response = format!(
                "HTTP/1.1 {status}\r\nLocation: https://example.org/\r\n\
                 Content-Type: application/vnd.rchat.card\r\nContent-Length: 1\r\n\
                 X-RChat-Proof: {}\r\nConnection: close\r\n\r\nx",
                "f".repeat(64)
            );
            proxy.write_all(response.as_bytes()).await.unwrap();
            proxy.shutdown().await.unwrap();
            let mut more = Vec::new();
            proxy.read_to_end(&mut more).await.unwrap();
            assert!(more.is_empty());
        };
        let (result, ()) = tokio::join!(call, provider);
        assert!(result.is_err());
    }
}
