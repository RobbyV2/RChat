//! The account summary counts conversations. Message ids are instance-wide,
//! so only the count endpoint can tell us how many posts a conversation has.
use super::{
    App, Change, Place,
    model::{Pane, Target},
};
use rchat_client::{Client, api};
use std::{collections::BTreeMap, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    time::{Instant, MissedTickBehavior},
};

pub(super) fn scope(place: Place) -> Option<String> {
    match place {
        Place::Channel(id) => Some(format!("c{id}")),
        Place::Dm(id) => Some(format!("d{id}")),
        Place::Thread(_) => None,
    }
}

#[derive(Clone, PartialEq, Eq)]
struct Mark {
    server: Option<String>,
    after: i64,
    latest: i64,
    count: Option<(i64, bool, Instant)>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Badges {
    marks: BTreeMap<String, Mark>,
    more: bool,
}

impl Badges {
    pub(super) fn summary(list: api::Unreads, previous: &Self) -> Self {
        let mut marks = BTreeMap::new();
        for item in list.items {
            // Ping-only scopes (including threads) are not unread messages.
            if item.last_read < 0 || item.latest <= item.last_read {
                continue;
            }
            let server = item.server.flatten();
            let prefix = if server.is_some() { 'c' } else { 'd' };
            let Some(id) = item.scope.strip_prefix(prefix) else {
                continue;
            };
            if id.starts_with('0')
                || !id.bytes().all(|c| c.is_ascii_digit())
                || id.parse::<i64>().is_err()
            {
                continue;
            }
            let count = previous
                .marks
                .get(&item.scope)
                .filter(|m| {
                    m.server == server && m.after == item.last_read && m.latest == item.latest
                })
                .and_then(|m| m.count);
            marks.insert(
                item.scope,
                Mark {
                    server,
                    after: item.last_read,
                    latest: item.latest,
                    count,
                },
            );
        }
        Self {
            marks,
            more: list.more,
        }
    }

    pub(super) fn server(&self, key: Option<&str>) -> Option<String> {
        let n = self
            .marks
            .values()
            .filter(|mark| mark.server.as_deref() == key)
            .count();
        (n > 0).then(|| format!("{n}{}", if self.more { "+" } else { "" }))
    }

    pub(super) fn conversation(&self, target: &Target) -> Option<String> {
        let mark = self.marks.get(&scope(target.place)?)?;
        if mark.server != target.server {
            return None;
        }
        Some(match mark.count {
            Some((n, more, _)) => format!("{n}{}", if more { "+" } else { "" }),
            None => "1+".into(),
        })
    }

    fn next(&self, visible: &[String]) -> Option<(String, i64)> {
        visible.iter().find_map(|key| {
            let mark = self.marks.get(key)?;
            // A post in the middle can expire without moving either end.
            mark.count
                .is_none_or(|(_, _, checked)| checked.elapsed() >= Duration::from_secs(60))
                .then(|| (key.clone(), mark.after))
        })
    }

    pub(super) fn counted(&mut self, key: &str, count: api::UnreadCount) {
        if count.count <= 0 {
            self.marks.remove(key);
        } else if let Some(mark) = self.marks.get_mut(key) {
            mark.count = Some((count.count, count.more, Instant::now()));
        }
    }
}

impl App {
    pub(super) fn visible_scopes(&self) -> Vec<String> {
        let mut scopes = Vec::new();
        if !self.tiny {
            if let Some(active) = &self.active {
                scopes.extend(scope(active.place));
            }
            // Prioritize a highlighted conversation, even when scrolling fast.
            if self.focus == Pane::Channels
                && let Some(target) = self.channels.get(self.channel)
            {
                scopes.extend(scope(target.place));
            }
            for (_, pane, index) in &self.hits {
                if *pane == Pane::Channels {
                    scopes.extend(scope(self.channels[*index].place));
                }
            }
        }
        scopes
    }
}

/// A single account-local reader. Coalesce event bursts, refresh even servers
/// outside the current subscription periodically, and only spend a count
/// request on a visible conversation. No request ever advances a read cursor.
pub(super) async fn follow(
    client: Client,
    visible: watch::Receiver<Vec<String>>,
    mut dirty: mpsc::Receiver<()>,
    changes: mpsc::Sender<Change>,
) {
    let mut badges = Badges::default();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut checked = None;
    loop {
        tick.tick().await;
        let age = checked.map_or(Duration::MAX, |at: Instant| at.elapsed());
        let api = client.api();
        if age >= Duration::from_secs(4)
            && (dirty.try_recv().is_ok() || age >= Duration::from_secs(45))
        {
            let result = api.unreads(&api::UnreadsParams::default()).send().await;
            checked = Some(Instant::now());
            let next = match result {
                Ok(list) => Badges::summary(list.value, &badges),
                Err(_) => {
                    // Do not keep showing counts if access has changed.
                    badges = Badges::default();
                    if changes.send(Change::Badges(badges.clone())).await.is_err() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(15)).await;
                    continue;
                }
            };
            if badges == next {
                continue;
            }
            badges = next;
        } else {
            let Some((key, after)) = badges.next(&visible.borrow()) else {
                continue;
            };
            let params = api::UnreadCountParams { after: Some(after) };
            match api.unread_count(&key, &params).send().await {
                Ok(answer) => badges.counted(&key, answer.value),
                Err(_) => {
                    // A refusal for one place must not block the others.
                    badges.marks.remove(&key);
                }
            }
        }
        if changes.send(Change::Badges(badges.clone())).await.is_err() {
            return;
        }
    }
}
