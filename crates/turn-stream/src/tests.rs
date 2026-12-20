use super::*;
const USER: &str = "0123456789abcdef";

fn allocate(name: Option<&str>) -> Vec<u8> {
    let mut bytes = vec![0, 3, 0, 0, 0x21, 0x12, 0xa4, 0x42];
    bytes.resize(20, 0);
    if let Some(name) = name {
        bytes.extend_from_slice(&[0, 6, 0, name.len() as u8]);
        bytes.extend_from_slice(name.as_bytes());
        bytes = padded(&bytes);
        bytes[3] = (bytes.len() - 20) as u8;
    }
    bytes
}

#[test]
fn ticket_offer_and_renewal_bind_an_expiring_user() {
    let (issued, expires) = Ticket::issue(b"local", USER, 10).unwrap();
    let offers = offered(&issued);
    assert_eq!(select(&offers), Some(issued.as_str()));
    assert_eq!(select(&format!("{PROTOCOL}.{issued}")), None);
    assert_eq!(select(PROTOCOL), None);
    assert_eq!(select(&format!("{offers}, {offers}")), None);
    let ticket = Ticket::verify(b"local", &issued, 11).unwrap();
    assert_eq!(ticket.opaque(), USER);
    assert_eq!(ticket.expires_at(), 610);
    assert!(Ticket::verify(b"local", &issued, expires).is_none());
    assert!(Ticket::verify(b"elsewhere", &issued, 11).is_none());
    assert!(Ticket::issue(b"local", "a username", 10).is_none());
    let data = allocate(None);
    for frame in [
        Frame::Open(255),
        Frame::Data(255, &data),
        Frame::Close(255),
        Frame::Refused(11, 5),
        Frame::Renew(&issued),
    ] {
        assert!(Frame::read(&frame.encode()) == Some(frame));
    }
    for bytes in [
        &[][..],
        &[1, 2, 0, 0],
        &[1, 2, 1],
        &[1, 2, 2, 0],
        &[1, 2, 3],
        &[1, 2, 4],
        &[1, 2, 5],
    ] {
        assert!(Frame::read(bytes).is_none());
    }
}

#[test]
fn messages_survive_split_reads_and_channel_padding() {
    let request = allocate(Some(&format!("123:{USER}")));
    let channel = [0x40, 1, 0, 1, 42];
    for packet in [&request[..], &channel] {
        let mut joined = padded(packet);
        let consumed = joined.len();
        for end in 0..consumed {
            assert_eq!(next_packet(&joined[..end]), Ok(None));
        }
        joined.extend_from_slice(&request);
        assert_eq!(next_packet(&joined), Ok(Some((packet, consumed))));
        assert_eq!(
            next_packet(&joined[consumed..]),
            Ok(Some((&request[..], request.len())))
        );
        assert!(Frame::read(&Frame::Data(1, &joined).encode()).is_none());
    }
    assert_eq!(next_packet(&[0x80, 0, 0, 0]), Err(Malformed));
    assert_eq!(next_packet(&[0, 3, 0, 1]), Err(Malformed));
    assert_eq!(next_packet(&[0, 3, 255, 252]), Err(Malformed));
    assert_eq!(next_packet(&[0, 3, 0, 0, 0, 0, 0, 0]), Err(Malformed));
    let mut full = vec![0x7f, 0xff, 0xff, 0xff];
    full.resize(TURN_FRAME_MAX, 0);
    assert_eq!(next_packet(&full), Ok(None));
    assert_eq!(
        next_packet(&padded(&full)),
        Ok(Some((&full[..], TURN_FRAME_MAX + 1)))
    );
}

#[test]
fn a_renewed_grant_accepts_only_its_users_unexpired_allocate() {
    let grant = format!("240:{USER}");
    let mut data = allocate(Some(&format!("120:{USER}")));
    assert!(accepts_allocate(&data, &grant, 119));
    assert!(!accepts_allocate(&data, &grant, 120));
    assert!(!accepts_allocate(&data, "240:0123456789abcdee", 100));
    assert!(!accepts_allocate(&allocate(None), &grant, 100));
    data.extend_from_within(20..);
    data[3] = (data.len() - 20) as u8;
    assert_eq!(username(&data), Err(Malformed));
    assert!(!accepts_allocate(&data, &grant, 100));
}
