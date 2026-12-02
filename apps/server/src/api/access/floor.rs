//! From when a viewer reads the messages of a place.

use sqlx::any::AnyArguments;
use sqlx::query::Query;

/// What a viewer reads of a place's messages: all of them, or those sent from a time on and
/// their own. Only the access gate makes a limited one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryFloor {
    since: Option<i64>,
    viewer: Option<String>,
}

impl HistoryFloor {
    /// A place with no floor: a DM, or a reader that is no member (a webhook reading back what
    /// it posted).
    pub const NONE: HistoryFloor = HistoryFloor {
        since: None,
        viewer: None,
    };

    pub(in crate::api::access) fn decided(since: Option<i64>, viewer: Option<&str>) -> Self {
        HistoryFloor {
            since,
            viewer: viewer.map(str::to_string),
        }
    }

    /// The time before which the viewer reads only their own messages.
    pub fn since(&self) -> Option<i64> {
        self.since
    }

    /// Whether a message sent at `created_at` by `author` is read.
    pub fn admits(&self, created_at: i64, author: &str) -> bool {
        self.since.is_none_or(|since| created_at >= since) || self.viewer.as_deref() == Some(author)
    }

    /// The condition on a message row for `sql`: `created` and `author` are its columns, and
    /// `bind` fills `$n` and `$n + 1`.
    pub fn sql(created: &str, author: &str, n: usize) -> String {
        format!("({created} >= ${n} OR {author} = ${})", n + 1)
    }

    pub fn bind<'q>(
        &'q self,
        q: Query<'q, sqlx::Any, AnyArguments>,
    ) -> Query<'q, sqlx::Any, AnyArguments> {
        q.bind(self.since.unwrap_or(i64::MIN))
            .bind(self.viewer.as_deref().unwrap_or(""))
    }
}

#[cfg(test)]
mod tests {
    use super::HistoryFloor;

    #[test]
    fn a_floor_keeps_what_came_after_it_and_what_the_viewer_wrote() {
        let floor = HistoryFloor::decided(Some(100), Some("alice"));
        assert!(floor.admits(100, "bob"));
        assert!(!floor.admits(99, "bob"));
        assert!(floor.admits(1, "alice"));
        let guest = HistoryFloor::decided(Some(100), None);
        assert!(!guest.admits(99, ""));
        assert!(HistoryFloor::NONE.admits(i64::MIN, "bob"));
        assert_eq!(
            HistoryFloor::sql("m.created_at", "m.author", 3),
            "(m.created_at >= $3 OR m.author = $4)"
        );
    }
}
