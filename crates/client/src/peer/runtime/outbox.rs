//! A queued event stays in receipt order. Dial only the chosen contact,
//! then recheck their authenticated device against the current room ACL.
use super::*;

impl Node {
    pub(super) async fn valid_route(&self, room: &Room, route: &Route) -> bool {
        let Some(card) = self.rooms.get(&route.via).and_then(|r| r.contact.as_ref()) else {
            return false;
        };
        let Some(ik) = card["ik"].as_str() else {
            return false;
        };
        for cert in card["certs"].as_array().into_iter().flatten() {
            if let Some(dk) = cert["dk"].as_str()
                && room.may_send(ik, dk, &route.channel).await
            {
                return true;
            }
        }
        false
    }

    pub(super) async fn retry(&mut self) {
        let mut routes = HashSet::new();
        for (room, id, route) in self.receipts.pending() {
            if !self.attachments && self.files.contains_key(&(room.into(), id.into())) {
                continue;
            }
            if !routes.contains(&route.via)
                && let Some(state) = self.rooms.get(room)
                && state.channel(&route.channel)
                && self.valid_route(state, route).await
                && state.outbound(&self.device, id).await.is_some()
            {
                routes.insert(route.via.clone());
            }
        }
        for via in routes {
            if let Some((&link, pipe)) =
                self.pipes.iter().find(|(_, p)| p.dm.as_ref() == Some(&via))
            {
                if pipe.intent.is_none() && self.flush(link, None).await.is_err() {
                    self.close(link);
                }
            } else if !self.retrying.contains(&via)
                && let Some(card) = self.rooms[&via].contact.as_ref()
            {
                self.dial(endpoints(card).collect(), Intent::Retry(via));
            }
        }
    }

    // A server push must follow acceptance of its grlink. Never disclose a
    // server ID to a contact whose access has since been removed.
    pub(super) async fn flush(&mut self, link: LinkId, server: Option<&str>) -> Result<()> {
        let pipe = self.pipes.get(&link).ok_or(Error::Peer)?;
        let Some(via) = pipe.dm.as_ref() else {
            return Ok(());
        };
        let remote = pipe.session.remote().ok_or(Error::Peer)?;
        let (ik, dk) = (remote.ik.clone(), remote.dk.clone());
        let mut offered = HashSet::new();
        let mut available = self.receipts.window(link);
        for (room, id, channel) in self.receipts.for_link(via, link) {
            if available == 0 {
                break;
            }
            if server.is_some_and(|s| s != room)
                || (!self.attachments && self.files.contains_key(&(room.clone(), id.clone())))
            {
                continue;
            }
            let state = self.rooms.get(&room).ok_or(Error::Peer)?;
            if !state.channel(&channel) || !state.may_share(&ik, &dk, &channel, &id).await {
                continue;
            }
            let Some(wire) = state.outbound(&self.device, &id).await else {
                continue;
            };
            let direct = state.contact.is_some();
            if !direct && server.is_none() {
                offered.insert(room);
                continue;
            }
            self.write(
                link,
                json!({"t":if direct{"push"}else{"spush"},"room":room,"ev":wire}),
            )?;
            self.receipts.pushed(&room, &id, link);
            available -= 1;
        }
        let rooms: Vec<_> = offered.into_iter().collect();
        for group in rooms.chunks(64) {
            self.write(link, json!({"t":"grlink","rooms":group}))?;
        }
        Ok(())
    }

    pub(super) async fn acknowledge(
        &mut self,
        link: LinkId,
        room: &str,
        ids: &Value,
    ) -> Result<()> {
        let mut more = false;
        for id in strings(ids) {
            if self.receipts.queued_ack(link, room, id) {
                self.save(json!({"room":room,"stored":id})).await?;
                more = true;
            }
            self.receipts.accept(link, room, std::iter::once(id));
        }
        if more {
            let server = (self.pipes[&link].dm.as_deref() != Some(room)).then_some(room);
            self.flush(link, server).await?;
        }
        Ok(())
    }
}
