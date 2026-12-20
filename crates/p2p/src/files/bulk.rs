//! Bulk transport for one authenticated chat session. The host waits for
//! the requested session epoch, moves bytes and handles the I/O deadlines.
use crate::proto::{
    bytes::b64u,
    frames::{self, B1, B2, Cipher, DATA, FrameError, Reassembler, decode_frame, encode_frame},
    session::pipe_key,
};

const CONTROL: u8 = 0;
const BLOCK: u8 = 1;
const BLOCK_HEADER: usize = 1 + 32 + 4 + 4;
pub const CHUNK: usize = 15 * 1024;

enum State {
    Waiting,
    Sent(u8),
    Keys([u8; 32]),
    Open { tx: Cipher, rx: Cipher },
}

#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Ignore,
    Message(Vec<u8>),
    Block {
        hash: String,
        index: u32,
        offset: u32,
        bytes: Vec<u8>,
    },
    BadFrame,
    BadChunk,
    BadMessage,
    HandshakeFailed,
    Broken,
}

pub struct Link {
    pub service: super::service::Service,
    opener: bool,
    nonce: [u8; 16],
    state: State,
    control: Reassembler,
    bytes: u64,
}

impl Link {
    pub fn new(opener: bool, nonce: [u8; 16]) -> Self {
        Self {
            service: super::service::Service::default(),
            opener,
            nonce,
            state: State::Waiting,
            control: Reassembler::default(),
            bytes: 0,
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn start(&mut self, epoch: u8) -> Option<Vec<u8>> {
        if !self.opener || !matches!(self.state, State::Waiting) {
            return None;
        }
        let mut payload = [0u8; 17];
        payload[0] = epoch;
        payload[1..].copy_from_slice(&self.nonce);
        self.state = State::Sent(epoch);
        Some(encode_frame(B1, &payload))
    }

    /// An opening frame identifies the epoch to obtain from the session.
    pub fn handshake(&mut self, raw: &[u8]) -> Option<u8> {
        let (kind, payload) = decode_frame(raw).ok()?;
        let mut salt = [0u8; 32];
        let epoch = match (&self.state, kind) {
            (State::Waiting, B1) if !self.opener && payload.len() == 17 => {
                salt[..16].copy_from_slice(&payload[1..]);
                salt[16..].copy_from_slice(&self.nonce);
                payload[0]
            }
            (State::Sent(epoch), B2) if payload.len() == 16 => {
                salt[..16].copy_from_slice(&self.nonce);
                salt[16..].copy_from_slice(payload);
                *epoch
            }
            _ => return None,
        };
        self.state = State::Keys(salt);
        Some(epoch)
    }

    pub fn install(&mut self, send: &[u8], recv: &[u8]) -> Result<Option<Vec<u8>>, FrameError> {
        let State::Keys(salt) = &self.state else {
            return Err(FrameError::NoKeys);
        };
        if send.len() != 32 || recv.len() != 32 {
            return Err(FrameError::NoKeys);
        }
        self.state = State::Open {
            tx: Cipher::new(pipe_key(send, salt)),
            rx: Cipher::new(pipe_key(recv, salt)),
        };
        Ok((!self.opener).then(|| encode_frame(B2, &self.nonce)))
    }

    pub fn seal(&mut self, part: &[u8]) -> Result<Vec<u8>, FrameError> {
        if part.len() > frames::FRAME_MAX - frames::TAG_LEN {
            return Err(FrameError::TooLarge);
        }
        let State::Open { tx, .. } = &mut self.state else {
            return Err(FrameError::NoKeys);
        };
        let (counter, ct) = tx.seal(part)?;
        self.bytes += ct.len() as u64;
        Ok(encode_frame(DATA, &frames::data_payload(0, counter, &ct)))
    }

    pub fn message(&mut self, body: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        frames::bulk_chunks(body, CONTROL)?
            .into_iter()
            .map(|p| self.seal(&p))
            .collect()
    }

    pub fn block(
        &mut self,
        hash: &[u8],
        index: u32,
        offset: u32,
        bytes: &[u8],
    ) -> Result<Vec<u8>, FrameError> {
        if hash.len() != 32 || bytes.is_empty() || bytes.len() > CHUNK {
            return Err(FrameError::Length);
        }
        let mut part = Vec::with_capacity(BLOCK_HEADER + bytes.len());
        part.push(BLOCK);
        part.extend_from_slice(hash);
        part.extend(index.to_be_bytes());
        part.extend(offset.to_be_bytes());
        part.extend_from_slice(bytes);
        self.seal(&part)
    }

    pub fn receive(&mut self, raw: &[u8]) -> Incoming {
        use Incoming::*;
        let State::Open { rx, .. } = &mut self.state else {
            return HandshakeFailed;
        };
        let Ok((kind, payload)) = decode_frame(raw) else {
            return Broken;
        };
        if !frames::known_frame(kind) {
            return Ignore;
        }
        if kind != DATA {
            return BadFrame;
        }
        let Ok((_, counter, ct)) = frames::parse_data(payload) else {
            return BadFrame;
        };
        let first = rx.counter() == 0;
        let Ok(pt) = rx.open(counter, ct) else {
            // Different session epochs can cross in flight. Before the
            // first frame authenticates, close without blaming the peer.
            return if first { HandshakeFailed } else { Broken };
        };
        self.bytes += pt.len() as u64;
        match pt.split_first() {
            None => BadFrame,
            Some((&BLOCK, _)) if pt.len() <= BLOCK_HEADER => BadChunk,
            Some((&BLOCK, body)) => Block {
                hash: b64u(&body[..32]),
                index: u32::from_be_bytes(body[32..36].try_into().unwrap()),
                offset: u32::from_be_bytes(body[36..40].try_into().unwrap()),
                bytes: body[40..].to_vec(),
            },
            Some((&CONTROL, body)) => match self.control.push(body) {
                Ok(None) => Ignore,
                Ok(Some(whole)) => Message(whole),
                Err(_) => {
                    self.control = Reassembler::default();
                    BadMessage
                }
            },
            Some(_) => Ignore,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::bytes::from_b64u;
    use serde_json::Value;

    fn pair() -> (Link, Link) {
        let mut a = Link::new(true, [1; 16]);
        let mut b = Link::new(false, [2; 16]);
        let b1 = a.start(7).unwrap();
        assert_eq!(b.handshake(&b1), Some(7));
        let b2 = b.install(&[4; 32], &[3; 32]).unwrap().unwrap();
        assert_eq!(a.handshake(&b2), Some(7));
        assert_eq!(a.install(&[3; 32], &[4; 32]), Ok(None));
        (a, b)
    }

    #[test]
    fn recorded_browser_pipe_opens_and_delivers_both_kinds_in_order() {
        let v: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/blobs.json")).unwrap();
        let decode = |s: &Value| from_b64u(s.as_str().unwrap()).unwrap();
        let nonce = |i: usize| decode(&v["nonces"][i]).try_into().unwrap();
        let (k0, k1) = (decode(&v["keys"][0]), decode(&v["keys"][1]));
        let wire = |i: usize, j: usize| decode(&v["wire"][i][j]);
        let mut a = Link::new(true, nonce(0));
        let mut b = Link::new(false, nonce(1));
        let epoch = v["epoch"].as_u64().unwrap() as u8;
        assert_eq!(a.start(epoch).unwrap(), wire(0, 0));
        assert_eq!(b.handshake(&wire(0, 0)), Some(epoch));
        assert_eq!(b.install(&k1, &k0).unwrap().unwrap(), wire(1, 0));
        assert_eq!(a.handshake(&wire(1, 0)), Some(epoch));
        assert_eq!(a.install(&k0, &k1), Ok(None));
        let Incoming::Message(raw) = b.receive(&wire(0, 1)) else {
            panic!("missing message")
        };
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), v["query"]);
        assert_eq!(a.message(&raw).unwrap(), [wire(0, 1)]);
        let hash = v["query"]["h"].as_str().unwrap();
        let bytes = decode(&v["payload"]);
        assert_eq!(
            b.block(&from_b64u(hash).unwrap(), 257, 0, &bytes).unwrap(),
            wire(1, 1)
        );
        assert_eq!(
            a.receive(&wire(1, 1)),
            Incoming::Block {
                hash: hash.into(),
                index: 257,
                offset: 0,
                bytes
            }
        );
        let Incoming::Message(raw) = a.receive(&wire(1, 2)) else {
            panic!("missing reply")
        };
        assert_eq!(serde_json::from_slice::<Value>(&raw).unwrap(), v["reply"]);
        assert_eq!(b.message(&raw).unwrap(), [wire(1, 2)]);
    }

    #[test]
    fn full_control_parts_never_exceed_the_frame_maximum() {
        let (mut a, mut b) = pair();
        for n in [
            0,
            1,
            frames::CHUNK_DATA - 1,
            frames::CHUNK_DATA,
            frames::MESSAGE_MAX,
        ] {
            let body = vec![1; n];
            let frames = a.message(&body).unwrap();
            for frame in &frames[..frames.len() - 1] {
                assert_eq!(frame.len(), frames::WIRE_MAX);
                assert_eq!(b.receive(frame), Incoming::Ignore);
            }
            let last = frames.last().unwrap();
            assert!(last.len() <= frames::WIRE_MAX);
            assert_eq!(b.receive(last), Incoming::Message(body));
        }
        assert_eq!(
            a.message(&vec![1; frames::MESSAGE_MAX + 1]),
            Err(FrameError::MessageTooLarge)
        );
    }

    #[test]
    fn new_parts_are_skipped_and_bad_parts_do_not_poison_the_next_message() {
        let (mut a, mut b) = pair();
        for (data, result) in [
            (vec![], Incoming::BadFrame),
            (vec![9, 1, 2], Incoming::Ignore),
            (vec![BLOCK], Incoming::BadChunk),
            (vec![CONTROL, 1], Incoming::BadMessage),
        ] {
            assert_eq!(b.receive(&a.seal(&data).unwrap()), result);
        }
        let msg = &a.message(b"hello").unwrap()[0];
        assert_eq!(b.receive(msg), Incoming::Message(b"hello".to_vec()));
        assert_eq!(b.receive(msg), Incoming::Broken);
    }
}
