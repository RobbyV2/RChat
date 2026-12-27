//! A bulk link cannot identify a room. Authorize each offered root against
//! the authenticated recipient and currently readable, live messages.
use super::*;
use crate::peer::download::Offer;

pub(super) fn manifest(att: &Value, hashes: &str) -> Result<Manifest> {
    Manifest::new(
        att["h"].as_str().ok_or(Error::Storage)?,
        att["size"].as_u64().ok_or(Error::Storage)?,
        from_b64u(hashes).ok_or(Error::Storage)?,
    )
    .map_err(|_| Error::Storage)
}

pub(super) async fn allowed_files<'a>(
    files: &'a HashMap<(String, String), Manifest>,
    rooms: &BTreeMap<String, Room>,
    device: &Device,
    pipe: &Pipe,
) -> HashMap<&'a str, &'a Manifest> {
    let mut allowed = HashMap::new();
    let Some(remote) = pipe.session.remote() else {
        return allowed;
    };
    for ((room, id), file) in files {
        let Some(state) = rooms.get(room).filter(|r| r.active()) else {
            continue;
        };
        if state.contact.is_some() {
            if pipe.dm.as_ref() != Some(room)
                || !state.has_file(id, file.root())
                || !state.may_send(&remote.ik, &remote.dk, room).await
            {
                continue;
            }
        } else {
            if !state.member(&remote.ik, &remote.dk) {
                continue;
            }
            let Ok(Some(post)) = state.post(device, id, true).await else {
                continue;
            };
            let Some(channel) = post.raw["c"]["ch"].as_str() else {
                continue;
            };
            if post.raw["c"]["att"][0]["h"] != file.root()
                || !state.may_share(&remote.ik, &remote.dk, channel, id).await
            {
                continue;
            }
        }
        allowed.insert(file.root(), file);
    }
    allowed
}

impl Node {
    pub(super) async fn fetch(
        &self,
        room: &str,
        id: &str,
        index: usize,
        via: &str,
    ) -> Result<(String, Offer)> {
        if !self.attachments {
            return Err(Error::Attachment);
        }
        let (&session, pipe) = self
            .pipes
            .iter()
            .find(|(_, p)| p.intent.is_none() && p.dm.as_deref() == Some(via))
            .ok_or(Error::Transport)?;
        let remote = pipe.session.remote().ok_or(Error::Peer)?;
        let state = self
            .rooms
            .get(room)
            .filter(|r| r.active())
            .ok_or(Error::Peer)?;
        let post = state
            .post(&self.device, id, false)
            .await?
            .ok_or(Error::Attachment)?;
        let channel = post.raw["c"]["ch"].as_str().unwrap_or(room);
        if !state.may_share(&remote.ik, &remote.dk, channel, id).await {
            return Err(Error::Peer);
        }
        let att = &post.raw["c"]["att"][index];
        let size = att["size"].as_u64().ok_or(Error::Attachment)?;
        if size > download::LIMIT as u64 {
            return Err(Error::TooLarge);
        }
        let name = att["name"].as_str().ok_or(Error::Attachment)?.to_owned();
        let root = att["h"].as_str().ok_or(Error::Attachment)?.to_owned();
        Ok((
            pipe.source.clone(),
            Offer {
                session,
                room: room.into(),
                id: id.into(),
                via: via.into(),
                index,
                name,
                root,
                size,
            },
        ))
    }

    pub(super) async fn download_input(&mut self, link: LinkId, frames: Vec<Vec<u8>>) {
        let Some(mut transfer) = self.downloads.remove(&link) else {
            return;
        };
        let Some(pipe) = self.pipes.get(&transfer.fetch.offer.session) else {
            self.peer.close(link);
            return;
        };
        for frame in frames {
            let result = transfer.receive(&pipe.session, &self.peer, &frame);
            let result = match result {
                Ok(false) => continue,
                Err(error) => Err(error),
                Ok(true) => {
                    // Access may have changed while the file was in flight.
                    let offer = &transfer.fetch.offer;
                    self.fetch(&offer.room, &offer.id, offer.index, &offer.via)
                        .await
                        .and_then(|(_, current)| {
                            if current.root == offer.root && current.size == offer.size {
                                Ok(())
                            } else {
                                Err(Error::Attachment)
                            }
                        })
                }
            };
            transfer.finish(result);
            self.peer.close(link);
            return;
        }
        self.downloads.insert(link, transfer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p_native::core::proto::hashing::blob_root_of;

    #[test]
    fn restored_hashes_are_bound_to_the_signed_file() {
        let flat = [1; 32];
        let att = json!({"h":blob_root_of(42, &flat), "size":42});
        let file = manifest(&att, &b64u(&flat)).unwrap();
        assert_eq!(file.hashes(), flat);
        assert!(manifest(&att, &b64u(&[2; 32])).is_err());
        assert!(manifest(&json!({"h":file.root(),"size":43}), &b64u(&flat)).is_err());
    }
}
