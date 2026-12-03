//! The windows a guard reads for `rate` and `duplicates`. With Redis, every copy of the instance
//! adds a message to one window there, in one pipelined call, and reads it back; without Redis,
//! or when it does not answer within `WAIT`, the guard reads this copy's own windows.

use std::time::Duration;

use rchat_automation::detect::{Env, Memory, text_hash};
use rchat_automation::eval::{Id, Stores};
use rchat_automation::keywords::normalize;
use rchat_automation::model::{Automation, Condition};
use rchat_automation::schedule::{Clock, Day};
use rchat_automation::validate::flatten;

use crate::limits::shared::Shared;
use crate::ws::LogGate;

/// How long a guard waits for Redis before it reads this copy's windows.
pub const WAIT: Duration = Duration::from_millis(2);
/// The sends and texts kept per member in Redis.
const KEPT: isize = 50;

static FELL_BACK: LogGate = LogGate::new(Duration::from_secs(60), |n| {
    tracing::warn!("{n} more guard windows read in this process while Redis did not answer")
});

/// The longest `rate` or `duplicates` window of `guards`, in seconds: 0 when none has one.
pub fn longest<'a>(guards: impl IntoIterator<Item = &'a Automation>) -> u32 {
    guards
        .into_iter()
        .flat_map(|a| flatten(&a.conditions))
        .filter_map(|c| match c {
            Condition::Rate { seconds, .. } | Condition::Duplicates { seconds, .. } => {
                Some(*seconds)
            }
            _ => None,
        })
        .max()
        .unwrap_or(0)
}

/// One message as the shared windows take it.
pub struct Sent<'a> {
    pub server: &'a str,
    pub member: &'a str,
    pub channel: i64,
    /// Its text, unless it can't be read.
    pub text: Option<&'a str>,
    /// When, in unix seconds.
    pub at: i64,
}

/// What the shared windows held once the message was in them: the member's send times in the
/// server and in the channel, and their text hashes with their times.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Seen {
    server: Vec<i64>,
    channel: Vec<i64>,
    texts: Vec<(u32, i64)>,
}

fn within(t: i64, at: i64, seconds: u32) -> bool {
    t <= at && at - t < i64::from(seconds)
}

impl Seen {
    fn sends(&self, channel: bool, at: i64, seconds: u32) -> usize {
        let times = match channel {
            true => &self.channel,
            false => &self.server,
        };
        times.iter().filter(|t| within(**t, at, seconds)).count()
    }

    fn copies(&self, text: &str, at: i64, seconds: u32) -> usize {
        let hash = text_hash(&normalize(text));
        self.texts
            .iter()
            .filter(|(h, t)| *h == hash && within(*t, at, seconds))
            .count()
    }
}

/// Adds `sent` to the shared windows and reads them back, in one pipelined call that waits at
/// most `WAIT`. `None` when Redis fails or is slow: the guard then reads this copy's windows.
pub async fn shared(redis: &Shared, sent: &Sent<'_>, longest: u32) -> Option<Seen> {
    let base = format!("{}:auto", redis.prefix());
    let keys = [
        format!("{base}:s:{}:{}", sent.server, sent.member),
        format!("{base}:c:{}:{}:{}", sent.server, sent.member, sent.channel),
        format!("{base}:t:{}:{}", sent.server, sent.member),
    ];
    let nonce: u64 = rand::random();
    let mut pipe = redis::pipe();
    for (i, key) in keys.iter().enumerate() {
        let entry = match (i, sent.text) {
            (2, Some(text)) => format!("{}:{}:{nonce}", text_hash(&normalize(text)), sent.at),
            (2, None) => continue,
            (_, _) => format!("{}:{nonce}", sent.at),
        };
        pipe.cmd("ZADD").arg(key).arg(sent.at).arg(entry).ignore();
        pipe.cmd("ZREMRANGEBYSCORE")
            .arg(key)
            .arg("-inf")
            .arg(sent.at - i64::from(longest))
            .ignore();
        pipe.cmd("ZREMRANGEBYRANK")
            .arg(key)
            .arg(0)
            .arg(-KEPT - 1)
            .ignore();
        pipe.cmd("EXPIRE").arg(key).arg(longest.max(1)).ignore();
        pipe.cmd("ZRANGE").arg(key).arg(0).arg(-1);
    }
    let mut conn = redis.conn();
    let answer = tokio::time::timeout(WAIT, pipe.query_async::<Vec<Vec<String>>>(&mut conn)).await;
    let lists = match answer {
        Ok(Ok(lists)) => lists,
        Ok(Err(e)) => {
            fell_back(&e.to_string());
            return None;
        }
        Err(_) => {
            fell_back("no answer in time");
            return None;
        }
    };
    let times = |list: &[String]| -> Vec<i64> {
        list.iter()
            .filter_map(|m| m.split(':').next()?.parse().ok())
            .collect()
    };
    let texts = |list: &[String]| -> Vec<(u32, i64)> {
        list.iter()
            .filter_map(|m| {
                let mut parts = m.split(':');
                Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
            })
            .collect()
    };
    Some(Seen {
        server: lists.first().map(|l| times(l)).unwrap_or_default(),
        channel: lists.get(1).map(|l| times(l)).unwrap_or_default(),
        texts: lists.get(2).map(|l| texts(l)).unwrap_or_default(),
    })
}

fn fell_back(why: &str) {
    if FELL_BACK.admit(tokio::time::Instant::now()) {
        tracing::warn!("a guard read this process's windows: Redis did not answer: {why}");
    }
}

/// The windows a guard reads: the shared ones for sends and texts when Redis answered, this
/// copy's otherwise, and this copy's for cooldowns.
pub struct Windows<'a, E: Env> {
    pub memory: &'a mut Memory,
    pub scope: &'a str,
    pub seen: Option<&'a Seen>,
    pub env: E,
}

impl<E: Env> Stores for Windows<'_, E> {
    fn sends(&mut self, member: &str, channel: Option<&Id>, at: i64, seconds: u32) -> usize {
        match self.seen {
            Some(seen) => seen.sends(channel.is_some(), at, seconds),
            None => self.memory.sends(self.scope, member, channel, at, seconds),
        }
    }

    fn copies(&mut self, member: &str, text: &str, at: i64, seconds: u32) -> usize {
        match self.seen {
            Some(seen) => seen.copies(text, at, seconds),
            None => self.memory.copies(self.scope, member, text, at, seconds),
        }
    }

    fn ready(&mut self, key: &str, at: i64, seconds: u32) -> bool {
        self.memory.ready(self.scope, key, at, seconds)
    }

    fn ran(&mut self, key: &str, at: i64) {
        self.memory.ran(self.scope, key, at)
    }

    fn draw(&mut self) -> u8 {
        self.env.draw()
    }

    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)> {
        self.env.local(tz, at)
    }

    fn profane(&self, text: &str) -> bool {
        self.env.profane(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(url: &str) -> redis::aio::ConnectionManager {
        let config = redis::aio::ConnectionManagerConfig::new()
            .set_connection_timeout(Some(Duration::from_secs(2)))
            .set_response_timeout(Some(Duration::from_secs(2)))
            .set_number_of_retries(0);
        redis::Client::open(url)
            .expect("url")
            .get_connection_manager_lazy(config)
            .expect("manager")
    }

    fn sent(at: i64) -> Sent<'static> {
        Sent {
            server: "club",
            member: "carol",
            channel: 5,
            text: Some("buy now"),
            at,
        }
    }

    #[test]
    fn the_longest_window_of_the_guards_is_read() {
        let body = |v: serde_json::Value| -> Automation { serde_json::from_value(v).expect("a") };
        let rate = body(serde_json::json!({
            "name": "Spam",
            "trigger": {"type": "message_sent", "guard": true},
            "conditions": [{"type": "any", "of": [
                {"type": "rate", "count": 5, "seconds": 10, "per": "member"},
                {"type": "duplicates", "count": 2, "seconds": 90},
            ]}],
            "actions": [{"aid": "b", "type": "block"}],
        }));
        let words = body(serde_json::json!({
            "name": "Words",
            "trigger": {"type": "message_sent", "guard": true},
            "conditions": [{"type": "keywords", "list": ["x"]}],
            "actions": [{"aid": "b", "type": "block"}],
        }));
        assert_eq!(longest([&rate, &words]), 90);
        assert_eq!(longest([&words]), 0);
    }

    #[test]
    fn shared_windows_count_as_the_local_ones_do() {
        let seen = Seen {
            server: vec![100, 105, 109, 110],
            channel: vec![109, 110],
            texts: vec![
                (text_hash(&normalize("Buy now")), 101),
                (text_hash(&normalize("buy now")), 110),
                (text_hash(&normalize("hello")), 110),
            ],
        };
        assert_eq!(seen.sends(false, 110, 10), 3);
        assert_eq!(seen.sends(true, 110, 10), 2);
        assert_eq!(seen.copies("BUY NOW", 110, 10), 2);
        assert_eq!(seen.copies("buy now", 110, 5), 1);
    }

    #[tokio::test]
    async fn a_redis_that_is_down_leaves_the_guard_to_this_copy() {
        let down = Shared::new(manager("redis://127.0.0.1:1"), "rchat-test");
        assert_eq!(shared(&down, &sent(100), 60).await, None);
    }

    #[tokio::test]
    async fn a_redis_slower_than_the_wait_leaves_the_guard_to_this_copy() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        let silent = Shared::new(manager(&format!("redis://{addr}")), "rchat-test");
        assert_eq!(shared(&silent, &sent(100), 60).await, None);
        held.abort();
    }
}
