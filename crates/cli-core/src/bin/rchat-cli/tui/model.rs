//! The UI never selects a write target implicitly. Moving the highlight previews
//! a choice. Only a successful open changes the destination of a draft.
use super::{Exit, Place, controls::Picker, unreads::Badges};
pub(super) use crate::messages::safe_content as safe_draft;
use ratatui::layout::Rect;
use rchat_cli_core::{
    clean::{Mode, look_alikes, text},
    output::{Fields, Output, Reveal},
};
use serde_json::Value;
use std::{
    collections::VecDeque,
    time::{SystemTime, UNIX_EPOCH},
};
use zeroize::{Zeroize, Zeroizing};

pub const MAX_ROWS: usize = 500;
pub const PAGE: usize = 50;
const MAX_DRAFT: usize = 16 * 1024;

#[derive(Clone)]
pub struct Server {
    pub key: Option<String>,
    pub label: String,
}
#[derive(Clone)]
pub struct Target {
    pub place: Place,
    pub server: Option<String>,
    pub label: String,
    pub sensitive: bool,
}

pub fn name(s: &str) -> String {
    let raw = Zeroizing::new(Value::String(s.to_owned()).to_string());
    if Fields::default().allow_argument("name", &raw) {
        text(s, Mode::Name)
    } else {
        "[withheld]".into()
    }
}

pub fn display(display: &str, key: &str) -> String {
    if display == key || display.is_empty() {
        name(key)
    } else {
        format!("{} ({})", name(display), name(key))
    }
}

pub fn mark_similar<'a>(names: impl Iterator<Item = &'a mut String>) {
    let labels = names.collect::<Vec<_>>();
    let refs = labels.iter().map(|s| s.as_str()).collect::<Vec<_>>();
    let marks = look_alikes(&refs);
    for (label, marked) in labels.into_iter().zip(marks) {
        if marked {
            label.insert_str(0, "(?) ");
        }
    }
}

pub struct Row {
    pub id: i64,
    pub author: String,
    pub body: Zeroizing<String>,
    pub time: String,
    pub expires: Option<i64>,
    spoiler: Option<Zeroizing<String>>,
    pub editable: Option<Zeroizing<String>>,
}

impl Row {
    pub fn can_reveal(&self) -> bool {
        self.spoiler.is_some()
    }

    pub fn body(&self, reveal: bool) -> &str {
        if reveal && let Some(body) = &self.spoiler {
            return body;
        }
        &self.body
    }

    pub fn new(value: &Value, viewer: &str) -> super::Result<Self> {
        let raw = Zeroizing::new(serde_json::to_vec(value).map_err(|_| Exit::Error)?);
        let hidden = matches!(
            Fields::default().render(&raw, Reveal::Withhold)?,
            Output::Withheld
        );
        let ts = value["created_at"]
            .as_i64()
            .unwrap_or_default()
            .rem_euclid(86400);
        let mut row = Self {
            id: value["id"]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or(Exit::Error)?,
            time: format!("{:02}:{:02}", ts / 3600, ts / 60 % 60),
            expires: value["expires_at"].as_i64(),
            author: String::new(),
            body: Zeroizing::new(String::new()),
            spoiler: None,
            editable: None,
        };
        if hidden {
            row.body.push_str("[Private message withheld]");
            return Ok(row);
        }
        let author = &value["author"];
        row.author = display(
            author["display_name"].as_str().unwrap_or_default(),
            author["username"].as_str().unwrap_or("?"),
        );
        if !value["e2ee"].is_null() {
            row.body.push_str("[Encrypted message unavailable]");
            return Ok(row);
        }
        let mut body = Zeroizing::new(String::new());
        if let Some(id) = value["reply_to"]["id"].as_i64() {
            body.push_str(&format!("> #{id} "));
            let quote = &value["reply_to"];
            if quote["deleted"] == true {
                body.push_str("[unavailable]");
            } else if let Some(s) = quote["content"].as_str() {
                if s.contains("||") {
                    body.push_str("[spoiler]");
                } else {
                    body.push_str(&name(s));
                }
            }
            body.push('\n');
        }
        if !value["forward"].is_null() {
            body.push_str("[Forwarded]\n");
        }
        if !value["webhook"].is_null() {
            body.push_str("[Webhook] ");
        }
        if !value["poll"].is_null() {
            body.push_str("[Poll] ");
        }
        let content = value["content"].as_str().unwrap_or_default();
        if author["username"].as_str() == Some(viewer)
            && value["kind"] == "user"
            && value["encrypted"] != true
            && value["unreadable"] != true
            && value["forward"].is_null()
            && value["webhook"].is_null()
            && content.len() <= MAX_DRAFT
            && safe_draft(content)
        {
            row.editable = Some(Zeroizing::new(content.to_owned()));
        }
        let spoiler = content.contains("||");
        body.push_str(&text(content, Mode::Message).replace('\t', "    "));
        if let Some(options) = value["poll"]["options"].as_array() {
            let counts = value["poll"]["results"]["counts"].as_array();
            for option in options.iter().take(20) {
                let Some(label) = option["text"].as_str() else {
                    continue;
                };
                body.push_str(&format!("\n  {}", name(label)));
                if let Some(n) = counts
                    .and_then(|items| items.iter().find(|c| c["option_id"] == option["id"]))
                    .and_then(|c| c["count"].as_u64())
                {
                    body.push_str(&format!(" {} {n}", "#".repeat(n.min(12) as usize)));
                }
            }
        }
        let media = &value["media"];
        if !media.is_null() {
            let file = name(media["filename"].as_str().unwrap_or("attachment"));
            let size = match media["size"].as_u64() {
                _ if media["removed"] == true => " removed".to_owned(),
                Some(bytes) => format!(" {bytes} B"),
                None => String::new(),
            };
            body.push_str(&format!("\n[file {file}{size}]"));
        }
        if value["embeds_hidden"] != true
            && let Some(links) = value["embeds"].as_array()
        {
            for link in links.iter().take(4) {
                if let Some(url) = link["url"].as_str().and_then(|s| url::Url::parse(s).ok())
                    && matches!(url.scheme(), "https" | "http")
                    && let Some(host) = url.host_str()
                {
                    let title = name(link["title"].as_str().unwrap_or("Link"));
                    body.push_str(&format!("\n[{}] {title}", name(host)));
                }
            }
        }
        if !value["edited_at"].is_null() {
            body.push_str(" (edited)");
        }
        if let Some(n) = value["reply_count"].as_i64().filter(|v| *v > 0) {
            body.push_str(&format!(" [{n} replies]"));
        }
        if let Some(reactions) = value["reactions"].as_array() {
            for r in reactions.iter().take(8) {
                if let (Some(emoji), Some(n)) = (r["emoji"].as_str(), r["count"].as_i64()) {
                    let me = if r["me"] == true { " you" } else { "" };
                    body.push_str(&format!(" [{} {n}{me}]", name(emoji)));
                }
            }
        }
        if spoiler {
            row.spoiler = Some(body);
            row.body.push_str("[spoiler] Enter to reveal");
        } else {
            row.body = body;
        }
        Ok(row)
    }
}

pub enum Action {
    Start(Option<Place>),
    Browse(Option<String>),
    Open(Target),
    History(Option<i64>),
    Newer(i64),
    Unread,
    Send(Place, Zeroizing<String>, Option<i64>),
    Edit(Place, i64, Zeroizing<String>),
    Reload(Place, i64),
    Members(String, Option<String>),
    Switch(String),
    Exit,
}
pub enum Change {
    Started(Vec<Server>, Option<Target>),
    Channels(Option<String>, Vec<Target>),
    Opened(Target, Vec<Row>),
    History(Vec<Row>, bool),
    Sent(Row),
    Edited(Row),
    Members(Vec<Member>, Option<String>, bool),
    Newer(Vec<Row>),
    Unread(Vec<Row>, i64, bool),
    Badges(Badges),
    CaughtUp,
    Live(Place, Row),
    Invalidated(Place, i64),
    Reloaded(Place, i64, Option<Row>),
    ReloadFailed(Place),
    Removed(Vec<i64>),
    Offline,
    Online,
    Failed(Exit),
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub enum Pane {
    Servers,
    Channels,
    Messages,
    Write,
    Members,
}

pub struct Member {
    pub label: String,
    pub username: String,
    pub similar: bool,
}

pub struct App {
    pub account: String,
    pub servers: Vec<Server>,
    pub server: usize,
    pub browsing: Option<String>,
    pub channels: Vec<Target>,
    pub channel: usize,
    pub active: Option<Target>,
    pub rows: Vec<Row>,
    pub row: usize,
    pub members: Vec<Member>,
    pub member: usize,
    pub focus: Pane,
    pub picker: Option<Picker>,
    pub accounts: Vec<String>,
    pub reply: Option<i64>,
    pub editing: Option<i64>,
    pub edit_expires: Option<i64>,
    pub pasted: bool,
    pub revealed: Option<i64>,
    pub reader: Option<usize>,
    pub reader_end: usize,
    pub page_size: usize,
    pub drawer_from: Option<Pane>,
    pub member_cursor: Option<String>,
    pub unread: Option<(i64, i64, bool)>,
    pub badges: Badges,
    pending: VecDeque<i64>,
    reloading: bool,
    pub confirm: Option<Target>,
    pub draft: Zeroizing<String>,
    pub notice: String,
    pub busy: bool,
    pub online: bool,
    pub hidden: bool,
    pub tiny: bool,
    pub hits: Vec<(Rect, Pane, usize)>,
    pub error: bool,
    pub more: bool,
    pub newer: bool,
    pub back: Option<Target>,
}

impl App {
    pub fn new(account: &str, hidden: bool) -> Self {
        Self {
            account: name(account),
            servers: Vec::new(),
            server: 0,
            browsing: None,
            channels: Vec::new(),
            channel: 0,
            active: None,
            rows: Vec::new(),
            row: 0,
            members: Vec::new(),
            member: 0,
            focus: Pane::Servers,
            picker: None,
            accounts: Vec::new(),
            reply: None,
            editing: None,
            edit_expires: None,
            pasted: false,
            revealed: None,
            reader: None,
            reader_end: 0,
            page_size: 8,
            drawer_from: None,
            member_cursor: None,
            unread: None,
            badges: Badges::default(),
            pending: VecDeque::new(),
            reloading: false,
            confirm: None,
            draft: Zeroizing::new(String::new()),
            notice: String::new(),
            busy: false,
            online: false,
            hidden,
            tiny: false,
            hits: Vec::new(),
            error: false,
            more: false,
            newer: false,
            back: None,
        }
    }

    pub fn shown<'a>(&self, s: &'a str) -> &'a str {
        if self.hidden { "#####" } else { s }
    }

    fn selected_id(&self) -> Option<i64> {
        self.rows.get(self.row).map(|r| r.id)
    }

    fn restore_selection(&mut self, wanted: Option<i64>) {
        if let Some(id) = wanted {
            self.row = self.rows.partition_point(|m| m.id < id);
        }
        self.row = self.row.min(self.rows.len().saturating_sub(1));
        if wanted != self.selected_id() {
            self.reader = None;
            self.revealed = None;
        }
    }

    pub(super) fn clear_draft(&mut self) {
        self.draft.zeroize();
        self.reply = None;
        self.editing = None;
        self.edit_expires = None;
        self.pasted = false;
    }

    pub(super) fn composing(&self) -> bool {
        !self.draft.is_empty() || self.reply.is_some() || self.editing.is_some()
    }

    fn insert(&mut self, row: Row, follow: bool) {
        let wanted = self.selected_id();
        let last =
            self.row + 1 >= self.rows.len() && self.focus == Pane::Write && self.picker.is_none();
        match self.rows.binary_search_by_key(&row.id, |m| m.id) {
            Ok(i) => {
                if self.revealed == Some(row.id) {
                    self.revealed = None;
                }
                self.rows[i] = row;
            }
            // An event beyond a bounded window is not a contiguous next page.
            Err(i)
                if !follow && ((self.newer && i == self.rows.len()) || (self.more && i == 0)) =>
            {
                return;
            }
            Err(i) => self.rows.insert(i, row),
        }
        if self.rows.len() > MAX_ROWS {
            if self.row == 0 && !follow {
                self.rows.pop();
                self.newer = true;
            } else {
                self.rows.remove(0);
                self.more = true;
            }
        }
        if last || follow {
            self.row = self.rows.len().saturating_sub(1);
        } else {
            self.restore_selection(wanted);
        }
    }

    fn merge_page(&mut self, mut rows: Vec<Row>, older: bool) {
        let full = rows.len() >= PAGE;
        let edge = if older {
            self.rows.first()
        } else {
            self.rows.last()
        };
        if let Some(edge) = edge {
            rows.retain(|m| {
                if older {
                    m.id < edge.id
                } else {
                    m.id > edge.id
                }
            });
        }
        let wanted = if older { rows.last() } else { rows.first() }.map(|m| m.id);
        if older {
            self.more = full && wanted.is_some();
            rows.append(&mut self.rows);
            self.rows = rows;
            if self.rows.len() > MAX_ROWS {
                self.rows.truncate(MAX_ROWS);
                self.newer = true;
            }
        } else {
            self.newer = full && wanted.is_some();
            self.rows.append(&mut rows);
            if self.rows.len() > MAX_ROWS {
                self.rows.drain(..self.rows.len() - MAX_ROWS);
                self.more = true;
            }
        }
        if wanted.is_some() {
            self.restore_selection(wanted);
        } else {
            self.notice = if older {
                "Start of history"
            } else {
                "Latest message"
            }
            .into();
        }
    }

    pub(super) fn warn(&mut self, notice: &str) {
        self.notice = notice.into();
        self.error = true;
    }

    // Metadata events may arrive faster than we can read, including while a
    // foreground request owns the device. Collapse them by loaded message id.
    pub(super) fn next_reload(&mut self) -> Option<Action> {
        if self.busy || self.reloading {
            return None;
        }
        let place = self.active.as_ref()?.place;
        while let Some(id) = self.pending.pop_front() {
            if self.rows.iter().any(|row| row.id == id) {
                self.reloading = true;
                return Some(Action::Reload(place, id));
            }
        }
        None
    }

    pub fn apply(&mut self, change: Change) -> Option<Action> {
        match change {
            Change::Badges(badges) => {
                self.badges = badges;
                return None;
            }
            Change::Live(place, row) => {
                if self.active.as_ref().is_some_and(|t| t.place == place) {
                    self.insert(row, false);
                    self.expire();
                }
                return None;
            }
            Change::Invalidated(place, id) => {
                if self.active.as_ref().is_some_and(|t| t.place == place)
                    && self.pending.len() < MAX_ROWS
                    && !self.pending.contains(&id)
                    && self.rows.iter().any(|row| row.id == id)
                {
                    self.pending.push_back(id);
                }
                return None;
            }
            Change::ReloadFailed(place) => {
                self.reloading = false;
                if self.active.as_ref().is_some_and(|t| t.place == place) && !self.error {
                    self.warn("Live update failed. F5 to refresh.");
                }
                return None;
            }
            Change::Reloaded(place, id, row) => {
                self.reloading = false;
                if self.active.as_ref().is_some_and(|t| t.place == place)
                    && let Some(original) = self.rows.iter().find(|row| row.id == id)
                {
                    let Some(row) = row else {
                        return self.apply(Change::Removed(vec![id]));
                    };
                    if row.id != id {
                        return None;
                    }
                    if self.editing == Some(id) && original.editable != row.editable {
                        self.warn(
                            "This message changed elsewhere. Check it before saving your edit.",
                        );
                    }
                    self.insert(row, false);
                    self.expire();
                }
                return None;
            }
            Change::Removed(ids) => {
                let wanted = self.selected_id();
                self.rows.retain(|m| !ids.contains(&m.id));
                self.restore_selection(wanted);
                if self.editing.is_some_and(|id| ids.contains(&id)) {
                    self.clear_draft();
                    self.warn("The message being edited is gone.");
                }
                return None;
            }
            Change::Online => {
                self.online = true;
                // Re-read once after subscribing or reconnecting to cover the
                // gap between fetching the snapshot and receiving live events.
                if self.active.is_some() && !self.busy {
                    if !self.newer
                        && self.row + 1 >= self.rows.len()
                        && self.focus == Pane::Write
                        && self.picker.is_none()
                    {
                        return Some(Action::History(None));
                    }
                    // Keep the reader's place. A later Down fills the gap.
                    self.newer = true;
                }
                return None;
            }
            Change::Offline => {
                self.online = false;
                return None;
            }
            _ => {}
        }
        self.busy = false;
        self.error = false;
        self.notice.clear();
        match change {
            Change::Started(servers, start) => {
                self.servers = servers;
                self.server = self.server.min(self.servers.len().saturating_sub(1));
                if let Some(t) = start {
                    return self.open(t);
                }
                self.focus = Pane::Servers;
            }
            Change::Channels(key, items) => {
                let previous = self.channels.get(self.channel).map(|t| t.place);
                self.browsing = key;
                self.channels = items;
                self.channel = self
                    .channels
                    .iter()
                    .position(|t| Some(t.place) == previous)
                    .or_else(|| {
                        self.channels
                            .iter()
                            .position(|t| self.active.as_ref().is_some_and(|a| t.place == a.place))
                    })
                    .unwrap_or(0);
                self.focus = Pane::Channels;
                if self.channels.is_empty() {
                    self.notice = "No text conversations here.".into();
                }
            }
            Change::Opened(target, rows) => {
                if self.active.as_ref().and_then(|a| a.server.as_ref()) != target.server.as_ref() {
                    self.online = false;
                }
                self.more = rows.len() >= PAGE;
                self.newer = false;
                self.pending.clear();
                self.unread = None;
                self.revealed = None;
                self.drawer_from = None;
                self.rows = rows;
                self.row = self.rows.len().saturating_sub(1);
                self.back = if matches!(target.place, Place::Thread(_)) {
                    self.active.take()
                } else {
                    None
                };
                self.active = Some(target);
                self.focus = Pane::Write;
                self.members.clear();
                self.member_cursor = None;
            }
            Change::History(rows, true) => self.merge_page(rows, true),
            Change::Newer(rows) => self.merge_page(rows, false),
            Change::History(rows, false) => {
                self.more = rows.len() >= PAGE;
                self.newer = false;
                self.unread = None;
                self.revealed = None;
                self.row = rows.len().saturating_sub(1);
                self.rows = rows;
            }
            Change::Unread(rows, count, more) => {
                self.unread = rows.first().map(|r| (r.id, count, more));
                self.more = true;
                self.newer = rows.len() >= PAGE;
                self.rows = rows;
                self.row = 0;
                self.focus = Pane::Messages;
                self.revealed = None;
            }
            Change::CaughtUp => self.notice = "No unread messages here.".into(),
            Change::Sent(row) => {
                self.clear_draft();
                if self.newer {
                    return Some(Action::History(None));
                }
                self.insert(row, true);
                self.notice = "Sent".into();
            }
            Change::Edited(row) => {
                self.clear_draft();
                self.insert(row, false);
                self.notice = "Edited".into();
            }
            Change::Members(members, cursor, append) => {
                if !append {
                    self.members.clear();
                }
                self.member = self.members.len();
                self.members.extend(members);
                self.member = self.member.min(self.members.len().saturating_sub(1));
                self.member_cursor = cursor;
                let marks = look_alikes(
                    &self
                        .members
                        .iter()
                        .map(|m| m.label.as_str())
                        .collect::<Vec<_>>(),
                );
                for (member, marked) in self.members.iter_mut().zip(marks) {
                    member.similar = marked;
                }
                self.focus = Pane::Members;
            }
            Change::Failed(exit) => self.warn(match exit {
                Exit::SignIn => "Sign in again.",
                Exit::NeedsApp | Exit::Refused => {
                    "Access refused. Check permissions and your encryption device."
                }
                Exit::Missing => "Conversation unavailable.",
                Exit::Busy => "Please wait before trying again.",
                Exit::UnknownOutcome | Exit::Unreachable => {
                    "No confirmation. Refresh before retrying."
                }
                _ => "Could not finish. Press F5 to refresh.",
            }),
            _ => unreachable!(),
        }
        self.expire();
        None
    }

    pub fn expire(&mut self) -> bool {
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return false;
        };
        let n = self.rows.len();
        let wanted = self.selected_id();
        let now = now.as_secs() as i64;
        let expired_edit = self.edit_expires.is_some_and(|expiry| expiry <= now);
        if expired_edit {
            self.clear_draft();
            self.warn("The message being edited expired.");
        }
        self.rows
            .retain(|r| r.expires.is_none_or(|expiry| expiry > now));
        if n != self.rows.len() {
            self.restore_selection(wanted);
        }
        expired_edit || n != self.rows.len()
    }

    pub(super) fn open(&mut self, t: Target) -> Option<Action> {
        if self.composing() && self.active.as_ref().is_some_and(|a| a.place != t.place) {
            self.warn("Finish your draft or clear it with Ctrl+D.");
            self.focus = Pane::Write;
            return None;
        }
        if t.sensitive {
            self.confirm = Some(t);
            return None;
        }
        Some(Action::Open(t))
    }

    pub(super) fn select(&mut self) -> Option<Action> {
        match self.focus {
            Pane::Servers => Some(Action::Browse(self.servers.get(self.server)?.key.clone())),
            Pane::Channels => self.open(self.channels.get(self.channel)?.clone()),
            Pane::Messages => {
                if let Some(row) = self.rows.get(self.row).filter(|r| r.can_reveal()) {
                    self.revealed = (self.revealed != Some(row.id)).then_some(row.id);
                } else {
                    self.focus = Pane::Write;
                }
                None
            }
            Pane::Members => {
                self.focus = Pane::Messages;
                None
            }
            Pane::Write => {
                if self.draft.trim().is_empty() {
                    return None;
                }
                if !safe_draft(&self.draft) {
                    self.warn("This looks like a credential. Message withheld.");
                    return None;
                }
                if let Some(id) = self.editing {
                    return Some(Action::Edit(
                        self.active.as_ref()?.place,
                        id,
                        self.draft.clone(),
                    ));
                }
                if self.reply.is_none()
                    && !self.pasted
                    && self.draft.starts_with("s/")
                    && let Some((old, new)) = self.draft[2..].split_once('/')
                    && !old.is_empty()
                    && !new.contains('/')
                {
                    if self.newer {
                        self.warn("Go to the latest messages first.");
                        return None;
                    }
                    let Some((id, expires, original)) = self
                        .rows
                        .iter()
                        .rev()
                        .find_map(|r| r.editable.as_ref().map(|s| (r.id, r.expires, s)))
                    else {
                        self.warn("No editable message here.");
                        return None;
                    };
                    if !original.contains(old) {
                        self.warn("No match in your last message.");
                        return None;
                    }
                    let replacement = Zeroizing::new(original.replacen(old, new, 1));
                    if replacement.len() > MAX_DRAFT || !safe_draft(&replacement) {
                        self.warn("Cannot insert this replacement.");
                        return None;
                    }
                    self.draft = replacement;
                    self.editing = Some(id);
                    self.edit_expires = expires;
                    self.notice = "Review edit. Enter saves. Ctrl+D cancels.".into();
                    return None;
                }
                Some(Action::Send(
                    self.active.as_ref()?.place,
                    self.draft.clone(),
                    self.reply,
                ))
            }
        }
    }

    pub(super) fn type_text(&mut self, s: &str) {
        if self.draft.len() + s.len() > MAX_DRAFT {
            self.warn("Draft too long.");
            return;
        }
        self.draft.push_str(s);
    }
}
