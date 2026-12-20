//! Whether an event fires an automation: its trigger, the cause chain it came from, then each
//! condition. Both sides read events into the one `Event` shape and call `fires`.

use crate::detect::cooldown_key;
use crate::keywords;
use crate::model::{
    ActionKind, AuthorKind, Automation, Condition, LogContent, Per, Ref, Scope, Than, Trigger,
};
use crate::onboarding::Gate;
use crate::schedule::{Clock, Day};
use crate::validate::{Compiled, flatten};
use rchat_perms::Mask;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub use crate::model::Id;

/// The member an event is about: the author of a message, the reacter, the joiner, the one who
/// left, got or lost a role, changed their profile or moved in voice.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    /// The username (hosted) or identity key (P2P).
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub roles: Vec<Id>,
    /// Their bits as a member, never staff powers.
    #[serde(skip_serializing_if = "is_zero")]
    pub bits: Mask,
    /// When their account was made; unknown on a P2P server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined_at: Option<i64>,
    #[serde(skip_serializing_if = "is_in")]
    pub gate: Gate,
}

fn is_zero(m: &Mask) -> bool {
    *m == 0
}

fn is_in(g: &Gate) -> bool {
    *g == Gate::In
}

/// Who made the event's message, or did what the event is about.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Author {
    #[default]
    Member,
    Webhook,
    /// An automation's post: its id.
    Automation {
        id: Id,
    },
    /// A guest: no member, so no member trigger fires.
    Guest,
}

/// What a message holds. `encrypted` messages keep their text, poll, reply, thread and reactions
/// from the server; mentions and the number of attachments stay readable.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Content {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    /// Each user and role mentioned, `@everyone` and `@here`, once per time they are written.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(skip_serializing_if = "is_none_u32")]
    pub attachments: u32,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub poll: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub reply: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub thread: bool,
    /// Reactions on the message by emoji.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reactions: BTreeMap<String, u32>,
}

fn is_none_u32(n: &u32) -> bool {
    *n == 0
}

/// How many joins a server had in a window, for `join_rate`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Joins {
    pub count: u32,
    pub seconds: u32,
}

/// One event of a server or a P2P room, with what its trigger promises.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Event {
    /// The trigger it is: `message_sent`, `member_joined`, ...
    pub kind: String,
    /// When it happened, in unix seconds.
    pub at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    #[serde(skip_serializing_if = "is_member")]
    pub author: Author,
    /// The message sent, edited, deleted or reacted to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Id>,
    /// Who removed the member, deleted the message or changed the role, when not themselves.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub kicked: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub banned: bool,
    /// How the member joined: `invite`, `link`, `password`, `open`, `staff`, `sso`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    /// Eligible audit entries in the actor's rolling window, grouped by audit action.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub staff_actions: BTreeMap<String, Vec<i64>>,
    /// The audit entry's action.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The report's reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joins: Option<Joins>,
    /// The component pressed, for a `component` event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub component: Option<String>,
    /// The options picked in the menu pressed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<String>,
    /// The command run, for a `command` event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// The command's arguments by name, as `command::checked` leaves them.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, String>,
    /// The counter that reached a threshold, for a `counter_reached` event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_value: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counter_before: Option<i64>,
    /// The automations whose actions led to it, oldest first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cause: Vec<Id>,
}

fn is_member(a: &Author) -> bool {
    *a == Author::Member
}

/// The longest cause chain that still fires automations.
pub const CHAIN_MAX: usize = 3;

/// Whether an event that `cause` led to, posted by `author`, may fire automation `id`: never one
/// already in the chain, nothing past `CHAIN_MAX`, and an automation's post only fires
/// automations that react to automations, never the one that posted it.
pub fn chained(id: &Id, react_to_automations: bool, author: &Author, cause: &[Id]) -> bool {
    let by_automation = match author {
        Author::Automation { id: poster } => react_to_automations && poster != id,
        Author::Member | Author::Webhook | Author::Guest => true,
    };
    by_automation && cause.len() < CHAIN_MAX && !cause.contains(id)
}

/// The member whose own act the event is, for `access::actor`: whoever removed the member or
/// deleted the message (`by`) when that was someone else, else the event's member. Instance
/// staff and automations (`@staff`, `@auto:`) are no member.
pub fn acted(ev: &Event) -> Option<&str> {
    match ev.by.as_deref() {
        Some(by) if by.starts_with('@') => None,
        Some(by) => Some(by),
        None => ev.member.as_ref().map(|m| m.name.as_str()),
    }
}

fn in_scope(scope: &Scope, ev: &Event) -> bool {
    match &ev.channel {
        Some(channel) => scope.covers(channel, ev.category.as_ref()),
        None => *scope == Scope::All,
    }
}

fn any_or(list: &[Id], id: &Option<Id>) -> bool {
    list.is_empty() || id.as_ref().is_some_and(|id| list.contains(id))
}

fn emoji_in(emojis: &[String], emoji: &Option<String>) -> bool {
    emojis.is_empty() || emoji.as_ref().is_some_and(|e| emojis.contains(e))
}

fn same(want: Option<bool>, got: bool) -> bool {
    want.is_none_or(|w| w == got)
}

/// Whether the event is one the trigger takes: its name, its channel scope (a category covers its
/// channels), the message and emojis of a reaction trigger, the roles of a role trigger, whether
/// the member was kicked or banned, the audit actions, and the join count of `join_rate` past
/// its threshold in its window. A schedule takes the event of a slot, which its runner makes for
/// that automation alone, a component trigger a press on the component its panel names, and a
/// command trigger a run of its command in its scope whose arguments fit it. Guests fire nothing,
/// and triggers no server runs take nothing. A guest's message reaches only a guard's
/// `message_sent`: guards read what a guest posts, and nothing else fires for a guest.
pub fn triggered(t: &Trigger, ev: &Event) -> bool {
    if ev.author == Author::Guest && !matches!(t, Trigger::MessageSent { guard: true, .. }) {
        return false;
    }
    let kind = ev.kind.as_str();
    match t {
        Trigger::MessageSent {
            channels,
            edits,
            guard: _,
        } => {
            (kind == "message_sent" || (*edits && kind == "message_edited"))
                && in_scope(channels, ev)
        }
        Trigger::MessageEdited { channels } => kind == "message_edited" && in_scope(channels, ev),
        Trigger::MessageDeleted { channels } => kind == "message_deleted" && in_scope(channels, ev),
        Trigger::ReactionAdded {
            message,
            emojis,
            channels,
        } => {
            kind == "reaction_added"
                && in_scope(channels, ev)
                && message
                    .as_ref()
                    .is_none_or(|m| ev.message.as_ref() == Some(m))
                && emoji_in(emojis, &ev.emoji)
        }
        Trigger::ReactionRemoved {
            message,
            emojis,
            channels,
        } => {
            kind == "reaction_removed"
                && in_scope(channels, ev)
                && message
                    .as_ref()
                    .is_none_or(|m| ev.message.as_ref() == Some(m))
                && emoji_in(emojis, &ev.emoji)
        }
        Trigger::MemberJoined { guard: _ } => kind == "member_joined",
        Trigger::MemberAdmitted => kind == "member_admitted",
        Trigger::MemberLeft { kicked, banned } => {
            kind == "member_left" && same(*kicked, ev.kicked) && same(*banned, ev.banned)
        }
        Trigger::ProfileUpdated => kind == "profile_updated",
        Trigger::RoleAdded { roles } => kind == "role_added" && any_or(roles, &ev.role),
        Trigger::RoleRemoved { roles } => kind == "role_removed" && any_or(roles, &ev.role),
        Trigger::VoiceJoined { channels } => kind == "voice_joined" && in_scope(channels, ev),
        Trigger::VoiceLeft { channels } => kind == "voice_left" && in_scope(channels, ev),
        Trigger::JoinRate { joins, seconds } => {
            kind == "join_rate"
                && ev
                    .joins
                    .is_some_and(|j| j.seconds == *seconds && j.count > *joins)
        }
        Trigger::AuditEntry { actions } => {
            kind == "audit_entry"
                && (actions.is_empty() || ev.action.as_ref().is_some_and(|a| actions.contains(a)))
        }
        Trigger::ReportFiled => kind == "report_filed",
        Trigger::Schedule { schedule: _ } => kind == "schedule",
        Trigger::Component { panel } => {
            kind == "component" && ev.component.as_deref() == Some(panel.as_str())
        }
        Trigger::Command {
            name,
            args,
            channels,
            ..
        } => {
            kind == "command"
                && ev.command.as_deref() == Some(name.as_str())
                && in_scope(channels, ev)
                && crate::command::checked(args, &ev.args).is_ok()
        }
        Trigger::CounterReached {
            counter,
            value,
            every,
            levels,
        } => {
            kind == "counter_reached"
                && ev.counter.as_deref() == Some(counter.as_str())
                && ev
                    .counter_before
                    .zip(ev.counter_value)
                    .is_some_and(|(before, after)| {
                        if *levels {
                            after >= *value && !crate::levels::crossed(before, after).is_empty()
                        } else {
                            crate::counters::crossed(before, after, *value, *every)
                        }
                    })
        }
        Trigger::StaffActionRate {
            actions,
            count,
            minutes,
        } => {
            let includes = |name: &str| {
                crate::safety::action(name).is_some_and(|kind| {
                    actions
                        .iter()
                        .any(|a| crate::safety::action(a) == Some(kind))
                })
            };
            let since = ev.at.saturating_sub(i64::from(*minutes) * 60);
            kind == "staff_action_rate"
                && ev.action.as_deref().is_some_and(includes)
                && ev
                    .staff_actions
                    .iter()
                    .filter(|(name, _)| includes(name))
                    .flat_map(|(_, times)| times)
                    .filter(|&&at| (since..=ev.at).contains(&at))
                    .count()
                    > *count as usize
        }
        Trigger::FeedItem { .. } => false,
    }
}

/// The bits of `validate::EVENTS` a trigger takes events of: its own, and edits for a
/// `message_sent` trigger with `edits`.
pub fn event_bits(t: &Trigger) -> u32 {
    let own = crate::validate::event_bit(t.name()).unwrap_or(0);
    match t {
        Trigger::MessageSent { edits: true, .. } => {
            own | crate::validate::event_bit("message_edited").unwrap_or(0)
        }
        _ => own,
    }
}

/// Whether an automation keeps the text of an edited or deleted message in `channel`: its trigger
/// takes the event and names its channels one by one, `channel` among them, and it logs the text.
pub fn keeps_text(a: &Automation, kind: &str, channel: &Id) -> bool {
    let listed = |scope: &Scope| match scope {
        Scope::Only(refs) => {
            !refs.is_empty()
                && refs.iter().all(|r| matches!(r, Ref::Channel(_)))
                && refs.contains(&Ref::Channel(channel.clone()))
        }
        Scope::All | Scope::Except(_) => false,
    };
    let takes = match (&a.trigger, kind) {
        (Trigger::MessageEdited { channels }, "message_edited")
        | (Trigger::MessageDeleted { channels }, "message_deleted")
        | (
            Trigger::MessageSent {
                channels,
                edits: true,
                ..
            },
            "message_edited",
        ) => listed(channels),
        _ => false,
    };
    takes
        && a.actions.iter().any(|x| {
            matches!(
                x.kind,
                ActionKind::Log {
                    content: LogContent::Text,
                    ..
                }
            )
        })
}

/// What the evaluator asks of the side that runs it: the detector windows, a random draw and
/// the wall clock of a time zone.
pub trait Stores {
    /// The member's sends in the last `seconds`, this one included: in `channel`, or anywhere in
    /// the server.
    fn sends(&mut self, member: &str, channel: Option<&Id>, at: i64, seconds: u32) -> usize;
    /// How often the member sent this text, normalized, in the last `seconds`, this one included.
    fn copies(&mut self, member: &str, text: &str, at: i64, seconds: u32) -> usize;
    /// Whether the cooldown key ran at least `seconds` ago, or never.
    fn ready(&mut self, key: &str, at: i64, seconds: u32) -> bool;
    fn ran(&mut self, key: &str, at: i64);
    /// A random number below 100.
    fn draw(&mut self) -> u8;
    /// The day and wall-clock time of `at` in the time zone `tz`.
    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)>;
    /// Whether the instance's profanity list matches the text. Never on P2P content.
    fn profane(&self, text: &str) -> bool;
    /// The current named counter for the member in this event. Implementations without counters
    /// return zero, which keeps counters unavailable on older or offline readers.
    fn counter(&mut self, _name: &str, _member: Option<&str>) -> i64 {
        0
    }
}

/// Adds persisted counter values to an existing detector store without making every detector
/// implementation carry database state.
pub struct WithCounters<'a, S: Stores> {
    pub stores: &'a mut S,
    pub values: &'a BTreeMap<(String, String), i64>,
}

impl<S: Stores> Stores for WithCounters<'_, S> {
    fn sends(&mut self, member: &str, channel: Option<&Id>, at: i64, seconds: u32) -> usize {
        self.stores.sends(member, channel, at, seconds)
    }
    fn copies(&mut self, member: &str, text: &str, at: i64, seconds: u32) -> usize {
        self.stores.copies(member, text, at, seconds)
    }
    fn ready(&mut self, key: &str, at: i64, seconds: u32) -> bool {
        self.stores.ready(key, at, seconds)
    }
    fn ran(&mut self, key: &str, at: i64) {
        self.stores.ran(key, at)
    }
    fn draw(&mut self) -> u8 {
        self.stores.draw()
    }
    fn local(&self, tz: &str, at: i64) -> Option<(Day, Clock)> {
        self.stores.local(tz, at)
    }
    fn profane(&self, text: &str) -> bool {
        self.stores.profane(text)
    }
    fn counter(&mut self, name: &str, member: Option<&str>) -> i64 {
        let target = member.unwrap_or("*");
        self.values
            .get(&(name.to_owned(), target.to_owned()))
            .copied()
            .unwrap_or(0)
    }
}

/// One condition's result. `Unread` is a condition on what an encrypted message keeps from the
/// server: it is not met, and neither is its `not`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Met {
    Yes,
    No,
    Unread,
}

impl Met {
    fn of(b: bool) -> Met {
        match b {
            true => Met::Yes,
            false => Met::No,
        }
    }

    fn not(self) -> Met {
        match self {
            Met::Yes => Met::No,
            Met::No => Met::Yes,
            Met::Unread => Met::Unread,
        }
    }
}

/// A condition's result, in the order `validate::flatten` numbers them.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Checked {
    #[serde(rename = "type")]
    pub name: String,
    pub met: Met,
}

/// Whether an event fires an automation, and each condition's result.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Verdict {
    pub fires: bool,
    /// The trigger takes the event.
    pub trigger: bool,
    /// The cause chain and an automation's post let it fire.
    pub chain: bool,
    /// Empty when the trigger or the chain stopped it first.
    pub conditions: Vec<Checked>,
}

const STAFF: Mask = crate::grants::KICK
    | crate::grants::DELETE_MESSAGES
    | crate::grants::MANAGE_ADMINS
    | crate::grants::DELETE_SERVER;

/// Emojis in a text: each pictograph, keycap or flag once, with its modifiers and joined parts.
pub fn emoji_count(text: &str) -> usize {
    let pictograph = |c: char| {
        matches!(u32::from(c),
            0x1F000..=0x1F1E5 | 0x1F200..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF
            | 0x2300..=0x23FF | 0x2190..=0x21FF | 0x3030 | 0x303D | 0x3297 | 0x3299 | 0x00A9
            | 0x00AE | 0x203C | 0x2049 | 0x2122 | 0x2139)
    };
    let regional = |c: char| matches!(u32::from(c), 0x1F1E6..=0x1F1FF);
    let mut count = 0;
    let mut joined = false;
    let mut flag = false;
    for c in text.chars() {
        match u32::from(c) {
            0x200D => joined = true,
            0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F => {}
            0x20E3 => count += 1,
            _ if regional(c) => {
                if !flag {
                    count += 1;
                }
                flag = !flag;
            }
            _ if pictograph(c) => {
                if !joined {
                    count += 1;
                }
                joined = false;
                flag = false;
            }
            _ => {
                joined = false;
                flag = false;
            }
        }
    }
    count
}

fn caps(text: &str, percent: u8, min_length: u32) -> bool {
    let letters: Vec<char> = text.chars().filter(|c| c.is_alphabetic()).collect();
    let upper = letters.iter().filter(|c| c.is_uppercase()).count();
    text.chars().count() >= min_length as usize
        && !letters.is_empty()
        && upper * 100 >= usize::from(percent) * letters.len()
}

fn than(t: Than, age: i64) -> bool {
    match t {
        Than::Under(m) => age < i64::from(m) * 60,
        Than::Over(m) => age > i64::from(m) * 60,
    }
}

fn within(days: &[Day], from: Clock, to: Clock, (day, at): (Day, Clock)) -> bool {
    let hours = match from.cmp(&to) {
        std::cmp::Ordering::Less => from <= at && at < to,
        std::cmp::Ordering::Greater => at >= from || at < to,
        std::cmp::Ordering::Equal => true,
    };
    days.contains(&day) && hours
}

/// The keyword and pattern conditions that matched a text, by automation and condition number,
/// as one scan of a server's whole guard set found them (`validate::GuardSet`).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Scanned {
    matched: BTreeSet<(Id, usize)>,
}

impl Scanned {
    pub fn of(hits: &crate::validate::Hits) -> Scanned {
        Scanned {
            matched: hits
                .keywords
                .iter()
                .chain(&hits.patterns)
                .map(|h| (h.automation.clone(), h.condition))
                .collect(),
        }
    }

    fn has(&self, id: &Id, condition: usize) -> bool {
        self.matched.contains(&(id.clone(), condition))
    }
}

struct Eval<'a, S: Stores> {
    id: &'a Id,
    a: &'a Automation,
    c: &'a Compiled,
    ev: &'a Event,
    stores: &'a mut S,
    scanned: Option<&'a Scanned>,
    next: usize,
    out: Vec<Checked>,
}

impl<S: Stores> Eval<'_, S> {
    fn text(&self) -> Result<&str, Met> {
        match &self.ev.content {
            Some(Content {
                encrypted: true, ..
            }) => Err(Met::Unread),
            Some(Content {
                text: Some(text), ..
            }) => Ok(text),
            Some(_) | None => Err(Met::No),
        }
    }

    fn content(&self) -> Result<&Content, Met> {
        match &self.ev.content {
            Some(c) if c.encrypted => Err(Met::Unread),
            Some(c) => Ok(c),
            None => Err(Met::No),
        }
    }

    fn on_text(&self, f: impl FnOnce(&str) -> bool) -> Met {
        match self.text() {
            Ok(t) => Met::of(f(t)),
            Err(m) => m,
        }
    }

    fn member(&self) -> Option<&Member> {
        self.ev.member.as_ref()
    }

    fn condition(&mut self, cond: &Condition) -> Met {
        let index = self.next;
        self.next += 1;
        self.out.push(Checked {
            name: cond.name().to_string(),
            met: Met::No,
        });
        let ev = self.ev;
        let met = match cond {
            Condition::Any { of } => {
                let all: Vec<Met> = of.iter().map(|c| self.condition(c)).collect();
                match (all.contains(&Met::Yes), all.contains(&Met::Unread)) {
                    (true, _) => Met::Yes,
                    (false, true) => Met::Unread,
                    (false, false) => Met::No,
                }
            }
            Condition::Not { of } => self.condition(of).not(),
            Condition::Channel { scope } => Met::of(in_scope(scope, ev)),
            Condition::HasRole { roles } => Met::of(
                self.member()
                    .is_some_and(|m| m.roles.iter().any(|r| roles.contains(r))),
            ),
            Condition::LacksRole { roles } => Met::of(
                self.member()
                    .is_none_or(|m| !m.roles.iter().any(|r| roles.contains(r))),
            ),
            Condition::HasPerm { perm } => {
                Met::of(self.member().is_some_and(|m| m.bits & perm != 0))
            }
            Condition::IsStaff => Met::of(self.member().is_some_and(|m| m.bits & STAFF != 0)),
            Condition::AccountAge { minutes } => Met::of(
                self.member()
                    .and_then(|m| m.created_at)
                    .is_some_and(|t| than(*minutes, ev.at - t)),
            ),
            Condition::MemberTime { minutes } => Met::of(
                self.member()
                    .and_then(|m| m.joined_at)
                    .is_some_and(|t| than(*minutes, ev.at - t)),
            ),
            Condition::Pending => Met::of(self.member().is_some_and(|m| m.gate == Gate::Pending)),
            Condition::AuthorKind { kind } => Met::of(match (kind, &ev.author) {
                (AuthorKind::Member, Author::Member) => true,
                (AuthorKind::Webhook, Author::Webhook) => true,
                (AuthorKind::Automation, Author::Automation { .. }) => true,
                (_, _) => false,
            }),
            Condition::HasAttachment { at_least } => Met::of(
                ev.content
                    .as_ref()
                    .is_some_and(|c| c.attachments >= *at_least),
            ),
            Condition::HasPoll => match self.content() {
                Ok(c) => Met::of(c.poll),
                Err(m) => m,
            },
            Condition::IsReply => match self.content() {
                Ok(c) => Met::of(c.reply),
                Err(m) => m,
            },
            Condition::InThread => match self.content() {
                Ok(c) => Met::of(c.thread),
                Err(m) => m,
            },
            Condition::Keywords {
                list: _,
                allow: _,
                profanity_preset,
            } => {
                let set = self.c.keywords(index);
                let stores = &*self.stores;
                let (scanned, id) = (self.scanned, self.id);
                self.on_text(|t| {
                    let listed = match scanned {
                        Some(s) => s.has(id, index),
                        None => set.is_some_and(|s| !s.is_empty() && s.find(t).is_some()),
                    };
                    listed || (*profanity_preset && stores.profane(t))
                })
            }
            Condition::Regex { .. } => {
                let set = self.c.patterns(index);
                let (scanned, id) = (self.scanned, self.id);
                self.on_text(|t| match scanned {
                    Some(s) => s.has(id, index),
                    None => set.is_some_and(|p| p.is_match(&keywords::normalize(t))),
                })
            }
            Condition::Links { .. } => {
                let rules = self.c.links(index);
                self.on_text(|t| rules.is_some_and(|r| r.hit(t).is_some()))
            }
            Condition::Mentions { over, unique } => {
                let list = ev.content.as_ref().map(|c| &c.mentions[..]).unwrap_or(&[]);
                let n = match unique {
                    true => list.iter().collect::<BTreeSet<_>>().len(),
                    false => list.len(),
                };
                Met::of(n > *over as usize)
            }
            Condition::Caps {
                percent,
                min_length,
            } => self.on_text(|t| caps(t, *percent, *min_length)),
            Condition::Emoji { over } => self.on_text(|t| emoji_count(t) > *over as usize),
            Condition::Lines { over } => self.on_text(|t| t.lines().count() > *over as usize),
            Condition::Length { over } => self.on_text(|t| t.chars().count() > *over as usize),
            Condition::Rate {
                count,
                seconds,
                per,
            } => match self.member() {
                Some(m) if ev.author == Author::Member => {
                    let channel = match per {
                        Per::Channel => ev.channel.as_ref(),
                        Per::Server | Per::Member => None,
                    };
                    let name = m.name.clone();
                    Met::of(self.stores.sends(&name, channel, ev.at, *seconds) > *count as usize)
                }
                Some(_) | None => Met::No,
            },
            Condition::Duplicates { count, seconds } => match (self.text(), self.member()) {
                (Ok(t), Some(m)) if ev.author == Author::Member => {
                    let (t, name) = (t.to_string(), m.name.clone());
                    Met::of(self.stores.copies(&name, &t, ev.at, *seconds) > *count as usize)
                }
                (Err(Met::Unread), _) => Met::Unread,
                (_, _) => Met::No,
            },
            Condition::Name { .. } => {
                let set = self.c.keywords(index);
                Met::of(self.member().is_some_and(|m| {
                    set.is_some_and(|s| {
                        s.find(&m.name).is_some()
                            || m.display.as_deref().is_some_and(|d| s.find(d).is_some())
                    })
                }))
            }
            Condition::TimeWindow { days, from, to } => Met::of(
                self.stores
                    .local(&self.a.tz, ev.at)
                    .is_some_and(|now| within(days, *from, *to, now)),
            ),
            Condition::Cooldown { seconds, per } => {
                let key = cooldown_of(self.id, ev, *per);
                Met::of(self.stores.ready(&key, ev.at, *seconds))
            }
            Condition::Counter { name, at_least } => {
                let member = self.member().map(|m| m.name.clone());
                Met::of(self.stores.counter(name, member.as_deref()) >= *at_least)
            }
            Condition::Reactions { emoji, at_least } => match self.content() {
                Ok(c) => Met::of(c.reactions.get(emoji).is_some_and(|n| n >= at_least)),
                Err(m) => m,
            },
            Condition::Chance { percent } => Met::of(self.stores.draw() < *percent),
        };
        self.out[index].met = met;
        met
    }
}

fn cooldown_of(id: &Id, ev: &Event, per: Per) -> String {
    let member = ev.member.as_ref().map(|m| m.name.as_str()).unwrap_or("");
    let channel = ev.channel.clone().unwrap_or_default();
    cooldown_key(id, per, member, &channel)
}

/// Whether `ev` fires automation `id` (`a`, compiled as `c`): the trigger takes it, the cause
/// chain lets it, and every condition is met. On a fire, each cooldown of its conditions starts.
pub fn fires(
    id: &Id,
    a: &Automation,
    c: &Compiled,
    ev: &Event,
    stores: &mut impl Stores,
) -> Verdict {
    fires_scanned(id, a, c, ev, None, stores)
}

/// `fires`, with the keyword and pattern conditions read from one scan of the server's guard
/// set instead of the automation's own matchers.
pub fn fires_scanned(
    id: &Id,
    a: &Automation,
    c: &Compiled,
    ev: &Event,
    scanned: Option<&Scanned>,
    stores: &mut impl Stores,
) -> Verdict {
    let trigger = triggered(&a.trigger, ev);
    let chain = trigger && chained(id, a.options.react_to_automations, &ev.author, &ev.cause);
    if !chain {
        return Verdict {
            fires: false,
            trigger,
            chain,
            conditions: Vec::new(),
        };
    }
    let mut eval = Eval {
        id,
        a,
        c,
        ev,
        stores,
        scanned,
        next: 0,
        out: Vec::new(),
    };
    let mut fires = true;
    for cond in &a.conditions {
        fires &= eval.condition(cond) == Met::Yes;
    }
    let out = eval.out;
    if fires {
        for cond in flatten(&a.conditions) {
            if let Condition::Cooldown { per, .. } = cond {
                stores.ran(&cooldown_of(id, ev, *per), ev.at);
            }
        }
    }
    Verdict {
        fires,
        trigger,
        chain,
        conditions: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::Memory;

    fn body(v: serde_json::Value) -> Automation {
        serde_json::from_value(v).expect("automation")
    }

    #[test]
    fn the_member_who_acted_is_who_removed_or_deleted_else_the_member() {
        let ev = |member: Option<&str>, by: Option<&str>| Event {
            member: member.map(|name| Member {
                name: name.to_string(),
                ..Member::default()
            }),
            by: by.map(str::to_string),
            ..Event::default()
        };
        assert_eq!(acted(&ev(Some("carol"), None)), Some("carol"));
        assert_eq!(acted(&ev(Some("carol"), Some("bob"))), Some("bob"));
        assert_eq!(acted(&ev(Some("carol"), Some("@staff"))), None);
        assert_eq!(acted(&ev(Some("carol"), Some("@auto:4"))), None);
        assert_eq!(acted(&ev(None, None)), None);
    }

    #[test]
    fn a_log_of_the_text_keeps_it_only_for_the_channels_its_trigger_lists() {
        let log = |trigger: serde_json::Value, content: &str| {
            body(serde_json::json!({
                "name": "Log",
                "trigger": trigger,
                "actions": [{"aid": "l", "type": "log", "channel": 9, "content": content}]
            }))
        };
        let listed =
            serde_json::json!({"type": "message_deleted", "channels": {"only": [{"channel": 5}]}});
        let five = Id::Num(5);
        assert!(keeps_text(
            &log(listed.clone(), "text"),
            "message_deleted",
            &five
        ));
        assert!(!keeps_text(
            &log(listed.clone(), "text"),
            "message_deleted",
            &Id::Num(6)
        ));
        assert!(!keeps_text(
            &log(listed.clone(), "metadata"),
            "message_deleted",
            &five
        ));
        assert!(!keeps_text(&log(listed, "text"), "message_edited", &five));
        let category =
            serde_json::json!({"type": "message_deleted", "channels": {"only": [{"category": 5}]}});
        assert!(!keeps_text(
            &log(category, "text"),
            "message_deleted",
            &five
        ));
        let all = serde_json::json!({"type": "message_edited"});
        assert!(!keeps_text(&log(all, "text"), "message_edited", &five));
        let sent = serde_json::json!({"type": "message_sent", "edits": true, "channels": {"only": [{"channel": 5}]}});
        assert!(keeps_text(
            &log(sent.clone(), "text"),
            "message_edited",
            &five
        ));
        assert!(!keeps_text(&log(sent, "text"), "message_deleted", &five));
    }

    #[test]
    fn a_message_trigger_with_edits_listens_to_edits_too() {
        let bit = |k| crate::validate::event_bit(k).expect("bit");
        let sent = |edits| Trigger::MessageSent {
            channels: Scope::All,
            edits,
            guard: false,
        };
        assert_eq!(event_bits(&sent(false)), bit("message_sent"));
        assert_eq!(
            event_bits(&sent(true)),
            bit("message_sent") | bit("message_edited")
        );
        assert_eq!(event_bits(&Trigger::ReportFiled), bit("report_filed"));
    }

    #[test]
    fn joins_make_one_join_rate_event_per_window_length() {
        let mut m = Memory::default();
        for t in 0..12 {
            m.observe(
                "club",
                &Event {
                    kind: "member_joined".into(),
                    at: 1000 + t,
                    ..Event::default()
                },
            );
        }
        let triggers = [
            Trigger::JoinRate {
                joins: 10,
                seconds: 30,
            },
            Trigger::JoinRate {
                joins: 20,
                seconds: 30,
            },
            Trigger::JoinRate {
                joins: 5,
                seconds: 5,
            },
            Trigger::ReportFiled,
        ];
        let rates = m.join_rates("club", 1011, &triggers);
        let keys: Vec<&str> = rates.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["5:202", "30:33"]);
        assert_eq!(
            rates[1].1.joins,
            Some(Joins {
                count: 12,
                seconds: 30
            })
        );
        assert!(triggered(&triggers[0], &rates[1].1));
        assert!(!triggered(&triggers[1], &rates[1].1));
        assert!(!triggered(&triggers[0], &rates[0].1));
        assert_eq!(
            m.join_rates("other", 1011, &triggers)[1]
                .1
                .joins
                .map(|j| j.count),
            Some(0)
        );
    }
}
