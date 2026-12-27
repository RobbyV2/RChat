//! ACKs can arrive between send returning and the caller starting to wait.
//! Recently delivered events can age out. Pending posts live in the sealed
//! log and must survive disconnects until a matching recipient acknowledges.
use super::{Error, Result};
use rchat_p2p_native::core::host::LinkId;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use tokio::sync::watch;

const MAX_RECENT: usize = 128;
// Leave space for handshakes, pings and receipts in the bounded link queue.
const PUSH_WINDOW: usize = 8;

struct Sent {
    room: String,
    id: String,
    links: Vec<LinkId>,
    stored: watch::Sender<bool>,
    route: Option<Route>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Route {
    pub via: String,
    pub channel: String,
}

impl Sent {
    fn new(room: &str, id: &str, links: Vec<LinkId>, route: Option<Route>) -> Self {
        Self {
            room: room.into(),
            id: id.into(),
            links,
            route,
            stored: watch::channel(false).0,
        }
    }
}

#[derive(Default)]
pub(super) struct Receipts(VecDeque<Sent>);

impl Receipts {
    pub fn sent(&mut self, room: &str, id: &str, links: Vec<LinkId>) {
        self.0.push_back(Sent::new(room, id, links, None));
        self.trim();
    }

    fn trim(&mut self) {
        if self.0.iter().filter(|s| s.route.is_none()).count() > MAX_RECENT
            && let Some(i) = self.0.iter().position(|s| s.route.is_none())
        {
            self.0.remove(i);
        }
    }

    pub fn pending(&self) -> impl Iterator<Item = (&str, &str, &Route)> {
        self.0
            .iter()
            .filter_map(|s| Some((s.room.as_str(), s.id.as_str(), s.route.as_ref()?)))
    }

    pub fn full(&self) -> bool {
        self.pending().count() >= MAX_RECENT
    }

    pub fn queue(&mut self, room: &str, id: &str, route: Route) {
        self.0.push_back(Sent::new(room, id, vec![], Some(route)));
    }

    pub fn for_link(&self, via: &str, link: LinkId) -> Vec<(String, String, String)> {
        self.0
            .iter()
            .filter_map(|event| {
                let route = event.route.as_ref()?;
                (route.via == via && !event.links.contains(&link))
                    .then(|| (event.room.clone(), event.id.clone(), route.channel.clone()))
            })
            .collect()
    }

    pub fn window(&self, link: LinkId) -> usize {
        let in_flight = self
            .0
            .iter()
            .filter(|event| event.route.is_some() && event.links.contains(&link))
            .count();
        PUSH_WINDOW.saturating_sub(in_flight)
    }

    pub fn pushed(&mut self, room: &str, id: &str, link: LinkId) {
        if let Some(event) = self
            .0
            .iter_mut()
            .find(|e| e.room == room && e.id == id && e.route.is_some())
        {
            event.links.push(link);
        }
    }

    pub fn restore_ack(&mut self, room: &str, id: &str) {
        self.0.retain(|event| event.room != room || event.id != id);
    }

    pub fn queued_ack(&self, link: LinkId, room: &str, id: &str) -> bool {
        self.0
            .iter()
            .any(|s| s.route.is_some() && s.room == room && s.id == id && s.links.contains(&link))
    }

    pub fn subscribe(&self, room: &str, id: &str) -> Result<watch::Receiver<bool>> {
        self.0
            .iter()
            .find(|event| event.room == room && event.id == id)
            .map(|event| event.stored.subscribe())
            .ok_or(Error::Peer)
    }

    pub fn accept<'a>(&mut self, link: LinkId, room: &str, ids: impl Iterator<Item = &'a str>) {
        for id in ids {
            if let Some(event) = self
                .0
                .iter_mut()
                .find(|event| event.room == room && event.id == id && event.links.contains(&link))
            {
                event.stored.send_replace(true);
                event.route = None;
                event.links.clear();
            }
        }
        self.trim();
    }

    pub fn close(&mut self, link: LinkId) {
        self.0.retain_mut(|event| {
            event.links.retain(|id| *id != link);
            event.route.is_some() || !event.links.is_empty() || *event.stored.borrow()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acknowledgements_are_bound_to_the_sent_room_event_and_recipient() {
        let mut receipts = Receipts::default();
        receipts.sent("room", "event", vec![LinkId(1), LinkId(2)]);
        let pending = receipts.subscribe("room", "event").unwrap();
        receipts.accept(LinkId(3), "room", ["event"].into_iter());
        receipts.accept(LinkId(1), "other", ["event"].into_iter());
        receipts.accept(LinkId(2), "room", ["other"].into_iter());
        receipts.close(LinkId(2));
        receipts.accept(LinkId(2), "room", ["event"].into_iter());
        assert!(!*pending.borrow());
        receipts.accept(LinkId(1), "room", ["other", "event"].into_iter());
        receipts.close(LinkId(1));
        assert!(*pending.borrow());
        assert!(*receipts.subscribe("room", "event").unwrap().borrow());
        for n in 0..MAX_RECENT {
            receipts.sent("room", &n.to_string(), vec![LinkId(4)]);
        }
        assert!(receipts.subscribe("room", "event").is_err());
        receipts.close(LinkId(4));
        assert!(receipts.0.is_empty());
    }

    #[test]
    fn queued_sends_survive_link_loss_and_wrong_recipients() {
        let mut receipts = Receipts::default();
        let route = Route {
            via: "alice".into(),
            channel: "news".into(),
        };
        receipts.queue("room", "id", route.clone());
        let ack = receipts.subscribe("room", "id").unwrap();
        let first = LinkId(10);
        let next = LinkId(20);
        assert!(receipts.for_link("other", first).is_empty());
        assert_eq!(receipts.for_link("alice", first).len(), 1);
        receipts.pushed("room", "id", first);
        assert!(receipts.for_link("alice", first).is_empty());
        receipts.close(first);
        assert!(!receipts.queued_ack(first, "room", "id"));
        assert_eq!(receipts.for_link("alice", next).len(), 1);
        receipts.pushed("room", "id", next);
        assert!(receipts.queued_ack(next, "room", "id"));
        assert!(!receipts.queued_ack(next, "other", "id"));
        receipts.accept(first, "room", ["id"].into_iter());
        assert!(!*ack.borrow());
        receipts.accept(next, "room", ["id"].into_iter());
        assert!(*ack.borrow());
        assert_eq!(receipts.pending().count(), 0);

        let mut restarted = Receipts::default();
        restarted.queue("room", "id", route.clone());
        restarted.queue("room", "id2", route);
        restarted.restore_ack("room", "id");
        assert_eq!(
            restarted.for_link("alice", next),
            [("room".into(), "id2".into(), "news".into())]
        );
    }

    #[test]
    fn recent_receipt_eviction_never_drops_an_unsent_post() {
        let mut receipts = Receipts::default();
        for n in 0..MAX_RECENT {
            let id = n.to_string();
            receipts.queue(
                "room",
                &id,
                Route {
                    via: "room".into(),
                    channel: "room".into(),
                },
            );
            receipts.sent("other", &id, vec![LinkId(10)]);
        }
        receipts.sent("other", "latest", vec![LinkId(10)]);
        assert!(receipts.full());
        assert!(receipts.subscribe("room", "0").is_ok());
        assert!(receipts.subscribe("other", "0").is_err());
    }
}
