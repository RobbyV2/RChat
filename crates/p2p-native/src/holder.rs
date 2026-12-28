//! Serve a file from encrypted native blocks. A previously granted request is
//! not proof of current access. The caller resolves each hash against current
//! room membership and live messages, including when a stalled channel drains.
use crate::{IdentityStorage, Manifest, session::Session};
use rchat_p2p::{
    files::{
        bulk::{self, Incoming},
        service::Admission,
    },
    host::{LinkId, Links, Local},
    proto::{
        application::Format,
        bytes::bytes_of,
        frames::{self, FrameError},
        hashing::{HASH_PAGE, block_count},
        limits,
        rng::{Rng, SystemRng},
    },
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;
use zeroize::Zeroizing;

const CREDIT: u32 = 2;
const HAS_MAX: usize = 64;

struct Sending {
    root: String,
    hash: [u8; 32],
    block: u32,
    bytes: Vec<u8>,
    sent: usize,
}

pub struct Holder<T: Links> {
    links: T,
    session: LinkId,
    link: LinkId,
    bulk: bulk::Link,
    format: Format,
    open: bool,
    expires: Instant,
    limits: limits::Local,
    sending: Option<Sending>,
}

fn failure(e: FrameError) -> Local {
    Local::new(e.text())
}

impl<T: Links> Holder<T> {
    pub(crate) fn new(
        links: T,
        session: LinkId,
        link: LinkId,
        limits: limits::Local,
        format: Format,
    ) -> Self {
        Self {
            links,
            session,
            link,
            bulk: bulk::Link::new(false, SystemRng.bytes()),
            format,
            open: false,
            expires: Instant::now() + Duration::from_millis(limits.whole("bulk.openMs")),
            limits,
            sending: None,
        }
    }

    pub fn link(&self) -> LinkId {
        self.link
    }

    pub fn expires(&self) -> Instant {
        self.expires
    }

    fn check(&self, session: &Session<T>) -> Result<(), Local> {
        if !session.ready(self.session)
            || self.expires <= Instant::now()
            || self.bulk.bytes() >= self.limits.whole("bulk.pipeBytes")
        {
            return Err(Local::new("expired bulk pipe"));
        }
        Ok(())
    }

    fn send(&mut self, msg: Value) -> Result<(), Local> {
        let bytes = self.format.encode(&msg).map_err(failure)?;
        for frame in self.bulk.message(&bytes).map_err(failure)? {
            self.links.send(self.link, frame)?;
        }
        Ok(())
    }

    /// Process a frame in arrival order. Drop the holder on error or expiry.
    pub async fn receive<'a>(
        &mut self,
        session: &Session<T>,
        raw: &[u8],
        storage: &IdentityStorage,
        allowed: impl Fn(&str) -> Option<&'a Manifest>,
    ) -> Result<(), Local> {
        self.check(session)?;
        if !self.open {
            let (send, recv) = self
                .bulk
                .handshake(raw)
                .and_then(|epoch| session.bulk_keys(epoch))
                .ok_or_else(|| Local::new("invalid bulk handshake"))?;
            let (send, recv) = (Zeroizing::new(send), Zeroizing::new(recv));
            let reply = self
                .bulk
                .install(&send[..], &recv[..])
                .map_err(failure)?
                .ok_or_else(|| Local::new("bulk response missing"))?;
            self.links.send(self.link, reply)?;
            self.open = true;
            self.expires = Instant::now() + Duration::from_millis(self.limits.whole("bulk.pipeMs"));
            return Ok(());
        }
        let msg = match self.bulk.receive(raw) {
            Incoming::Ignore => return Ok(()),
            Incoming::Message(bytes) => match self.format.decode(&bytes).map_err(failure)? {
                Some(msg) => msg,
                None => return Ok(()),
            },
            _ => return Err(Local::new("invalid holder frame")),
        };
        let permission = |root: &str| allowed(root).filter(|file| file.root() == root);
        let h = msg["h"].as_str().filter(|h| bytes_of::<32>(h).is_some());
        let rid = msg["rid"]
            .as_u64()
            .filter(|&n| n > 0 && n <= frames::COUNTER_MAX);
        let index = |v: &Value| u32::try_from(v.as_u64()?).ok();
        let malformed = || Local::new("invalid file request");
        match msg["t"].as_str() {
            Some("blob_has") => {
                let rid = rid.ok_or_else(malformed)?;
                let list = msg["hs"]
                    .as_array()
                    .filter(|hs| hs.len() <= HAS_MAX)
                    .ok_or_else(malformed)?;
                let mut have = vec![];
                let mut metas = vec![];
                let mut left = HASH_PAGE;
                for value in list {
                    let root = value
                        .as_str()
                        .filter(|h| bytes_of::<32>(h).is_some())
                        .ok_or_else(malformed)?;
                    if have.contains(&root) {
                        continue;
                    }
                    let Some(file) = permission(root) else {
                        continue;
                    };
                    have.push(root);
                    let n = block_count(file.size()) as usize;
                    if n > 0
                        && n <= left
                        && n <= self.limits.whole("bulk.smallMeta") as usize
                        && let Some(page) = file.page(0, n)
                    {
                        left -= n;
                        metas.push(json!({"h":root,"size":file.size(),"blocks":page["blocks"]}));
                    }
                }
                self.send(
                    json!({"t":"blob_has_ok","rid":rid,"have":have,"metas":metas,"credit":CREDIT}),
                )?;
            }
            Some("blob_meta") => {
                let rid = rid.ok_or_else(malformed)?;
                let h = h.ok_or_else(malformed)?;
                let from = index(&msg["from"]).ok_or_else(malformed)?;
                if let Some(file) = permission(h)
                    && let Some(page) = file.page(from, HASH_PAGE)
                {
                    self.send(
                        json!({"t":"blob_meta_ok","rid":rid,"h":h,"size":file.size(),"from":from,
                        "blocks":page["blocks"],"more":page["more"],"credit":CREDIT}),
                    )?;
                } else {
                    self.send(json!({"t":"blob_no","rid":rid,"h":h,"why":"missing"}))?;
                }
            }
            Some("blob_get" | "blob_cancel") => {
                let h = h.ok_or_else(malformed)?;
                let block = index(&msg["block"]).ok_or_else(malformed)?;
                if msg["t"] == "blob_cancel" {
                    if self.bulk.service.cancel(h, block) && !self.bulk.service.active() {
                        self.sending = None;
                    }
                } else if self.bulk.service.request(h, block, CREDIT) == Admission::Busy {
                    self.send(json!({"t":"blob_no","h":h,"block":block,"why":"busy"}))?;
                }
            }
            _ => (),
        }
        self.pump(session, storage, allowed).await
    }

    /// Resume on LinkInput::Drained. Queue at most one chunk past the low mark.
    pub async fn pump<'a>(
        &mut self,
        session: &Session<T>,
        storage: &IdentityStorage,
        allowed: impl Fn(&str) -> Option<&'a Manifest>,
    ) -> Result<(), Local> {
        self.check(session)?;
        while self.links.buffered(self.link) <= self.limits.whole("transport.lowMark") as usize {
            if self.sending.is_none() {
                let Some((h, block)) = self.bulk.service.begin() else {
                    break;
                };
                let root = h.to_owned();
                let bytes = if let Some(file) = allowed(&root)
                    .filter(|f| f.root() == root && u64::from(block) < block_count(f.size()))
                {
                    storage.read_block(file, block).await?
                } else {
                    None
                };
                let Some(bytes) = bytes else {
                    self.bulk.service.release();
                    self.send(json!({"t":"blob_no","h":root,"block":block,"why":"missing"}))?;
                    continue;
                };
                let hash = bytes_of(&root).ok_or_else(|| Local::new("invalid file root"))?;
                self.sending = Some(Sending {
                    root,
                    hash,
                    block,
                    bytes,
                    sent: 0,
                });
            }
            self.check(session)?;
            let next = self.sending.as_mut().expect("active block");
            if !allowed(&next.root).is_some_and(|file| file.root() == next.root) {
                let denied =
                    json!({"t":"blob_no","h":next.root,"block":next.block,"why":"missing"});
                self.sending = None;
                self.bulk.service.release();
                self.send(denied)?;
                continue;
            }
            let end = (next.sent + bulk::CHUNK).min(next.bytes.len());
            let frame = self
                .bulk
                .block(
                    &next.hash,
                    next.block,
                    next.sent as u32,
                    &next.bytes[next.sent..end],
                )
                .map_err(failure)?;
            self.links.send(self.link, frame)?;
            next.sent = end;
            if end == next.bytes.len() {
                self.bulk.service.release();
                self.sending = None;
            }
        }
        Ok(())
    }
}

impl<T: Links> Drop for Holder<T> {
    fn drop(&mut self) {
        self.links.close(self.link)
    }
}
