//! Three-column navigation collapses to the focused pane on small terminals.
use super::{
    Theme,
    controls::Kind,
    model::{App, Pane, name, safe_draft},
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Paragraph},
};
use rchat_cli_core::clean::{Mode, text};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
use zeroize::Zeroizing;

pub struct Palette {
    base: Style,
    muted: Style,
    active: Style,
    heading: Style,
    error: Style,
}

impl Palette {
    pub fn new(theme: Theme, plain: bool) -> Self {
        // The default dark and light Material tokens in apps/web/app/globals.css.
        let light = match theme {
            Theme::Light => true,
            Theme::Dark => false,
            Theme::Auto => std::env::var("COLORFGBG")
                .ok()
                .and_then(|s| s.rsplit(';').next()?.parse::<u8>().ok())
                .is_some_and(|n| matches!(n, 7 | 15)),
        };
        let (surface, ink, muted, primary, error) = if light {
            (0xfef7ff, 0x1d1b20, 0x49454f, 0x6750a4, 0xb3261e)
        } else {
            (0x141218, 0xe6e0e9, 0xcac4d0, 0xd0bcff, 0xf2b8b5)
        };
        let style = |fg| {
            if plain {
                Style::default()
            } else {
                Style::default()
                    .bg(Color::from_u32(surface))
                    .fg(Color::from_u32(fg))
            }
        };
        Self {
            base: style(ink),
            muted: style(muted),
            active: style(primary).add_modifier(Modifier::REVERSED),
            heading: style(primary).add_modifier(Modifier::BOLD),
            error: style(error).add_modifier(Modifier::BOLD),
        }
    }
}

fn line(f: &mut Frame, area: Rect, s: &str, style: Style) {
    f.render_widget(Paragraph::new(s).style(style), area);
}

fn panel(f: &mut Frame, area: Rect, title: &str, style: Style) -> Rect {
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(style);
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

fn at(area: Rect, dy: u16) -> Rect {
    Rect::new(area.x, area.y + dy, area.width, 1)
}
fn window(selected: usize, len: usize, height: u16) -> usize {
    selected
        .saturating_sub(height as usize / 2)
        .min(len.saturating_sub(height as usize))
}

fn list(f: &mut Frame, app: &mut App, area: Rect, pane: Pane, p: &Palette) {
    let (title, selected, len) = match pane {
        Pane::Servers => ("Servers", app.server, app.servers.len()),
        Pane::Channels => (
            if app.browsing.is_some() {
                "Channels"
            } else {
                "Direct messages"
            },
            app.channel,
            app.channels.len(),
        ),
        Pane::Members => (
            if app.member_cursor.is_some() {
                "Members (more)"
            } else {
                "Members"
            },
            app.member,
            app.members.len(),
        ),
        _ => return,
    };
    let focus = app.focus == pane;
    let inside = panel(f, area, title, if focus { p.heading } else { p.muted });
    if focus {
        app.page_size = inside.height as usize;
    }
    if len == 0 && focus && !app.busy {
        line(f, inside, "No items", p.muted);
    }
    let first = window(selected, len, inside.height);
    for i in first..len.min(first + inside.height as usize) {
        let row = at(inside, (i - first) as u16);
        let raw = match pane {
            Pane::Servers if app.servers[i].key.is_none() => "DMs",
            Pane::Servers => app.shown(&app.servers[i].label),
            Pane::Channels => app.shown(&app.channels[i].label),
            Pane::Members => app.shown(&app.members[i].label),
            _ => unreachable!(),
        };
        let style = if selected == i && focus {
            p.active
        } else if selected == i {
            p.heading
        } else {
            p.base
        };
        let mark = if selected == i { ">" } else { " " };
        let risk = if pane == Pane::Members && app.members[i].similar && !app.hidden {
            "(?) "
        } else {
            ""
        };
        let mut label = row;
        let unread = match pane {
            Pane::Servers => app.badges.server(app.servers[i].key.as_deref()),
            Pane::Channels => app.badges.conversation(&app.channels[i]),
            _ => None,
        };
        if let Some(n) = unread {
            // Reserve the badge before clipping long or double-width names.
            let badge = format!("[{n}]");
            let width = (badge.len() as u16).min(row.width);
            label.width -= width;
            line(
                f,
                Rect::new(label.right(), row.y, width, 1),
                &badge,
                if selected == i && focus {
                    p.active
                } else {
                    p.heading
                },
            );
        }
        line(f, label, &format!("{mark} {risk}{raw}"), style);
        app.hits.push((row, pane, i));
    }
}

// Grapheme boundaries keep double-width glyphs and emoji together. Logical
// newlines are rendered as separate framed rows, never as terminal commands.
fn wrap(s: &str, cols: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    for part in s.split('\n') {
        let (mut from, mut width) = (0, 0);
        for (i, g) in part.grapheme_indices(true) {
            let w = g.width();
            if width > 0 && width + w > cols {
                lines.push(&part[from..i]);
                from = i;
                width = 0;
            }
            width += w;
        }
        lines.push(&part[from..]);
    }
    lines
}

fn timeline(f: &mut Frame, app: &mut App, area: Rect, p: &Palette) {
    let focus = app.focus == Pane::Messages;
    let inside = panel(
        f,
        area,
        "Messages (UTC)",
        if focus { p.heading } else { p.muted },
    );
    if app.active.is_none() {
        line(
            f,
            inside,
            "Select a server or DMs, then a conversation.\n\nUse arrows and Enter. Press ? for help.",
            p.muted,
        );
        return;
    }
    if app.rows.is_empty() {
        line(f, inside, "No messages yet.", p.muted);
        return;
    }
    // Reserve space for the selected row before including newer context.
    let cols = (inside.width - 2) as usize;
    let selected = app.row.min(app.rows.len() - 1);
    let mut last = selected;
    let mut used = 0;
    for (i, row) in app.rows.iter().enumerate().skip(selected) {
        let h = wrap(row.body(app.revealed == Some(row.id)), cols).len() + 1;
        if used + h > inside.height as usize {
            break;
        }
        used += h;
        last = i;
        if used * 2 >= inside.height as usize && selected > 0 {
            break;
        }
    }
    let mut bottom = inside.height;
    let mut visible = 0;
    for i in (0..=last).rev() {
        let m = &app.rows[i];
        let body = wrap(m.body(app.revealed == Some(m.id)), cols);
        let h = (body.len() + 1).min(inside.height as usize) as u16;
        if h > bottom {
            break;
        }
        bottom -= h;
        visible += 1;
        let row = at(inside, bottom);
        let focused = i == app.row && focus;
        let by = app.shown(&m.author);
        let unread = match app.unread {
            Some((id, count, more)) if id == m.id => {
                format!("[{count}{} new] ", if more { "+" } else { "" })
            }
            _ => String::new(),
        };
        let header = format!(
            "{} {unread}{}  {}  #{}",
            if focused { ">" } else { " " },
            m.time,
            by,
            m.id
        );
        line(f, row, &header, if focused { p.active } else { p.heading });
        for (j, s) in body.iter().take((h - 1) as usize).enumerate() {
            let cut = j + 2 == h as usize && body.len() >= h as usize;
            line(
                f,
                at(inside, bottom + 1 + j as u16),
                &format!("| {}", if cut { "(v to read full message)" } else { s }),
                p.base,
            );
        }
        app.hits
            .push((Rect::new(row.x, row.y, row.width, h), Pane::Messages, i));
        if bottom < 2 {
            break;
        }
    }
    if matches!(app.focus, Pane::Messages | Pane::Write) {
        app.page_size = visible.max(1);
    }
}

fn editor(f: &mut Frame, app: &mut App, area: Rect, p: &Palette) {
    let focused = app.focus == Pane::Write;
    let title = match (app.editing, app.reply) {
        (Some(id), _) => format!("Edit #{id} (Esc cancels)"),
        (_, Some(id)) => format!("Reply to #{id} (Esc cancels)"),
        _ if app.active.is_some() => "Message".into(),
        _ => "Open a conversation to write".into(),
    };
    let rect = panel(f, area, &title, if focused { p.heading } else { p.muted });
    if app.active.is_none() {
        return;
    }
    app.hits.push((rect, Pane::Write, 0));
    let protected = !safe_draft(&app.draft);
    let shown = Zeroizing::new(if protected {
        "[credential withheld]".to_owned()
    } else {
        text(&app.draft, Mode::Message).replace('\t', "    ")
    });
    let lines = wrap(&shown, (rect.width - 1) as usize);
    let head = lines.len().saturating_sub(rect.height as usize);
    for (i, s) in lines[head..].iter().enumerate() {
        let row = at(rect, i as u16);
        line(f, row, s, p.base);
        if focused && !app.busy && head + i + 1 == lines.len() {
            f.set_cursor_position((row.x + (s.width() as u16).min(row.width - 1), row.y));
        }
    }
}

fn overlay(f: &mut Frame, app: &mut App, area: Rect, p: &Palette) -> bool {
    if let Some(top) = app.reader
        && let Some(row) = app.rows.get(app.row)
    {
        let title = format!("Message #{}  {}", row.id, app.shown(&row.author));
        let rect = panel(f, area, &title, p.heading);
        let lines = wrap(
            row.body(app.revealed == Some(row.id)),
            (rect.width - 2) as usize,
        );
        app.page_size = rect.height as usize;
        app.reader_end = lines.len().saturating_sub(app.page_size);
        let top = top.min(app.reader_end);
        app.reader = Some(top);
        for (i, s) in lines.iter().skip(top).take(app.page_size).enumerate() {
            line(f, at(rect, i as u16), &format!("| {s}"), p.base);
        }
        return true;
    }
    if let Some(t) = &app.confirm {
        let rect = panel(f, area, "Sensitive channel", p.heading);
        line(
            f,
            rect,
            &format!(
                "{}\n\nOpen this sensitive channel?\ny to open, any other key to cancel.",
                app.shown(&t.label)
            ),
            p.base,
        );
        return true;
    }
    if let Some(picker) = &mut app.picker {
        let title = match picker.kind {
            Kind::Help => "Keyboard shortcuts",
            Kind::Accounts => "Accounts",
            Kind::Palette => "Palette   * # @ > ! / ? $",
            Kind::Menu => "Item menu",
        };
        let rect = panel(f, area, title, p.heading);
        let query = name(&picker.query);
        let results = picker.results();
        let count = results.len();
        let position = (picker.selected + 1).min(count);
        line(
            f,
            at(rect, 0),
            &format!("{position}/{count}  Find {query}"),
            p.heading,
        );
        let height = rect.height - 1;
        app.page_size = height as usize;
        let first = window(picker.selected, count, height);
        let mut hits = vec![];
        for (i, item) in results.iter().enumerate().skip(first).take(height as usize) {
            let rect = at(rect, 1 + (i - first) as u16);
            let focused = i == picker.selected;
            let mark = if focused { ">" } else { " " };
            let prefix = if picker.kind == Kind::Palette {
                item.prefix
            } else {
                ' '
            };
            let label = if app.hidden && "*#@$".contains(item.prefix) {
                "#####"
            } else {
                &item.label
            };
            let badge = item
                .unread
                .as_ref()
                .map_or_else(String::new, |n| format!("[{n}] "));
            line(
                f,
                rect,
                &format!("{mark}{prefix} {badge}{label}"),
                if focused { p.active } else { p.base },
            );
            hits.push((rect, i));
        }
        if count == 0 {
            line(f, at(rect, 1), "No matches", p.muted);
        }
        picker.hits = hits;
        return true;
    }
    false
}

fn hints(app: &App) -> (&'static str, &'static str) {
    if app.confirm.is_some() {
        return ("", "y open  Esc cancel  Ctrl+C quit");
    }
    if app.reader.is_some() {
        return ("Up/Down scroll  Home/End", "PgUp/PgDn page  Esc close");
    }
    if let Some(picker) = &app.picker {
        let hint = match picker.kind {
            Kind::Help => "Type to filter  Home/End  PgUp/PgDn",
            Kind::Accounts if app.hidden => "Turn off streamer mode to switch",
            Kind::Accounts => "Switch for this session only",
            Kind::Palette => "Tab actions  ? keys  # channels",
            Kind::Menu => "Type to filter  PgUp/PgDn page",
        };
        return (hint, "Arrows move  Enter select  Esc close");
    }
    let common = "Tab panes  ? help  Esc back  Ctrl+C quit";
    match app.focus {
        Pane::Write => (
            "F1 palette  F10 menu  Ctrl+J newline",
            if app.editing.is_some() {
                "Enter save  Esc cancel  Ctrl+C quit"
            } else {
                "Enter send  Esc back  Ctrl+C quit"
            },
        ),
        Pane::Messages if app.newer => ("Down newer  End latest  . menu", common),
        Pane::Messages => (". menu  r reply  v read  F1 palette", common),
        Pane::Members => (". menu  Down more  F3 close", common),
        _ => ("Enter open  . menu  F1 find  F2 users", common),
    }
}

pub fn draw(f: &mut Frame, app: &mut App, p: &Palette) {
    let area = f.area();
    app.hits.clear();
    f.render_widget(Block::default().style(p.base), area);
    app.tiny = area.width < 40 || area.height < 20;
    if app.tiny {
        line(f, area, "Make the window larger", p.heading);
        return;
    }
    let title = match &app.active {
        None => "Choose a conversation".to_owned(),
        Some(t) => match t.server.as_deref() {
            Some(key) => format!("{} {}", app.shown(&name(key)), app.shown(&t.label)),
            None => app.shown(&t.label).to_owned(),
        },
    };
    line(
        f,
        at(area, 0),
        &format!(
            "RChat   as {}   {}",
            app.shown(&app.account),
            if app.online { "Live" } else { "F5 refresh" }
        ),
        p.heading,
    );
    let title = match app.active.as_ref().and_then(|t| app.badges.conversation(t)) {
        Some(n) => format!("[{n} unread] {title}"),
        None => title,
    };
    line(f, at(area, 1), &title, p.base);
    let body = Rect::new(area.x, area.y + 2, area.width, area.height - 4);
    if !overlay(f, app, body, p) {
        let single = area.width < 80 || (app.focus == Pane::Members && area.width < 120);
        let mut main = body;
        if !single {
            let (rail, channels) = if area.width >= 120 {
                (20, 22)
            } else {
                (13, 20)
            };
            list(
                f,
                app,
                Rect::new(body.x, body.y, rail, body.height),
                Pane::Servers,
                p,
            );
            list(
                f,
                app,
                Rect::new(body.x + rail, body.y, channels, body.height),
                Pane::Channels,
                p,
            );
            main.x += rail + channels;
            main.width -= rail + channels;
            if app.focus == Pane::Members {
                main.width -= 21;
                list(
                    f,
                    app,
                    Rect::new(main.right(), main.y, 21, main.height),
                    Pane::Members,
                    p,
                );
            }
        }
        if single && matches!(app.focus, Pane::Servers | Pane::Channels | Pane::Members) {
            list(f, app, body, app.focus, p);
        } else {
            timeline(
                f,
                app,
                Rect::new(main.x, main.y, main.width, main.height - 5),
                p,
            );
            editor(
                f,
                app,
                Rect::new(main.x, main.bottom() - 5, main.width, 5),
                p,
            );
        }
    }
    let (hint, keys) = hints(app);
    let notice = if app.busy {
        "Working..."
    } else if app.notice.is_empty() {
        hint
    } else {
        &app.notice
    };
    line(
        f,
        at(area, area.height - 2),
        notice,
        if app.error { p.error } else { p.muted },
    );
    line(f, at(area, area.height - 1), keys, p.muted);
}
