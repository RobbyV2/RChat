//! A thread ping counts only while its source, target and root all still show.
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Deserialize)]
pub struct Message {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub target: Option<String>,
    pub thread: Option<String>,
    #[serde(default)]
    pub purged: bool,
    #[serde(default)]
    pub redacted: bool,
}
impl Message {
    fn present(&self) -> bool {
        !self.redacted && !self.purged
    }
}

type Ping = (String, String);
pub fn candidates(pings: &[Ping], rows: &[Message]) -> Vec<(String, String, String)> {
    let by_id: HashMap<_, _> = rows.iter().map(|m| (&m.id, m)).collect();
    pings
        .iter()
        .filter_map(|(id, root)| {
            let event = by_id.get(id)?;
            let message = if event.kind == "react" {
                by_id.get(event.target.as_ref()?)?
            } else {
                event
            };
            if !event.present()
                || !message.present()
                || message.kind != "msg"
                || !by_id.contains_key(root)
            {
                return None;
            }
            if message.thread.as_deref() != Some(root) {
                return None;
            }
            Some((id.clone(), message.id.clone(), root.clone()))
        })
        .collect()
}

pub fn live(rows: Vec<(String, String, String)>, shown: &HashSet<String>) -> Vec<String> {
    rows.into_iter()
        .filter_map(|(id, msg, root)| {
            (shown.contains(&id) && shown.contains(&msg) && shown.contains(&root)).then_some(id)
        })
        .collect()
}

pub fn dead(
    mut counts: BTreeMap<String, u64>,
    pings: Vec<Ping>,
    live: &HashSet<String>,
) -> BTreeMap<String, u64> {
    for (id, thread) in pings {
        if live.contains(&id)
            && let Some(n) = counts.get_mut(&thread)
        {
            *n = n.saturating_sub(1)
        }
    }
    counts.retain(|_, n| *n > 0);
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_hidden_reaction_target_clears_only_its_own_thread_ping() {
        let visible = HashSet::from(["root".to_owned(), "react".to_owned()]);
        let ids = live(
            vec![("react".into(), "msg".into(), "root".into())],
            &visible,
        );
        assert!(ids.is_empty());
        assert_eq!(
            dead(
                BTreeMap::from([("root".into(), 2)]),
                vec![("other".into(), "root".into())],
                &HashSet::from(["other".into()])
            ),
            BTreeMap::from([("root".into(), 1)])
        );
    }
}
