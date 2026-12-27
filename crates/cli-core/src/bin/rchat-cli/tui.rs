//! Interactive chat. Only the front end owns the terminal. The client uses the
//! same authenticated requests, message validation and encryption as line mode.
use super::{
    Exit, LocalBook, Result, directory, interactive,
    messages::{Destination, Place},
    requests,
};
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, KeyboardEnhancementFlags, MouseEventKind, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    style::ResetColor,
    terminal::{self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{Terminal, backend::CrosstermBackend};
use rchat_cli_core::api;
use std::{
    env,
    io::{self, IsTerminal},
    path::PathBuf,
    time::Duration,
};
use tokio::sync::{mpsc, watch};

#[path = "tui/controls.rs"]
mod controls;
#[path = "tui/model.rs"]
mod model;
#[path = "tui/service.rs"]
mod service;
#[path = "tui/unreads.rs"]
mod unreads;
#[path = "tui/view.rs"]
mod view;
use model::{Action, App, Change};

#[derive(clap::Args, Default)]
pub(super) struct Args {
    /// Optional starting place, such as team#general, channel:4 or @alex.
    place: Option<String>,
    /// Terminal palette. NO_COLOR takes precedence.
    #[arg(long, value_enum, env = "RCHAT_CLI_TUI_THEME")]
    theme: Option<Theme>,
    /// Leave mouse handling to the terminal.
    #[arg(long)]
    no_mouse: bool,
    /// Hide names and addresses on screen.
    #[arg(long)]
    streamer: bool,
}

#[derive(Default, Clone, Copy, clap::ValueEnum)]
enum Theme {
    #[default]
    Auto,
    Dark,
    Light,
}

// Construct immediately after entering raw mode. Every setup step is fallible,
// including the first frame. Restore each mode independently on return or unwind.
struct Modes {
    mouse: bool,
    keyboard: bool,
}

impl Modes {
    fn enter(mouse: bool) -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut modes = Self {
            mouse,
            keyboard: false,
        };
        let mut out = io::stdout();
        execute!(out, EnterAlternateScreen, EnableBracketedPaste)?;
        if mouse {
            execute!(out, EnableMouseCapture)?;
        }
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            modes.keyboard = true;
            execute!(
                out,
                PushKeyboardEnhancementFlags(
                    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                )
            )?;
        }
        Ok(modes)
    }
}

impl Drop for Modes {
    fn drop(&mut self) {
        let mut out = io::stdout();
        if self.keyboard {
            let _ = execute!(out, PopKeyboardEnhancementFlags);
        }
        if self.mouse {
            let _ = execute!(out, DisableMouseCapture);
        }
        let _ = execute!(
            out,
            DisableBracketedPaste,
            ResetColor,
            Clear(ClearType::All)
        );
        let _ = execute!(out, LeaveAlternateScreen, Show);
        let _ = terminal::disable_raw_mode();
    }
}

pub(super) async fn run(
    args: Args,
    instance: Option<String>,
    account: Option<String>,
    data_dir: Option<PathBuf>,
    guest: bool,
) -> Result<()> {
    if !interactive() || !io::stdout().is_terminal() {
        eprintln!(
            "Full-screen chat needs an interactive terminal. Use read for a pipe or chat for line mode."
        );
        return Err(Exit::Usage);
    }
    if guest {
        eprintln!("Sign in to use full-screen chat.");
        return Err(Exit::SignIn);
    }
    let mut args = args;
    let prefs = rchat_cli_core::account::config::Preferences::load(&directory(data_dir.clone())?)?;
    if args.theme.is_none() {
        args.theme = Some(match prefs.get("tui.theme")?.as_str() {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => Theme::Auto,
        });
    }
    args.no_mouse = args.no_mouse || prefs.get("tui.mouse")? == "false";
    args.streamer = args.streamer || prefs.get("tui.streamer")? == "true";
    let mut address = args.place.as_deref().map(Destination::parse).transpose()?;
    let entry = api::entry(false, "send_channel_message").ok_or(Exit::Error)?;
    let (mut instance, mut account) = (instance, account);
    loop {
        let client = requests::connect_for(
            &entry,
            instance.as_deref(),
            account.as_deref(),
            data_dir.clone(),
            false,
            address.as_ref().and_then(Destination::url),
        )
        .await?;
        let user = client.account().await.map_err(requests::failure)?;
        let identity = format!(
            "{}@{}",
            user.username,
            client
                .origin()
                .trim_start_matches("https://")
                .trim_start_matches("http://")
        );
        let start = match address.take() {
            Some(a) => Some(a.resolve(&client, false).await?),
            None => None,
        };
        let mut app = App::new(&identity, args.streamer);
        if client.data_dir().is_some() {
            // Don't keep the book lock for the lifetime of the terminal, or
            // expose saved accounts when running under a personal token.
            if let Ok(book) = LocalBook::open(&directory(data_dir.clone())?) {
                app.accounts.extend(
                    book.list()
                        .into_iter()
                        .map(|(id, _)| id)
                        .filter(|id| id != &identity),
                );
            }
        }
        let mut source = service::Source::new(client);
        let result = display(&mut source, &mut app, start, &args).await;
        source.close().await;
        // Re-enter the normal account selection and unlock path outside raw mode.
        // Never replay a starting address or carry a draft or device across accounts.
        let Some(next) = result? else { return Ok(()) };
        instance = None;
        account = Some(next);
    }
}

async fn display(
    source: &mut service::Source,
    app: &mut App,
    start: Option<Place>,
    args: &Args,
) -> Result<Option<String>> {
    // At most one foreground request and one coalesced live update.
    let (actions, rx) = mpsc::channel(2);
    let (tx, mut changes) = mpsc::channel(16);
    let (visible, scopes) = watch::channel(Vec::new());
    let io_error = |_: io::Error| Exit::Error;
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let _modes = Modes::enter(!args.no_mouse).map_err(io_error)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout())).map_err(io_error)?;
    let worker = source.run(rx, tx, scopes);
    tokio::pin!(worker);
    let theme = view::Palette::new(
        args.theme.unwrap_or_default(),
        env::var_os("NO_COLOR").is_some() || env::var("TERM").as_deref() == Ok("dumb"),
    );
    let mut tick = tokio::time::interval(Duration::from_millis(24));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut refresh = tokio::time::interval(Duration::from_millis(500));
    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut redraw = true;
    let mut action = Some(Action::Start(start));
    loop {
        if let Some(command) = action.take() {
            match command {
                Action::Exit => return Ok(None),
                Action::Switch(id) => return Ok(Some(id)),
                _ => {}
            }
            if !matches!(command, Action::Reload(..)) {
                app.busy = true;
            }
            actions.try_send(command).map_err(|_| Exit::Error)?;
        }
        if redraw {
            terminal
                .draw(|frame| view::draw(frame, app, &theme))
                .map_err(io_error)?;
            visible.send_replace(app.visible_scopes());
            redraw = false;
        }
        tokio::select! {
            _ = &mut worker => return Err(Exit::Unreachable),
            _ = &mut stop => return Ok(None),
            _ = refresh.tick() => action = app.next_reload(),
            change = changes.recv() => {
                let change = change.ok_or(Exit::Error)?;
                if matches!(change, Change::Failed(_) | Change::ReloadFailed(_)) {
                    // A line-mode diagnostic may have reached stderr. Repaint
                    // without querying cursor position (unsupported on some PTYs).
                    let size = terminal.size().map_err(io_error)?;
                    terminal.resize(size.into()).map_err(io_error)?;
                }
                action = app.apply(change);
                redraw = true;
            }
            _ = tick.tick() => {
                // Motion and key releases can outnumber useful events. Drain a
                // bounded burst, then redraw before using another hit target.
                for _ in 0..32 {
                    if !event::poll(Duration::ZERO).map_err(io_error)? {
                        break;
                    }
                    let ev = event::read().map_err(io_error)?;
                    if matches!(&ev, Event::Key(k) if k.kind == KeyEventKind::Release)
                        || matches!(&ev, Event::Mouse(m) if matches!(m.kind, MouseEventKind::Moved | MouseEventKind::Up(_) | MouseEventKind::Drag(_))) {
                        continue;
                    }
                    action = app.input(ev);
                    redraw = true;
                    break;
                }
                redraw |= app.expire();
            }
        }
    }
}

#[cfg(test)]
#[path = "tui/tests.rs"]
mod tests;
