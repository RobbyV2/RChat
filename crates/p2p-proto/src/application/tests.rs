use super::*;
use crate::{
    event1::{self, Invalid, RoomAuth},
    keys::{KeyPair, sign_cert},
};
use serde_json::json;

const PB: Format = Format::Protobuf;
const VECTORS: &str = include_str!("../../tests/peer_frames.json");

#[test]
fn every_case_has_the_same_bytes_in_prost_and_protobuf_es() {
    let vectors: Vec<Value> = serde_json::from_str(VECTORS).unwrap();
    let mut kinds = vec![];
    for row in &vectors {
        let msg = &row["msg"];
        let kind = msg["t"].as_str().unwrap();
        kinds.push(kind);
        let wire = from_b64u(row["wire"].as_str().unwrap()).unwrap();
        assert_eq!(PB.encode(msg).unwrap(), wire, "{kind}");
        assert_eq!(PB.decode(&wire).unwrap().as_ref(), Some(msg), "{kind}");
        assert!(Format::Legacy.decode(&wire).is_err());
    }
    assert_eq!(kinds, TYPES);
}

#[test]
fn signed_events_retain_their_ids_and_need_the_same_devices_and_membership() {
    let ik = KeyPair::from_seed([2; 32]);
    let dk = KeyPair::from_seed([3; 32]);
    let room = b64u(&[4; 32]);
    let content = json!({"body":"café"});
    let (id, wire) = event1::build_event(&ik, &dk, &room, "msg", &content, &[], 0, 27).unwrap();
    let original = json!({"t":"push","room":room,"ev":wire});
    let bytes = PB.encode(&original).unwrap();
    let mut decoded = PB.decode(&bytes).unwrap().unwrap();
    assert_eq!(decoded, original);
    let auth = RoomAuth {
        room: &room,
        members: Some(&[ik.id()]),
        certs: &[sign_cert(&ik, &dk.pk, 1, "test").unwrap()],
        revocations: &[],
        known: true,
    };
    assert_eq!(event1::validate(&decoded["ev"], &auth).unwrap().id, id);
    let denied = RoomAuth {
        members: Some(&[]),
        ..auth
    };
    assert_eq!(
        event1::validate(&decoded["ev"], &denied),
        Err(Invalid::Sender)
    );
    decoded["ev"]["c"]["body"] = "altered".into();
    assert_eq!(
        event1::validate(&decoded["ev"], &auth),
        Err(Invalid::Content)
    );
}

#[test]
fn signed_octets_survive_chunking_while_bcc_and_snapshot_presence_stay_distinct() {
    let object = vec![0xff; 120_000];
    let msg = json!({"t":"letter_push","bundle":{
        "id":b64u(&[2;32]),"via":"bcc","to":"abcdefghijklmnopqrstuv","start":0,
        "objects":[b64u(&object)],"more":false,"snapshots":[],"snapshotStart":0,"snapshotMore":false
    }});
    let encoded = PB.encode(&msg).unwrap();
    assert!(encoded.len() * 10 < Format::Legacy.encode(&msg).unwrap().len() * 8);
    let mut reader = frames::Reassembler::default();
    let mut received = None;
    for part in frames::chunk(&encoded).unwrap() {
        received = reader.push(&part).unwrap();
    }
    let received = received.unwrap();
    assert_eq!(PB.decode(&received).unwrap(), Some(msg));
    let Some(Body::LetterPush(mut page)) = pb::PeerFrame::decode(&received[..]).unwrap().body
    else {
        panic!("expected a typed letter")
    };
    let bundle = page.bundle.as_mut().unwrap();
    assert_eq!(bundle.objects[0], object);
    assert!(bundle.snapshots.is_some());
    assert_eq!(bundle.via, pb::RecipientField::Bcc as i32);
    bundle.via = 99;
    let invalid = pb::PeerFrame {
        body: Some(Body::LetterPush(page)),
    }
    .encode_to_vec();
    assert_eq!(PB.decode(&invalid), Err(FrameError::BadProtobuf));
}

#[test]
fn limits_and_newer_cases_do_not_bypass_the_legacy_or_binary_parser() {
    let mut hello = json!({"t":"hello","caps":["bulk1"]});
    assert!(!Format::advertises(&hello));
    assert!(Format::advertise(&mut hello));
    assert_eq!(hello["caps"], json!(["bulk1", "pb1"]));
    assert!(Format::advertises(&hello));
    let ping = json!({"t":"ping"});
    assert_eq!(Format::Legacy.encode(&ping).unwrap(), br#"{"t":"ping"}"#);
    assert_eq!(PB.encode(&ping).unwrap(), [10, 0]);
    let extension = json!({"t":"future","x":[1,2]});
    assert_eq!(
        PB.decode(&PB.encode(&extension).unwrap()).unwrap(),
        Some(extension)
    );
    assert_eq!(
        PB.encode(&json!({"t":"letter_ack","ids":[7]})),
        Err(FrameError::BadProtobuf)
    );
    assert_eq!(PB.decode(&[0x82, 0x08, 0]), Ok(None));
    assert_eq!(PB.decode(&[10, 1]), Err(FrameError::BadProtobuf));
    assert_eq!(PB.decode(&[10, 0, 18, 0]), Err(FrameError::BadProtobuf));
    assert_eq!(
        PB.decode(&vec![1; MESSAGE_MAX + 1]),
        Err(FrameError::MessageTooLarge)
    );
    let excessive = pb::PeerFrame {
        body: Some(Body::Sheads(pb::Heads {
            heads: Some(pb::ByteList {
                values: vec![vec![]; 8193],
            }),
            ..Default::default()
        })),
    }
    .encode_to_vec();
    assert_eq!(PB.decode(&excessive), Err(FrameError::BadProtobuf));
    assert!(
        pb::CanonicalRecord {
            preimage: br#"{"x": 1}"#.to_vec()
        }
        .give()
        .is_none()
    );
    let invalid = pb::PeerFrame {
        body: Some(Body::BlobHas(pb::BlobHas {
            rid: frames::COUNTER_MAX + 1,
            hashes: vec![],
        })),
    }
    .encode_to_vec();
    assert_eq!(PB.decode(&invalid), Err(FrameError::BadProtobuf));
}
