//! Read-only forum frames use the evaluator's current display and history decisions.
//! Never return raw events, guest credentials, private votes or quoted messages.

use super::*;

const PAGE: usize = 20;

#[derive(Default)]
struct Activity {
    title: Option<String>,
    replies: usize,
    last: i64,
}

impl Replica {
    pub async fn forum(
        &self,
        eval: &EvalPool,
        frame: &str,
        ch: &str,
        post: Option<&str>,
        before: Option<&str>,
        now: i64,
    ) -> Result<Option<Value>, Local> {
        let Some((me, history)) = self.view.as_ref().and_then(|v| v.forum(frame, ch)) else {
            return Ok(None);
        };
        if !history {
            return Ok(post
                .is_none()
                .then(|| json!({"posts":[],"messages":[],"next_cursor":null})));
        }
        let edge = match (post, before) {
            (None, Some(cursor)) => {
                let Some((at, id)) = cursor.split_once('.') else {
                    return Ok(None);
                };
                let Ok(at) = at.parse::<i64>() else {
                    return Ok(None);
                };
                Some((at, id))
            }
            _ => None,
        };
        let ids: Vec<_> = self
            .events
            .iter()
            .filter_map(|(id, e)| {
                let c = &e.wire["c"];
                (e.live(now)
                    && e.wire["ev"]["t"] == "msg"
                    && c["ch"] == ch
                    && post.is_none_or(|root| root == id || c["thread"] == root))
                .then_some(id.as_str())
            })
            .collect();
        // A reply can be newer than every other opening. Rank only after collecting
        // the visible replies, in bounded batches, including replies on older roots.
        let mut roots = HashMap::<&str, Activity>::new();
        let mut messages = BTreeMap::new();
        let mut opening = None;
        for batch in ids.chunks(100) {
            let mine = eval
                .run(json!({"op":"history","room":self.room,"ik":me,"ids":batch}))
                .await?;
            let display = eval
                .run(json!({"op":"display","room":self.room,"ids":batch}))
                .await?;
            for (i, &id) in batch.iter().enumerate() {
                let shown = &display[i];
                if mine[i] != true || !shown.is_object() || !shown["hidden"].is_null() {
                    continue;
                }
                let e = &self.events[id];
                let thread = &e.wire["c"]["thread"];
                if let Some(root) = thread.as_str() {
                    let activity = roots.entry(root).or_default();
                    activity.replies += 1;
                    activity.last = activity.last.max(e.position.eff_ts);
                    if before.is_some_and(|cut| e.position.sort_key.as_str() >= cut) {
                        continue;
                    }
                } else {
                    let state = &shown["forum"]["post"];
                    if !thread.is_null() || !state["held"].is_null() {
                        continue;
                    }
                    let Some(title) = state["state"]["title"].as_str() else {
                        continue;
                    };
                    let activity = roots.entry(id).or_default();
                    activity.title = Some(title.to_owned());
                    activity.last = activity.last.max(e.position.eff_ts);
                }
                if post.is_none() {
                    continue;
                }
                let Some(mut message) = self.display_message(id, e, shown) else {
                    continue;
                };
                message["author"] = message["author"]["name"].take();
                if thread.is_null() {
                    opening = Some(message);
                } else {
                    messages.insert(e.position.sort_key.as_str(), message);
                    if messages.len() > PAGE + 1 {
                        messages.pop_first();
                    }
                }
            }
        }
        let mut posts = BTreeMap::new();
        for (id, activity) in roots {
            let Some(title) = activity.title else {
                continue;
            };
            let key = (activity.last, id);
            if edge.is_some_and(|end| key >= end) {
                continue;
            }
            let e = &self.events[id];
            let author = self.name_of(e.wire["ev"]["a"].as_str().unwrap_or_default());
            posts.insert(
                key,
                json!({"id":id, "title":clipped(&title,150), "author":author,
                "last_activity_at":activity.last / 1000, "reply_count":activity.replies,
                "expires_at":e.expires.map(|t|t/1000)}),
            );
            if posts.len() > PAGE + 1 {
                posts.pop_first();
            }
        }
        let mut rows = vec![];
        let mut next = None;
        if post.is_some() {
            let Some(root) = opening else { return Ok(None) };
            rows.push(root);
            if messages.len() > PAGE {
                messages.pop_first();
                next = messages.keys().next().map(|key| (*key).to_owned());
            }
            rows.extend(messages.into_values());
        } else if posts.len() > PAGE {
            posts.pop_first();
            next = posts.keys().next().map(|(at, id)| format!("{at}.{id}"));
        }
        Ok(Some(
            json!({"posts":posts.into_values().rev().collect::<Vec<_>>(),
            "messages":rows,"next_cursor":next}),
        ))
    }
}
