//! Keyboard and pointer bindings share the same commands. Menu entries capture
//! the message id so a live update cannot redirect an action to a different row.
use super::{
    Action, App, Place,
    model::{Pane, Target, name},
};
use crossterm::event::{
    Event, KeyCode as Key, KeyEvent, KeyEventKind, KeyModifiers as Mods, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::layout::Rect;
use unicode_segmentation::UnicodeSegmentation;
use zeroize::Zeroizing;

const KEYS: &[&str] = &[
    "Arrows / wheel   Move selection",
    "Home / End   First / last",
    "PgUp / PgDn   Page through a list",
    "Tab / Shift+Tab   Change pane",
    "Enter   Open / compose / send",
    "Shift+Enter / Ctrl+J   New line",
    "Ctrl+D   Clear draft or cancel edit",
    "Up in empty draft   Edit last post",
    "s/old/new   Preview last post edit",
    ". / Menu / F10 / right-click   Menu",
    "Ctrl+K / F1   Search palette",
    "* servers   # channels   @ people",
    "> actions   / settings   ! unread",
    "? shortcuts   $ accounts",
    "Alt+A / F2   Switch account",
    "Alt+M / F3   Toggle members",
    "Ctrl+O / F4   Toggle drawer",
    "Alt+1..9   Browse server",
    "F5   Refresh current pane",
    "Ctrl+T / Alt+T   Open thread",
    "Ctrl+U / Alt+U   Jump to unread",
    "r   Reply to selected message",
    "v   Read full message",
    "Enter on spoiler   Reveal / hide",
    "[n]   Unread chats on each server",
    "[n]   Unread posts in each chat",
    "n+   At least n unread",
    "Esc   Back / close",
    "?   Help outside composer",
    "q   Quit outside composer",
    "Ctrl+C   Quit anywhere",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Palette,
    Menu,
    Accounts,
    Help,
}

#[derive(Clone, Copy)]
enum MessageOp {
    Read,
    Thread,
    Reveal,
    Reply,
    Edit,
}

#[derive(Clone, Copy)]
enum Command {
    Pick(Pane, usize),
    Message(i64, MessageOp),
    Menu(Kind),
    Switch(usize),
    Mention(usize),
    Focus(Pane),
    Drawer,
    Members,
    Unread,
    Refresh,
    Streamer,
    NewLine,
    Submit,
    Clear,
    Back,
    Quit,
    Close,
}

pub struct Item {
    pub prefix: char,
    pub label: String,
    pub unread: Option<String>,
    command: Command,
}

pub struct Picker {
    pub kind: Kind,
    pub query: Zeroizing<String>,
    pub selected: usize,
    pub hits: Vec<(Rect, usize)>,
    pub items: Vec<Item>,
}

impl Picker {
    pub fn results(&self) -> Vec<&Item> {
        let query = self.query.trim_start();
        let prefix = query
            .chars()
            .next()
            .filter(|c| self.kind == Kind::Palette && "*#@>!/?$".contains(*c));
        let query = query[prefix.map_or(0, char::len_utf8)..]
            .trim()
            .to_lowercase();
        self.items
            .iter()
            .filter(|item| {
                let visible = match prefix {
                    Some('>') => matches!(item.prefix, '>' | '!' | '/'),
                    Some('!') => item.prefix == '!' || item.unread.is_some(),
                    Some(p) => p == item.prefix,
                    None => self.kind != Kind::Palette || !matches!(item.prefix, '?' | '$'),
                };
                visible && (query.is_empty() || item.label.to_lowercase().contains(&query))
            })
            .collect()
    }

    fn shift(&mut self, by: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(by)
            .min(self.results().len().saturating_sub(1));
    }

    fn input(&mut self, event: Event, page: isize) -> Option<Command> {
        match event {
            Event::Mouse(m) => match m.kind {
                MouseEventKind::ScrollUp => self.shift(-1),
                MouseEventKind::ScrollDown => self.shift(1),
                MouseEventKind::Down(MouseButton::Left) => {
                    self.selected = self
                        .hits
                        .iter()
                        .find(|(r, _)| r.contains((m.column, m.row).into()))?
                        .1;
                    return Some(self.results().get(self.selected)?.command);
                }
                _ => {}
            },
            Event::Key(key) => match key.code {
                Key::Esc => return Some(Command::Close),
                Key::Enter if key.modifiers.is_empty() => {
                    return Some(self.results().get(self.selected)?.command);
                }
                Key::Up => self.shift(-1),
                Key::Down => self.shift(1),
                Key::PageUp => self.shift(-page),
                Key::PageDown => self.shift(page),
                Key::Home => self.selected = 0,
                Key::End => self.shift(isize::MAX),
                Key::Tab if self.kind == Kind::Palette => {
                    self.query.clear();
                    self.query.push('>');
                    self.selected = 0;
                }
                Key::Char(c)
                    if !key.modifiers.intersects(Mods::CONTROL | Mods::ALT)
                        && self.query.len() < 256 =>
                {
                    self.query.push(c);
                    self.selected = 0;
                }
                Key::Backspace => {
                    self.query.pop();
                    self.selected = 0;
                }
                _ => {}
            },
            _ => {}
        }
        None
    }
}

impl App {
    fn picker(&mut self, kind: Kind) {
        let mut items = vec![];
        let mut add = |prefix, label: &str, command| {
            // Freeze the results while the picker is open. A live count
            // changing under Enter must not redirect it to another row.
            let unread = match command {
                Command::Pick(Pane::Servers, i) if prefix == '*' => {
                    self.badges.server(self.servers[i].key.as_deref())
                }
                Command::Pick(Pane::Channels, i) if matches!(prefix, '#' | '@') => {
                    self.badges.conversation(&self.channels[i])
                }
                _ => None,
            };
            items.push(Item {
                prefix,
                label: label.into(),
                unread,
                command,
            });
        };
        if kind == Kind::Palette {
            for (i, s) in self.servers.iter().enumerate() {
                add('*', &s.label, Command::Pick(Pane::Servers, i));
            }
            for (i, t) in self.channels.iter().enumerate() {
                let prefix = if matches!(t.place, Place::Dm(_)) {
                    '@'
                } else {
                    '#'
                };
                add(prefix, &t.label, Command::Pick(Pane::Channels, i));
            }
            for (i, m) in self.members.iter().enumerate() {
                let risk = if m.similar { "(?) " } else { "" };
                add(
                    '@',
                    &format!("{risk}{}", m.label),
                    Command::Pick(Pane::Members, i),
                );
            }
            if !self
                .channels
                .iter()
                .any(|t| matches!(t.place, Place::Dm(_)))
                && let Some(i) = self.servers.iter().position(|s| s.key.is_none())
            {
                add(
                    '@',
                    "Browse direct messages",
                    Command::Pick(Pane::Servers, i),
                );
            }
            if let Some(server) = self.active.as_ref().and_then(|t| t.server.as_ref()) {
                if self.members.is_empty() {
                    add('@', "Browse members", Command::Members);
                }
                if self.browsing.as_ref() != Some(server)
                    && let Some(i) = self
                        .servers
                        .iter()
                        .position(|s| s.key.as_ref() == Some(server))
                {
                    add('#', "Browse channels", Command::Pick(Pane::Servers, i));
                }
            }
        }
        if matches!(kind, Kind::Palette | Kind::Menu) {
            if kind == Kind::Menu {
                match self.focus {
                    Pane::Servers if !self.servers.is_empty() => add(
                        '>',
                        "Browse conversations",
                        Command::Pick(Pane::Servers, self.server),
                    ),
                    Pane::Channels if !self.channels.is_empty() => add(
                        '>',
                        "Open conversation",
                        Command::Pick(Pane::Channels, self.channel),
                    ),
                    _ => {}
                }
            }
            if self.focus == Pane::Members && !self.members.is_empty() && !self.hidden {
                add(
                    '>',
                    "Mention in conversation",
                    Command::Mention(self.member),
                );
            }
            if matches!(self.focus, Pane::Messages | Pane::Write)
                && let Some(row) = self.rows.get(self.row)
            {
                let id = row.id;
                let message = |op| Command::Message(id, op);
                if self.editing.is_none() {
                    add('>', &format!("Reply to #{id}"), message(MessageOp::Reply));
                }
                if row.editable.is_some() && !self.composing() {
                    add(
                        '>',
                        &format!("Edit message #{id}"),
                        message(MessageOp::Edit),
                    );
                }
                if row.can_reveal() {
                    add(
                        '>',
                        if self.revealed == Some(id) {
                            "Hide spoiler"
                        } else {
                            "Reveal spoiler"
                        },
                        message(MessageOp::Reveal),
                    );
                }
                add(
                    '>',
                    &format!("Read full message #{id}"),
                    message(MessageOp::Read),
                );
                if !self.in_thread() {
                    add(
                        '>',
                        &format!("Open thread #{id}"),
                        message(MessageOp::Thread),
                    );
                }
            }
            if self.active.is_some() {
                if !self.in_thread() {
                    add('!', "Jump to unread", Command::Unread);
                }
                add('>', "Compose message", Command::Focus(Pane::Write));
                add('>', "Show messages", Command::Focus(Pane::Messages));
                if self.focus == Pane::Write {
                    add('>', "Insert new line", Command::NewLine);
                    if !self.draft.trim().is_empty() {
                        add(
                            '>',
                            if self.editing.is_some() {
                                "Save edit"
                            } else {
                                "Send message"
                            },
                            Command::Submit,
                        );
                    }
                }
                if self.composing() {
                    add('>', "Discard draft (danger)", Command::Clear);
                }
                if self.active.as_ref().is_some_and(|t| t.server.is_some()) {
                    add('>', "Toggle members", Command::Members);
                }
            }
            add('>', "Refresh pane", Command::Refresh);
            add('>', "Toggle server drawer", Command::Drawer);
            add('>', "Switch accounts", Command::Menu(Kind::Accounts));
            add(
                '/',
                if self.hidden {
                    "Turn streamer mode off"
                } else {
                    "Turn streamer mode on"
                },
                Command::Streamer,
            );
            add('>', "Keyboard shortcuts", Command::Menu(Kind::Help));
            if kind == Kind::Menu {
                add('>', "Search palette", Command::Menu(Kind::Palette));
            }
            add('>', "Back", Command::Back);
            add(
                '>',
                if self.composing() {
                    "Quit and discard draft (danger)"
                } else {
                    "Quit"
                },
                Command::Quit,
            );
        }
        if matches!(kind, Kind::Accounts | Kind::Palette) {
            add('$', &format!("(shown) {}", self.account), Command::Close);
            if !self.hidden {
                for (i, id) in self.accounts.iter().enumerate() {
                    add('$', &name(id), Command::Switch(i));
                }
            }
        }
        if matches!(kind, Kind::Help | Kind::Palette) {
            for s in KEYS {
                add('?', s, Command::Close);
            }
        }
        self.picker = Some(Picker {
            kind,
            query: Zeroizing::new(String::new()),
            selected: 0,
            hits: vec![],
            items,
        });
    }

    fn in_thread(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|t| matches!(t.place, Place::Thread(_)))
    }

    fn members(&mut self, more: bool) -> Option<Action> {
        let Some(server) = self.active.as_ref().and_then(|t| t.server.clone()) else {
            self.warn("Open a server channel for members.");
            return None;
        };
        if more && self.members.len() >= 2000 {
            self.warn("Member list limit reached.");
            return None;
        }
        Some(Action::Members(
            server,
            if more {
                Some(self.member_cursor.clone()?)
            } else {
                None
            },
        ))
    }

    fn message(&mut self, id: i64, op: MessageOp) -> Option<Action> {
        let Some(index) = self.rows.iter().position(|m| m.id == id) else {
            self.warn("Message is no longer available.");
            return None;
        };
        self.row = index;
        self.focus = Pane::Messages;
        match op {
            MessageOp::Read => self.reader = Some(0),
            MessageOp::Reveal if self.rows[index].can_reveal() => return self.select(),
            MessageOp::Thread if !self.in_thread() => {
                return self.open(Target {
                    place: Place::Thread(id),
                    server: self.active.as_ref()?.server.clone(),
                    label: format!("Thread {id}"),
                    sensitive: false,
                });
            }
            MessageOp::Reply if self.editing.is_none() => {
                self.reply = Some(id);
                self.focus = Pane::Write;
            }
            MessageOp::Edit if !self.composing() => {
                let Some(original) = self.rows[index].editable.clone() else {
                    self.warn("This message can no longer be edited.");
                    return None;
                };
                self.draft = original;
                self.editing = Some(id);
                self.edit_expires = self.rows[index].expires;
                self.focus = Pane::Write;
            }
            _ => self.warn("Action no longer available."),
        }
        None
    }

    fn highlight(&mut self, pane: Pane, index: usize) {
        self.focus = pane;
        match pane {
            Pane::Servers => self.server = index,
            Pane::Channels => self.channel = index,
            Pane::Members => self.member = index,
            Pane::Messages => self.row = index,
            Pane::Write => {}
        }
    }

    fn run(&mut self, command: Command) -> Option<Action> {
        match command {
            Command::Menu(kind) => self.picker(kind),
            Command::Close => {}
            Command::Pick(pane, i) => {
                self.highlight(pane, i);
                if pane != Pane::Members {
                    return self.select();
                }
            }
            Command::Message(id, op) => return self.message(id, op),
            Command::Focus(pane) => self.focus = pane,
            Command::Members if self.focus == Pane::Members => self.focus = Pane::Messages,
            Command::Members => return self.members(false),
            Command::Unread if self.active.is_some() && !self.in_thread() => {
                return Some(Action::Unread);
            }
            Command::Unread => self.warn("Open a channel or DM for unread."),
            Command::Switch(i) => {
                if self.composing() {
                    self.focus = Pane::Write;
                    self.warn("Finish or clear your draft first.");
                } else if !self.hidden {
                    return Some(Action::Switch(self.accounts.get(i)?.clone()));
                }
            }
            Command::Mention(i) => {
                let user = &self.members.get(i)?.username;
                if self.hidden || name(user) != *user || user.contains(char::is_whitespace) {
                    self.warn("Cannot insert this username.");
                } else {
                    let mention = format!("@{user} ");
                    self.focus = Pane::Write;
                    self.type_text(&mention);
                }
            }
            Command::Drawer => {
                if matches!(self.focus, Pane::Servers | Pane::Channels) && self.active.is_some() {
                    self.focus = self.drawer_from.take().unwrap_or(Pane::Messages);
                } else {
                    if self.active.is_some() {
                        self.drawer_from = Some(self.focus);
                    }
                    self.focus = Pane::Servers;
                }
            }
            Command::Back => match self.focus {
                Pane::Write if self.editing.is_some() => self.clear_draft(),
                Pane::Write if self.reply.is_some() => self.reply = None,
                Pane::Write | Pane::Members => self.focus = Pane::Messages,
                Pane::Messages if self.back.is_some() => return self.open(self.back.clone()?),
                Pane::Servers if self.active.is_some() => {
                    self.focus = self.drawer_from.take().unwrap_or(Pane::Messages)
                }
                Pane::Servers => return Some(Action::Exit),
                _ => self.focus = Pane::Servers,
            },
            Command::Refresh => match self.focus {
                Pane::Servers => return Some(Action::Start(None)),
                Pane::Channels => return Some(Action::Browse(self.browsing.clone())),
                Pane::Members => return self.members(false),
                _ => return Some(Action::History(None)),
            },
            Command::Streamer => self.hidden = !self.hidden,
            Command::NewLine => self.type_text("\n"),
            Command::Clear => self.clear_draft(),
            Command::Submit => return self.select(),
            Command::Quit => return Some(Action::Exit),
        }
        None
    }

    fn shift(&mut self, by: isize) -> Option<Action> {
        let (at, count) = match self.focus {
            Pane::Servers => (&mut self.server, self.servers.len()),
            Pane::Channels => (&mut self.channel, self.channels.len()),
            Pane::Members => {
                if by > 0 && self.member + 1 >= self.members.len() {
                    return self.members(true);
                }
                (&mut self.member, self.members.len())
            }
            Pane::Write | Pane::Messages => {
                self.focus = Pane::Messages;
                if self.row == 0 && by < 0 && self.more {
                    return Some(Action::History(Some(self.rows.first()?.id)));
                }
                if self.row + 1 >= self.rows.len() && by > 0 && self.newer {
                    return Some(Action::Newer(self.rows.last()?.id));
                }
                (&mut self.row, self.rows.len())
            }
        };
        *at = at.saturating_add_signed(by).min(count.saturating_sub(1));
        None
    }

    fn mouse(&mut self, m: MouseEvent) -> Option<Action> {
        let (_, pane, i) = self
            .hits
            .iter()
            .find(|(r, _, _)| r.contains((m.column, m.row).into()))
            .copied()?;
        match m.kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                self.focus = pane;
                self.shift(if m.kind == MouseEventKind::ScrollUp {
                    -1
                } else {
                    1
                })
            }
            MouseEventKind::Down(button @ (MouseButton::Left | MouseButton::Right)) => {
                self.highlight(pane, i);
                if button == MouseButton::Right {
                    self.picker(Kind::Menu);
                } else if matches!(pane, Pane::Servers | Pane::Channels) {
                    return self.select();
                }
                None
            }
            _ => None,
        }
    }

    fn key(&mut self, key: KeyEvent) -> Option<Action> {
        let ctrl = key.modifiers.contains(Mods::CONTROL);
        let alt = key.modifiers.contains(Mods::ALT);
        let plain = !ctrl && !alt;
        let writing = self.focus == Pane::Write;
        let command = match key.code {
            Key::Char('q') if plain && !writing => Command::Quit,
            Key::Esc => Command::Back,
            Key::Char('?') if plain && !writing => Command::Menu(Kind::Help),
            Key::Char('.') if plain && !writing => Command::Menu(Kind::Menu),
            Key::F(10) | Key::Menu => Command::Menu(Kind::Menu),
            Key::Char('k') if ctrl => Command::Menu(Kind::Palette),
            Key::F(1) => Command::Menu(Kind::Palette),
            Key::Char('a') if alt => Command::Menu(Kind::Accounts),
            Key::F(2) => Command::Menu(Kind::Accounts),
            Key::Char('m') if alt => Command::Members,
            Key::F(3) => Command::Members,
            Key::Char('o') if ctrl => Command::Drawer,
            Key::F(4) => Command::Drawer,
            Key::F(5) => Command::Refresh,
            Key::Char('u') if ctrl || alt => Command::Unread,
            Key::Char('t') if (ctrl || alt) && self.focus == Pane::Messages => {
                Command::Message(self.rows.get(self.row)?.id, MessageOp::Thread)
            }
            Key::Char('r') if plain && self.focus == Pane::Messages => {
                Command::Message(self.rows.get(self.row)?.id, MessageOp::Reply)
            }
            Key::Char('v') if plain && self.focus == Pane::Messages => {
                Command::Message(self.rows.get(self.row)?.id, MessageOp::Read)
            }
            Key::Char(c @ '1'..='9') if alt => {
                let (i, _) = self
                    .servers
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.key.is_some())
                    .nth(c as usize - '1' as usize)?;
                Command::Pick(Pane::Servers, i)
            }
            Key::Tab | Key::BackTab => {
                let mut choices = vec![Pane::Servers];
                if !self.channels.is_empty() {
                    choices.push(Pane::Channels);
                }
                if self.active.is_some() {
                    choices.extend([Pane::Messages, Pane::Write]);
                }
                if self.focus == Pane::Members {
                    choices.push(Pane::Members);
                }
                let n = choices.len();
                let here = choices.iter().position(|p| *p == self.focus).unwrap_or(0);
                let back = key.code == Key::BackTab || key.modifiers.contains(Mods::SHIFT);
                Command::Focus(choices[(here + if back { n - 1 } else { 1 }) % n])
            }
            Key::Up if writing && !self.composing() && !self.newer => {
                let Some(row) = self.rows.iter().rev().find(|r| r.editable.is_some()) else {
                    return self.shift(-1);
                };
                Command::Message(row.id, MessageOp::Edit)
            }
            Key::Up => return self.shift(-1),
            Key::Down => return self.shift(1),
            Key::PageUp => return self.shift(-(self.page_size as isize)),
            Key::PageDown => return self.shift(self.page_size as isize),
            Key::Home => return self.shift(isize::MIN),
            Key::End if self.newer && matches!(self.focus, Pane::Write | Pane::Messages) => {
                return Some(Action::History(None));
            }
            Key::End => return self.shift(isize::MAX),
            Key::Enter if writing && key.modifiers == Mods::SHIFT => Command::NewLine,
            Key::Enter if key.modifiers.is_empty() => Command::Submit,
            Key::Char('j') if ctrl && writing => Command::NewLine,
            Key::Char('d') if ctrl && writing => Command::Clear,
            Key::Backspace if writing => {
                if let Some((i, _)) = self.draft.grapheme_indices(true).next_back() {
                    self.draft.truncate(i);
                }
                return None;
            }
            Key::Char(c) if plain && writing => {
                self.type_text(c.encode_utf8(&mut [0; 4]));
                return None;
            }
            _ => return None,
        };
        self.run(command)
    }

    pub fn input(&mut self, ev: Event) -> Option<Action> {
        if let Event::Key(k) = &ev {
            if k.kind == KeyEventKind::Release
                || (k.kind == KeyEventKind::Repeat && matches!(k.code, Key::Enter | Key::Esc))
            {
                return None;
            }
            if k.modifiers.contains(Mods::CONTROL) && k.code == Key::Char('c') {
                return Some(Action::Exit);
            }
        }
        if self.busy
            || self.tiny
            || matches!(
                ev,
                Event::Resize(..) | Event::FocusLost | Event::FocusGained
            )
        {
            return None;
        }
        self.notice.clear();
        self.error = false;
        if self.confirm.is_some() {
            if let Event::Key(key) = ev {
                let target = self.confirm.take()?;
                if key.code == Key::Char('y')
                    && key.modifiers.is_empty()
                    && key.kind == KeyEventKind::Press
                {
                    return Some(Action::Open(target));
                }
            }
            return None;
        }
        if let Some(picker) = &mut self.picker {
            let command = picker.input(ev, self.page_size as isize)?;
            self.picker = None;
            let action = self.run(command);
            if self.focus != Pane::Messages {
                self.revealed = None;
            }
            return action;
        }
        if let Some(top) = self.reader {
            let page = self.page_size as isize;
            let by = match ev {
                Event::Mouse(m) if m.kind == MouseEventKind::ScrollDown => 1,
                Event::Mouse(m) if m.kind == MouseEventKind::ScrollUp => -1,
                Event::Key(k) => match k.code {
                    Key::Up => -1,
                    Key::Down => 1,
                    Key::PageUp => -page,
                    Key::PageDown => page,
                    Key::Home => isize::MIN,
                    Key::End => isize::MAX,
                    Key::Esc | Key::Enter => {
                        self.reader = None;
                        return None;
                    }
                    _ => return None,
                },
                _ => return None,
            };
            self.reader = Some(top.saturating_add_signed(by).min(self.reader_end));
            return None;
        }
        let action = match ev {
            Event::Paste(raw) => {
                let raw = Zeroizing::new(raw);
                if self.focus == Pane::Write {
                    let normalized = Zeroizing::new(raw.replace("\r\n", "\n").replace('\r', "\n"));
                    self.type_text(&normalized);
                    self.pasted = true;
                }
                None
            }
            Event::Mouse(m) => self.mouse(m),
            Event::Key(k) => self.key(k),
            _ => None,
        };
        if self.focus != Pane::Messages || self.rows.get(self.row).map(|r| r.id) != self.revealed {
            self.revealed = None;
        }
        action
    }
}
