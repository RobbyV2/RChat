use super::*;
use std::net::Ipv4Addr;

fn bytes(input: &str) -> Vec<u8> {
    input
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn pinned_peerjs_pack_frames_match_the_browser() {
    // Produced by peerjs-js-binarypack's pack on the ordinary web wire messages.
    let mut stream = Stream::default();
    for (wire, expected) in [
        (
            "84b474797065b46d657461b26964b3616263b46d696d65b178b473697a6504",
            Packet::Meta(4),
        ),
        (
            "83b474797065b56368756e6bb26964b3616263b464617461a401020304",
            Packet::Chunk(vec![1, 2, 3, 4]),
        ),
        ("82b474797065b3656e64b26964b3616263", Packet::End),
        (
            "83b474797065b466696c65b26964b3616263b464617461b84151494442413d3d",
            Packet::Legacy(vec![1, 2, 3, 4]),
        ),
    ] {
        let raw = bytes(wire);
        assert_eq!(stream.push(&raw, "abc", 4), Ok(Some(expected)));
        assert_eq!(stream.push(&raw, "wrong", 4), Err(Error::Missing));
        for n in 0..raw.len() {
            assert!(stream.push(&raw[..n], "abc", 4).is_err())
        }
    }
    assert_eq!(
        hex(&packet::get("abc", "t")),
        "85b474797065b3676574b26964b3616263b76368756e6b6564c3b461636b73c3b5746f6b656eb174"
    );
}

#[test]
fn fragments_are_bounded_and_cannot_splice_two_peer_messages() {
    let mut raw = bytes("83b474797065b56368756e6bb26964b3616263b464617461da4000");
    raw.extend([9; 16384]);
    let piece = |group: u8, n: u8, total: u8| {
        let body = raw.chunks(16300).nth(n as usize).unwrap();
        let mut buf = bytes("84ba5f5f7065657244617461");
        buf.extend([group, 0xb1, b'n', n]);
        buf.extend(bytes("b5746f74616c"));
        buf.push(total);
        buf.extend(bytes("b464617461da"));
        buf.extend((body.len() as u16).to_be_bytes());
        buf.extend(body);
        buf
    };
    let mut s = Stream::default();
    assert_eq!(s.push(&piece(1, 1, 2), "abc", 0), Err(Error::Data));
    assert_eq!(s.push(&piece(1, 0, 80), "abc", 0), Err(Error::Data));
    assert_eq!(s.push(&piece(1, 0, 2), "abc", 0), Ok(None));
    assert_eq!(s.push(&piece(2, 1, 2), "abc", 0), Err(Error::Data));
    assert_eq!(
        s.push(&piece(1, 1, 2), "abc", 0),
        Ok(Some(Packet::Chunk(vec![9; 16384])))
    );
}

#[tokio::test]
async fn fetch_requires_the_matching_gateway_reply_and_approved_relays() {
    let new = || Fetch::new(7, "a".repeat(32), Some(4), None, None).unwrap();
    let a = new();
    let b = new();
    let peer = |f: &Fetch| match f.request() {
        ClientMsg::P2pPeer {
            message_id: 7,
            peer_id,
        } => peer_id,
        _ => unreachable!(),
    };
    assert_ne!(peer(&a), peer(&b));
    assert!(Fetch::new(7, "a".repeat(32), Some(4), None, Some(now() - 1)).is_err());
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("target");
    for (fetch, message_id) in [(a, 9), (b, 7)] {
        let config = Config::direct(
            "http://127.0.0.1:1".parse().unwrap(),
            Ipv4Addr::LOCALHOST.into(),
        );
        let source = Source {
            message_id,
            peer_id: "sender".into(),
            token: "token".into(),
            relays: vec!["unknown.example".into()],
        };
        let failed = fetch.save(config, source, dest.clone()).await.unwrap_err();
        assert_eq!(
            failed.0,
            if message_id == 7 {
                "unapproved relay for hosted attachment"
            } else {
                "File not available"
            }
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}
