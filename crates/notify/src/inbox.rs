//! Shared inbox and badge policy. The host provides the place and current group memberships,
//! and excludes inaccessible places before submitting counters.
use crate::{GroupKind, Resolved, Rule};

impl Resolved {
    /// A personal notification has no group filter. An empty list for a group ping means
    /// none of the groups it addressed belong to this account any more.
    pub fn inbox_badge(self, server: Rule, groups: Option<&[GroupKind]>) -> bool {
        self.ping_badge()
            && groups
                .is_none_or(|kinds| kinds.iter().copied().any(|kind| server.allows_group(kind)))
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Totals {
    pub pings: u64,
    pub unread_places: usize,
    pub mentioned: bool,
}

impl Totals {
    /// The bell is limited to live, listable pings. Rail badges can show the whole counter.
    pub fn add(
        &mut self,
        rule: Resolved,
        pings: u64,
        listed: Option<u64>,
        unread: bool,
        mentioned: bool,
    ) {
        let badge = if rule.ping_badge() {
            listed.map_or(pings, |n| n.min(pings))
        } else {
            0
        };
        self.pings = self.pings.saturating_add(badge);
        if rule.unread_dot() {
            self.unread_places += usize::from(unread);
            self.mentioned |= mentioned && badge > 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Level;
    #[test]
    fn suppression_and_current_membership_are_shared_by_both_inboxes() {
        let rule = Resolved {
            level: Level::Mentions,
            muted: true,
        };
        let server = Rule {
            suppress_roles: true,
            ..Rule::default()
        };
        assert!(rule.inbox_badge(server, None));
        assert!(!rule.inbox_badge(server, Some(&[])));
        assert!(!rule.inbox_badge(server, Some(&[GroupKind::Role])));
        assert!(rule.inbox_badge(server, Some(&[GroupKind::Role, GroupKind::Here])));
        let mut totals = Totals::default();
        totals.add(rule, 7, Some(3), true, true);
        assert_eq!(
            totals,
            Totals {
                pings: 3,
                ..Totals::default()
            }
        );
        totals.add(
            Resolved {
                level: Level::Nothing,
                muted: false,
            },
            10,
            None,
            true,
            true,
        );
        assert_eq!(
            totals,
            Totals {
                pings: 3,
                unread_places: 1,
                mentioned: false
            }
        );
    }
}
