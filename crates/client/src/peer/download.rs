//! Receive one rcp1b stream. The session establishes who may provide data,
//! the signed event pins its length and root, and the verified metadata
//! authorizes each block. No unverified bytes leave this task.
use super::*;
use rchat_crypto::hash::sha256;
use rchat_p2p_native::{
    core::{
        files::{
            blocks, bulk,
            metadata::{Answer, Metadata},
        },
        host::{LinkId, Links},
        proto::{
            application::Format,
            hashing::{HASH_PAGE, block_count},
            rng::{Rng, SystemRng},
        },
    },
    peerjs::Peer,
    session::Session,
};
use tokio::time::Instant;
use zeroize::Zeroizing;

pub(super) const LIMIT: usize = 32 * 1024 * 1024;
type AnswerFile = Reply<(String, Secret<Vec<u8>>)>;

pub(super) struct Offer {
    pub session: LinkId,
    pub room: String,
    pub id: String,
    pub via: String,
    pub index: usize,
    pub name: String,
    pub root: String,
    pub size: u64,
}

pub(super) struct Fetch {
    pub offer: Offer,
    answer: AnswerFile,
}

impl Offer {
    pub fn with_reply(self, answer: AnswerFile) -> Fetch {
        Fetch {
            offer: self,
            answer,
        }
    }
}

struct Body {
    root: String,
    size: u64,
    hashes: Vec<u8>,
    index: u32,
    offset: usize,
    bytes: Zeroizing<Vec<u8>>,
}

impl Body {
    fn append(&mut self, hash: &str, index: u32, offset: u32, bytes: &[u8]) -> Result<bool> {
        let length = blocks::length(self.size, index).ok_or(Error::Attachment)? as usize;
        if self.root != hash
            || self.index != index
            || self.offset != offset as usize
            || bytes.is_empty()
            || bytes.len() > bulk::CHUNK
            || self.offset + bytes.len() > length
        {
            return Err(Error::Attachment);
        }
        self.bytes.extend_from_slice(bytes);
        self.offset += bytes.len();
        if self.offset == length {
            let digest = sha256(&self.bytes[self.bytes.len() - length..]);
            let from = index as usize * 32;
            if self.hashes.get(from..from + 32) != Some(&digest[..]) {
                return Err(Error::Attachment);
            }
            self.index += 1;
            self.offset = 0;
        }
        Ok(self.bytes.len() as u64 == self.size)
    }
}

pub(super) struct Download {
    pub fetch: Fetch,
    pub expires: Instant,
    pipe: bulk::Link,
    format: Format,
    link: LinkId,
    open: bool,
    metadata: Option<Metadata>,
    body: Body,
}

impl Download {
    pub fn start(fetch: Fetch, session: &Session<Peer>, peer: &Peer, link: LinkId) -> Result<Self> {
        let offer = &fetch.offer;
        if offer.size > LIMIT as u64 || fetch.answer.is_closed() {
            return Err(Error::Attachment);
        }
        let meta = Metadata::new(&offer.root, offer.size, HASH_PAGE).ok_or(Error::Attachment)?;
        let mut pipe = bulk::Link::new(true, SystemRng.bytes());
        let start = pipe
            .start(session.epoch().ok_or(Error::Peer)?)
            .ok_or(Error::Peer)?;
        peer.send(link, start).map_err(|_| Error::Transport)?;
        Ok(Self {
            expires: Instant::now() + Duration::from_secs(60),
            link,
            pipe,
            format: session.format(),
            open: false,
            metadata: Some(meta),
            body: Body {
                root: offer.root.clone(),
                size: offer.size,
                hashes: vec![],
                index: 0,
                offset: 0,
                bytes: Zeroizing::new(vec![]),
            },
            fetch,
        })
    }

    pub fn cancelled(&self) -> bool {
        self.fetch.answer.is_closed()
    }

    fn request(&mut self, peer: &Peer) -> Result<()> {
        let msg = if let Some(meta) = &self.metadata {
            json!({"t":"blob_meta","h":self.body.root,"from":meta.offset(),"rid":1})
        } else {
            json!({"t":"blob_get","h":self.body.root,"block":self.body.index})
        };
        let bytes = self.format.encode(&msg).map_err(|_| Error::Encode)?;
        for frame in self.pipe.message(&bytes).map_err(|_| Error::Attachment)? {
            peer.send(self.link, frame).map_err(|_| Error::Transport)?;
        }
        Ok(())
    }

    pub fn receive(&mut self, session: &Session<Peer>, peer: &Peer, raw: &[u8]) -> Result<bool> {
        if self.cancelled() || self.expires <= Instant::now() {
            return Err(Error::Transport);
        }
        if !self.open {
            let (send, recv) = self
                .pipe
                .handshake(raw)
                .and_then(|e| session.bulk_keys(e))
                .ok_or(Error::Peer)?;
            let (send, recv) = (Zeroizing::new(send), Zeroizing::new(recv));
            self.pipe
                .install(&send[..], &recv[..])
                .map_err(|_| Error::Peer)?;
            self.open = true;
            self.request(peer)?;
            return Ok(false);
        }
        match self.pipe.receive(raw) {
            bulk::Incoming::Ignore => (),
            bulk::Incoming::Message(bytes) => {
                let Some(msg) = self.format.decode(&bytes).map_err(|_| Error::Attachment)? else {
                    return Ok(false);
                };
                match msg["t"].as_str() {
                    Some("blob_no") => return Err(Error::Attachment),
                    Some("blob_meta_ok") if msg["rid"] == 1 => {
                        let meta = self.metadata.as_mut().ok_or(Error::Attachment)?;
                        match meta.receive(&msg) {
                            Answer::More => (),
                            Answer::Complete => {
                                self.body.hashes = self
                                    .metadata
                                    .take()
                                    .and_then(Metadata::verified)
                                    .ok_or(Error::Attachment)?;
                            }
                            _ => return Err(Error::Attachment),
                        }
                        self.request(peer)?;
                    }
                    _ => (),
                }
            }
            bulk::Incoming::Block {
                hash,
                index,
                offset,
                bytes,
            } if self.metadata.is_none() => {
                if self.body.append(&hash, index, offset, &bytes)? {
                    return Ok(true);
                }
                if self.body.offset == 0 {
                    self.request(peer)?;
                }
            }
            _ => return Err(Error::Attachment),
        }
        Ok(false)
    }

    pub fn finish(mut self, result: Result<()>) {
        let data = result.and_then(|()| {
            if self.body.bytes.len() as u64 != self.body.size
                || self.body.offset != 0
                || u64::from(self.body.index) != block_count(self.body.size)
            {
                return Err(Error::Attachment);
            }
            Ok((
                self.fetch.offer.name,
                Secret::new(std::mem::take(&mut *self.body.bytes)),
            ))
        });
        let _ = self.fetch.answer.send(data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> Body {
        Body {
            root: "signed".into(),
            size: 5,
            hashes: sha256(b"hello").to_vec(),
            index: 0,
            offset: 0,
            bytes: Zeroizing::new(vec![]),
        }
    }

    #[test]
    fn downloaded_parts_must_match_the_signed_file_in_order() {
        let mut b = body();
        assert!(!b.append("signed", 0, 0, b"he").unwrap());
        assert!(b.append("signed", 0, 2, b"llo").unwrap());
        assert_eq!(b.bytes.as_slice(), b"hello");
        assert!(b.append("signed", 0, 0, b"hello").is_err());
        assert!(body().append("other", 0, 0, b"hello").is_err());
        assert!(body().append("signed", 1, 0, b"hello").is_err());
        assert!(body().append("signed", 0, 2, b"llo").is_err());
        assert!(body().append("signed", 0, 0, b"heLlo").is_err());
        assert!(body().append("signed", 0, 0, b"hello!").is_err());
    }
}
