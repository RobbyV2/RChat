//! Producers queue a job for each automation an event fires, on the transaction of the change
//! itself, so no event is lost and each job carries what its trigger promises.

use rchat_automation::model::{Ref, Scope};
use serde::Serialize;
use serde_json::Value;
use sqlx::{AnyConnection, Row};

use super::exec::{Detail, Outcome, Skip, record};
use super::queue::{self, Cause, Kind, NewJob};
use crate::db::db_now;
use crate::state::AppState;

/// Where a channel event happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Spot {
    pub channel: i64,
    pub category: Option<i64>,
}

/// One event of a server.
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    /// The trigger it fires (`message_sent`, `member_joined`, ...).
    #[serde(rename = "event")]
    pub kind: &'static str,
    /// Names this event among the events of its kind; with the kind, the key of its effects.
    #[serde(serialize_with = "keyed", rename = "key")]
    pub key: (&'static str, String),
    #[serde(skip_serializing_if = "Option::is_none", flatten)]
    pub spot: Option<Spot>,
    /// The member it is about, if one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// What the trigger promises its conditions and actions.
    pub data: Value,
}

fn keyed<S: serde::Serializer>(k: &(&'static str, String), s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&format!("{}:{}", k.0, k.1))
}

impl Event {
    pub fn new(kind: &'static str, key: impl Into<String>) -> Event {
        Event {
            kind,
            key: (kind, key.into()),
            spot: None,
            member: None,
            data: Value::Object(Default::default()),
        }
    }

    pub fn at(self, spot: Spot) -> Event {
        Event {
            spot: Some(spot),
            ..self
        }
    }

    pub fn about(self, member: impl Into<String>) -> Event {
        Event {
            member: Some(member.into()),
            ..self
        }
    }

    pub fn with(self, data: Value) -> Event {
        Event { data, ..self }
    }

    /// The event's key: its kind and its own key.
    pub fn key(&self) -> String {
        format!("{}:{}", self.key.0, self.key.1)
    }
}

/// Whether a trigger's channel scope takes an event at `spot`. A trigger with a scope takes no
/// event outside a channel.
fn within(scope: Option<&Scope>, spot: Option<Spot>) -> bool {
    let hit = |refs: &[Ref], spot: Spot| {
        refs.iter().any(|r| match r {
            Ref::Channel(id) => *id == spot.channel,
            Ref::Category(id) => spot.category.is_some_and(|c| *id == c),
        })
    };
    match (scope, spot) {
        (None, _) | (Some(Scope::All), _) => true,
        (Some(Scope::Only(_) | Scope::Except(_)), None) => false,
        (Some(Scope::Only(refs)), Some(spot)) => hit(refs, spot),
        (Some(Scope::Except(refs)), Some(spot)) => !hit(refs, spot),
    }
}

/// What an event came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Produced {
    /// The automations a job was queued for, in id order.
    pub queued: Vec<i64>,
    /// The automations past `AUTOMATION_JOBS_PER_EVENT`, each with a skipped run.
    pub capped: Vec<i64>,
    /// The automations whose job didn't fit under `AUTOMATION_JOBS_PER_SERVER`, each with a
    /// skipped run.
    pub dropped: Vec<i64>,
}

/// Queues, on the change's transaction, a job for each automation of `server` that `ev` fires:
/// switched on, `ok` and valid, not a guard (guards run in the send and join paths), its trigger
/// and channel scope matching, not in the cause chain, and running under Pause all only when
/// locked. Past `AUTOMATION_JOBS_PER_EVENT` the rest, in id order, are recorded as skipped; past
/// `AUTOMATION_JOBS_PER_SERVER` queued event jobs, new ones are dropped. A replayed event whose
/// jobs ran within a day queues nothing.
pub async fn event(
    conn: &mut AnyConnection,
    state: &AppState,
    server: &str,
    ev: &Event,
    cause: &Cause,
) -> sqlx::Result<Produced> {
    let mut out = Produced::default();
    if cause.ids().len() >= Cause::MAX {
        return Ok(out);
    }
    let caps = state.limits.automation_caps();
    let Some(rules) = state.automations.cache.rules(conn, &caps, server).await? else {
        return Ok(out);
    };
    let fired: Vec<i64> = rules
        .automations
        .iter()
        .filter(|e| !rules.paused || e.locked())
        .filter_map(|e| e.live().map(|(a, c)| (e.id, a, c)))
        .filter(|(id, a, c)| {
            !c.guard
                && a.trigger.name() == ev.kind
                && within(a.trigger.scope(), ev.spot)
                && cause.fires(*id)
        })
        .map(|(id, _, _)| id)
        .collect();
    if fired.is_empty() {
        return Ok(out);
    }
    let now = db_now(&mut *conn).await?;
    let per_event = usize::try_from(state.limits.automation_jobs_per_event).unwrap_or(usize::MAX);
    let queued: i64 =
        sqlx::query("SELECT COUNT(*) FROM automation_jobs WHERE server = $1 AND kind = 'event'")
            .bind(server)
            .fetch_one(&mut *conn)
            .await?
            .try_get(0)?;
    let mut room = (state.limits.automation_jobs_per_server - queued).max(0);
    let payload = serde_json::to_value(ev).unwrap_or(Value::Null);
    let key = ev.key();
    for (i, id) in fired.into_iter().enumerate() {
        let skipped = |why| Detail {
            job: Kind::Event.name(),
            event: Some(key.clone()),
            why: Some(why),
            ..Detail::default()
        };
        if i >= per_event {
            record(
                conn,
                id,
                now,
                Outcome::Skipped,
                &skipped(Skip::EventCap),
                false,
            )
            .await?;
            out.capped.push(id);
            continue;
        }
        if room == 0 {
            record(
                conn,
                id,
                now,
                Outcome::Skipped,
                &skipped(Skip::QueueFull),
                false,
            )
            .await?;
            out.dropped.push(id);
            continue;
        }
        let dedupe = format!("{id}:{key}");
        let job = NewJob {
            server: Some(server),
            username: ev.member.as_deref(),
            automation: Some(id),
            kind: Kind::Event,
            payload: &payload,
            cause,
            due_at: now,
            dedupe: Some(&dedupe),
        };
        if queue::insert(conn, &job, now).await? {
            room -= 1;
            out.queued.push(id);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use rchat_automation::model::Id;

    use super::*;

    #[test]
    fn a_scope_takes_channels_and_categories_and_nothing_outside_a_channel() {
        let at = Some(Spot {
            channel: 5,
            category: Some(9),
        });
        let only = |refs: Vec<Ref>| Scope::Only(refs);
        let except = |refs: Vec<Ref>| Scope::Except(refs);
        assert!(within(None, None));
        assert!(within(Some(&Scope::All), None));
        assert!(within(Some(&only(vec![Ref::Channel(Id::Num(5))])), at));
        assert!(within(Some(&only(vec![Ref::Category(Id::Num(9))])), at));
        assert!(!within(Some(&only(vec![Ref::Channel(Id::Num(6))])), at));
        assert!(!within(Some(&only(vec![Ref::Channel(Id::Num(5))])), None));
        assert!(!within(Some(&except(vec![Ref::Category(Id::Num(9))])), at));
        assert!(within(Some(&except(vec![Ref::Channel(Id::Num(6))])), at));
        let loose = Some(Spot {
            channel: 5,
            category: None,
        });
        assert!(!within(Some(&only(vec![Ref::Category(Id::Num(9))])), loose));
    }

    #[test]
    fn an_event_keeps_its_kind_in_its_key() {
        let ev = Event::new("message_sent", "41")
            .at(Spot {
                channel: 5,
                category: None,
            })
            .about("bob");
        assert_eq!(ev.key(), "message_sent:41");
        let v = serde_json::to_value(&ev).expect("payload");
        assert_eq!(v["event"], "message_sent");
        assert_eq!(v["key"], "message_sent:41");
        assert_eq!(v["channel"], 5);
        assert_eq!(v["member"], "bob");
    }
}
