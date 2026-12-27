use super::{
    Action, App, Change, Exit, Place, Theme,
    model::{Pane, Row, Server, Target, mark_similar},
    service,
    unreads::Badges,
    view,
};
use crossterm::event::{Event, KeyCode as Key, KeyEvent, KeyModifiers as Mods};
use ratatui::{Terminal, backend::TestBackend};
use serde_json::json;

fn press(app: &mut App, code: Key) -> Option<Action> {
    app.input(Event::Key(KeyEvent::new(code, Mods::NONE)))
}

fn ctrl(app: &mut App, c: char) -> Option<Action> {
    app.input(Event::Key(KeyEvent::new(Key::Char(c), Mods::CONTROL)))
}

fn channel(id: i64) -> Target {
    Target {
        place: Place::Channel(id),
        server: Some("garden".into()),
        label: format!("#channel-{id}"),
        sensitive: false,
    }
}

fn row(id: i64) -> Row {
    Row::new(&json!({"id":id,"author":{"username":"alex","display_name":"Alex"},"content":format!("Post number {id}"),"created_at":13}), "rob").unwrap()
}

fn joined() -> App {
    let mut app = App::new("rob@chat.test", false);
    app.apply(Change::Started(
        vec![
            Server {
                key: None,
                label: "DMs".into(),
            },
            Server {
                key: Some("garden".into()),
                label: "Garden".into(),
            },
        ],
        None,
    ));
    app.apply(Change::Channels(
        Some("garden".into()),
        vec![channel(1), channel(2)],
    ));
    app.apply(Change::Opened(channel(1), vec![row(7), row(8)]));
    app
}

fn rendered(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| view::draw(f, app, &view::Palette::new(Theme::Dark, true)))
        .unwrap();
    terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect()
}

#[test]
fn responsive_panes_follow_the_focused_conversation() {
    let mut app = joined();
    let wide = rendered(&mut app, 125, 25);
    for line in [
        "rob@chat.test",
        "Garden",
        "#channel-1",
        "Post number 8",
        "Ctrl+C quit",
    ] {
        assert!(wide.contains(line), "{line}");
    }
    let narrow = rendered(&mut app, 40, 20);
    assert!(narrow.contains("Post number 8"));
    assert!(!narrow.contains("Garden"));
    ctrl(&mut app, 'o');
    assert!(rendered(&mut app, 40, 20).contains("Garden"));
    assert!(rendered(&mut app, 38, 19).contains("Make the window larger"));
    assert!(matches!(ctrl(&mut app, 'c'), Some(Action::Exit)));
}

#[test]
fn paste_never_sends_or_executes_commands_and_backspace_removes_a_grapheme() {
    let mut app = joined();
    assert!(app.input(Event::Paste("/quit\r\n🧑‍🚀".into())).is_none());
    press(&mut app, Key::Backspace);
    assert_eq!(app.draft.as_str(), "/quit\n");
    assert!(
        matches!(press(&mut app,Key::Enter),Some(Action::Send(Place::Channel(1),s,None)) if s.as_str()=="/quit\n")
    );
    app.apply(Change::Failed(Exit::Refused));
    assert_eq!(app.draft.as_str(), "/quit\n");
    app.apply(Change::Sent(row(9)));
    assert!(app.draft.is_empty());
}

#[test]
fn a_draft_stays_bound_to_its_destination() {
    let mut app = joined();
    press(&mut app, Key::Char('q'));
    press(&mut app, Key::BackTab);
    press(&mut app, Key::BackTab);
    assert_eq!(app.focus, Pane::Channels);
    press(&mut app, Key::Down);
    assert!(press(&mut app, Key::Enter).is_none());
    assert_eq!(app.focus, Pane::Write);
    assert!(app.error);
    assert!(matches!(
        press(&mut app, Key::Enter),
        Some(Action::Send(Place::Channel(1), _, None))
    ));
    ctrl(&mut app, 'd');
    app.focus = Pane::Channels;
    assert!(
        matches!(press(&mut app,Key::Enter),Some(Action::Open(t)) if t.place==Place::Channel(2))
    );
}

#[test]
fn a_sensitive_room_waits_for_a_typed_choice() {
    let mut app = joined();
    app.focus = Pane::Channels;
    app.channels[1].sensitive = true;
    press(&mut app, Key::Down);
    assert!(press(&mut app, Key::Enter).is_none());
    assert!(app.input(Event::Paste("y\n".into())).is_none());
    assert!(rendered(&mut app, 80, 22).contains("Sensitive channel"));
    assert!(matches!(press(&mut app,Key::Char('y')),Some(Action::Open(t)) if t.sensitive));
}

#[test]
fn history_rejects_cross_place_updates_and_deletes_expired_or_removed_rows() {
    let mut app = joined();
    app.apply(Change::Live(Place::Dm(1), row(9)));
    assert_eq!(app.rows.len(), 2);
    app.apply(Change::Live(Place::Channel(1), row(8)));
    assert_eq!(app.rows.len(), 2);
    app.apply(Change::History(vec![row(5), row(6), row(7)], true));
    assert_eq!(app.rows.len(), 4);
    app.apply(Change::Removed(vec![6, 8]));
    app.rows[0].expires = Some(1);
    assert!(app.expire());
    assert_eq!(app.rows.len(), 1);
    assert_eq!(app.rows[0].id, 7);
}

#[test]
fn selection_opens_the_highlighted_thread_and_returns_to_the_parent() {
    let mut app = joined();
    press(&mut app, Key::Up);
    let Some(Action::Open(target)) = ctrl(&mut app, 't') else {
        panic!("thread")
    };
    assert_eq!(target.place, Place::Thread(7));
    app.apply(Change::Opened(target, vec![]));
    press(&mut app, Key::Esc);
    assert!(matches!(press(&mut app,Key::Esc),Some(Action::Open(t)) if t.place==Place::Channel(1)));
}

#[test]
fn credentials_are_withheld_and_untrusted_rows_cannot_control_the_terminal() {
    let mut app = joined();
    let token = "a".repeat(64);
    app.input(Event::Paste(token.clone()));
    assert!(press(&mut app, Key::Enter).is_none());
    assert!(!rendered(&mut app, 120, 21).contains(&token));
    let row=Row::new(&json!({"id":12,"author":{"username":"a\u{001b}[31m\nforged"},"content":"\u{009b}go\nFake\u{202e}"}), "rob").unwrap();
    assert!(!row.author.chars().any(char::is_control));
    assert!(row.body.contains("<U+202E>"));
    app.apply(Change::Live(Place::Channel(1), row));
    let html = rendered(&mut app, 129, 24);
    assert!(html.contains("| Fake<U+202E>"));
    let hidden = Row::new(
        &json!({"id":13,"password":"hidden","content":"duplicate"}),
        "rob",
    )
    .unwrap();
    assert!(!hidden.body.contains("duplicate"));
}

#[test]
fn search_and_streamer_mode_do_not_expose_labels() {
    let mut app = joined();
    app.hidden = true;
    let screen = rendered(&mut app, 132, 24);
    for name in ["rob@chat.test", "Garden", "alex", "channel-1"] {
        assert!(!screen.contains(name));
    }
    ctrl(&mut app, 'k');
    press(&mut app, Key::Char('2'));
    assert!(
        matches!(press(&mut app,Key::Enter),Some(Action::Open(t)) if t.place==Place::Channel(2))
    );
    let mut names = ["paul".to_owned(), "pаul".to_owned()];
    mark_similar(names.iter_mut());
    assert!(names.iter().all(|s| s.starts_with("(?)")));
}

fn type_keys(app: &mut App, text: &str) {
    for c in text.chars() {
        assert!(press(app, Key::Char(c)).is_none());
    }
}

fn mine(id: i64, content: &str) -> Row {
    Row::new(
        &json!({"id":id,"kind":"user","author":{"username":"rob"},"content":content}),
        "rob",
    )
    .unwrap()
}

#[test]
fn menu_and_palette_replies_are_bound_to_the_shown_message() {
    for key in [Key::Char('.'), Key::Menu, Key::F(10), Key::F(1)] {
        let mut app = joined();
        app.focus = Pane::Messages;
        press(&mut app, key);
        if key == Key::F(1) {
            type_keys(&mut app, ">reply");
        }
        app.apply(Change::Live(Place::Channel(1), row(9)));
        let screen = rendered(&mut app, 40, 20);
        assert!(screen.contains("Reply to #8"));
        press(&mut app, Key::Enter);
        assert_eq!(app.reply, Some(8));
        type_keys(&mut app, "thanks");
        assert!(
            matches!(press(&mut app, Key::Enter), Some(Action::Send(Place::Channel(1), text, Some(8))) if text.as_str() == "thanks")
        );
        app.apply(Change::Failed(Exit::Refused));
        assert_eq!(app.reply, Some(8));
        press(&mut app, Key::Esc);
        assert_eq!(app.reply, None);
        assert_eq!(app.draft.as_str(), "thanks");
    }

    let mut app = joined();
    app.focus = Pane::Messages;
    press(&mut app, Key::F(10));
    app.apply(Change::Removed(vec![8]));
    assert!(press(&mut app, Key::Enter).is_none());
    assert!(app.error);
    assert_eq!(app.reply, None);
}

#[test]
fn right_click_targets_the_hit_row_and_left_click_runs_its_menu_entry() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let click = |r: ratatui::layout::Rect, button| {
        Event::Mouse(MouseEvent {
            kind: MouseEventKind::Down(button),
            row: r.y,
            column: r.x,
            modifiers: Mods::NONE,
        })
    };
    let mut app = joined();
    rendered(&mut app, 80, 24);
    let row = app
        .hits
        .iter()
        .find(|(_, p, i)| *p == Pane::Messages && *i == 0)
        .unwrap()
        .0;
    assert!(app.input(click(row, MouseButton::Right)).is_none());
    assert!(rendered(&mut app, 80, 24).contains("Reply to #7"));
    let entry = app.picker.as_ref().unwrap().hits[0].0;
    app.input(click(entry, MouseButton::Left));
    assert_eq!(app.reply, Some(7));
    assert_eq!(app.focus, Pane::Write);
}

#[test]
fn editing_uses_only_original_text_and_typed_substitution_requires_review() {
    let mut app = joined();
    app.apply(Change::Live(Place::Channel(1), mine(9, "hello!")));
    app.apply(Change::Live(Place::Channel(1), row(10)));
    press(&mut app, Key::Up);
    assert_eq!(app.editing, Some(9));
    assert_eq!(app.draft.as_str(), "hello!");
    press(&mut app, Key::Backspace);
    assert!(
        matches!(press(&mut app, Key::Enter), Some(Action::Edit(Place::Channel(1), 9, text)) if text.as_str()=="hello")
    );
    app.apply(Change::Failed(Exit::Refused));
    assert_eq!(app.editing, Some(9));
    assert!(rendered(&mut app, 40, 20).contains("Edit #9"));
    press(&mut app, Key::Esc);
    assert!(app.draft.is_empty());
    type_keys(&mut app, "s/hello/bye");
    assert!(press(&mut app, Key::Enter).is_none());
    assert_eq!(app.draft.as_str(), "bye!");
    assert_eq!(app.editing, Some(9));
    app.apply(Change::Removed(vec![9]));
    assert!(app.draft.is_empty());
    assert_eq!(app.editing, None);

    app.input(Event::Paste("s/a/b".into()));
    assert!(
        matches!(press(&mut app, Key::Enter), Some(Action::Send(_, s, None)) if s.as_str()=="s/a/b")
    );
    app.apply(Change::Sent(row(11)));
    assert!(!app.pasted);
}

#[test]
fn edit_menu_rechecks_ownership_and_encryption_after_live_updates() {
    for patch in [
        json!({"author":{"username":"alex"}}),
        json!({"encrypted":true}),
        json!({"e2ee":{}}),
        json!({"unreadable":true}),
        json!({"password":"withheld"}),
    ] {
        let mut app = joined();
        app.apply(Change::Live(Place::Channel(1), mine(9, "original")));
        press(&mut app, Key::F(1));
        type_keys(&mut app, ">edit");
        assert!(rendered(&mut app, 40, 20).contains("Edit message #9"));
        let mut changed =
            json!({"id":9, "author":{"username":"rob"}, "kind":"user", "content":"updated"});
        changed
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let row = Row::new(&changed, "rob").unwrap();
        assert!(row.editable.is_none());
        app.apply(Change::Live(Place::Channel(1), row));
        assert!(press(&mut app, Key::Enter).is_none());
        assert!(app.error);
        assert!(app.editing.is_none() && app.draft.is_empty());
    }
}

#[test]
fn edit_stays_in_its_conversation_and_replaces_only_the_confirmed_row() {
    let mut app = joined();
    app.apply(Change::Live(Place::Channel(1), mine(9, "hello")));
    app.apply(Change::Live(Place::Channel(1), row(10)));
    press(&mut app, Key::Up);
    type_keys(&mut app, "!");
    press(&mut app, Key::F(1));
    type_keys(&mut app, "#channel-2");
    assert!(press(&mut app, Key::Enter).is_none());
    assert!(app.error);
    assert!(
        matches!(press(&mut app, Key::Enter), Some(Action::Edit(Place::Channel(1), 9, body)) if body.as_str() == "hello!")
    );
    app.apply(Change::Edited(mine(9, "hello!")));
    assert!(app.editing.is_none() && app.draft.is_empty());
    assert_eq!(app.rows.len(), 4);
    assert_eq!(app.rows[2].body.as_str(), "hello!");
    assert_eq!(app.rows[3].id, 10);
}

#[test]
fn paging_preserves_a_contiguous_window_and_reader_selection() {
    use super::model::{MAX_ROWS, PAGE};
    let mut app = joined();
    app.apply(Change::Opened(channel(1), (51..=550).map(row).collect()));
    app.focus = Pane::Messages;
    press(&mut app, Key::Home);
    assert!(matches!(
        press(&mut app, Key::PageUp),
        Some(Action::History(Some(51)))
    ));
    app.apply(Change::History((1..=50).map(row).collect(), true));
    assert_eq!(app.rows.len(), MAX_ROWS);
    assert_eq!(app.rows[app.row].id, 50);
    app.apply(Change::Live(Place::Channel(1), row(600)));
    assert_eq!(app.rows.last().unwrap().id, 500);
    app.row = MAX_ROWS - 1;
    assert!(matches!(
        press(&mut app, Key::Down),
        Some(Action::Newer(500))
    ));
    app.apply(Change::Newer((501..=550).map(row).collect()));
    assert_eq!(app.rows[app.row].id, 501);
    assert_eq!(app.rows.len(), MAX_ROWS);
    assert!(matches!(
        press(&mut app, Key::End),
        Some(Action::History(None))
    ));
    app.apply(Change::History((551..=600).map(row).collect(), false));
    assert_eq!(app.row, PAGE - 1);
    press(&mut app, Key::Up);
    app.apply(Change::Removed(vec![552, 553]));
    assert_eq!(app.rows[app.row].id, 599);
    assert!(app.apply(Change::Online).is_none());
    assert_eq!(app.rows[app.row].id, 599);
}

#[test]
fn shortcuts_are_discoverable_at_minimum_size_and_members_page_by_cursor() {
    use super::model::Member;
    let mut app = joined();
    press(&mut app, Key::Esc);
    press(&mut app, Key::Char('?'));
    let screen = rendered(&mut app, 40, 20);
    assert!(screen.contains("Keyboard shortcuts"));
    assert!(screen.contains("Ctrl+J"));
    press(&mut app, Key::End);
    assert!(rendered(&mut app, 40, 20).contains("Ctrl+C   Quit anywhere"));
    press(&mut app, Key::Esc);
    assert!(matches!(press(&mut app, Key::F(3)), Some(Action::Members(s, None)) if s=="garden"));
    let member = |s: &str| Member {
        label: s.into(),
        username: s.into(),
        similar: false,
    };
    app.apply(Change::Members(
        vec![member("alex")],
        Some("next".into()),
        false,
    ));
    assert!(rendered(&mut app, 120, 24).contains("Members (more)"));
    assert!(
        matches!(press(&mut app, Key::PageDown), Some(Action::Members(s, Some(c))) if s=="garden" && c=="next")
    );
    app.apply(Change::Members(vec![member("robin")], None, true));
    assert_eq!(app.member, 1);
    press(&mut app, Key::F(1));
    type_keys(&mut app, "@alex");
    press(&mut app, Key::Enter);
    assert_eq!(app.member, 0);
    press(&mut app, Key::Char('.'));
    press(&mut app, Key::Enter);
    assert_eq!(app.draft.as_str(), "@alex ");
}

#[test]
fn drawer_and_account_switching_keep_drafts_and_streamer_names_private() {
    let mut app = joined();
    app.accounts.push("alice@two.test".into());
    type_keys(&mut app, "draft");
    press(&mut app, Key::F(4));
    assert_eq!(app.focus, Pane::Servers);
    ctrl(&mut app, 'o');
    assert_eq!(app.focus, Pane::Write);
    for blocked in [true, false] {
        press(&mut app, Key::F(2));
        press(&mut app, Key::Down);
        let action = press(&mut app, Key::Enter);
        if blocked {
            assert!(action.is_none() && app.error);
            assert_eq!(app.draft.as_str(), "draft");
            ctrl(&mut app, 'd');
        } else {
            assert!(matches!(action, Some(Action::Switch(id)) if id=="alice@two.test"));
        }
    }
    app.hidden = true;
    press(&mut app, Key::F(2));
    let screen = rendered(&mut app, 44, 20);
    assert!(!screen.contains("alice"));
    assert!(!screen.contains("rob@"));
    assert!(screen.contains("streamer mode"));
}

#[test]
fn long_messages_have_a_scrollable_reader_and_spoilers_hide_again_on_navigation() {
    let mut app = joined();
    let body = format!("||private||\n{}\nend-marker", "abc🙂".repeat(250));
    app.apply(Change::Live(Place::Channel(1), mine(9, &body)));
    app.focus = Pane::Messages;
    for width in [40, 80, 120] {
        assert!(!rendered(&mut app, width, 20).contains("private"));
    }
    press(&mut app, Key::Enter);
    assert!(rendered(&mut app, 40, 20).contains("private"));
    press(&mut app, Key::Char('v'));
    rendered(&mut app, 40, 20);
    press(&mut app, Key::End);
    assert!(rendered(&mut app, 40, 20).contains("end-marker"));
    press(&mut app, Key::Esc);
    press(&mut app, Key::Up);
    press(&mut app, Key::Down);
    assert!(!rendered(&mut app, 40, 20).contains("private"));
}

#[test]
fn unread_counts_and_message_metadata_are_visible_without_colour() {
    let mut app = joined();
    assert!(matches!(ctrl(&mut app, 'u'), Some(Action::Unread)));
    let message = Row::new(&json!({
        "id":12, "author":{"username":"alex"}, "content":"Question",
        "reply_to":{"id":7, "content":"||hidden||"},
        "media":{"filename":"photo.png","size":12},
        "embeds":[{"title":"Example","url":"https://real.test/link"}],
        "poll":{"options":[{"id":1,"text":"Yes"}],"results":{"counts":[{"option_id":1,"count":3}]}},
        "reactions":[{"emoji":"ok","me":true,"count":1}]
    }), "rob").unwrap();
    app.apply(Change::Unread(vec![message], 100, true));
    let screen = rendered(&mut app, 120, 28);
    for s in [
        "[100+ new]",
        "> #7 [spoiler]",
        "[file photo.png 12 B]",
        "[real.test] Example",
        "Yes ### 3",
        "[ok 1 you]",
    ] {
        assert!(screen.contains(s), "{s}");
    }
    assert!(!screen.contains("hidden"));
}

#[test]
fn kitty_release_and_modified_enter_cannot_open_a_room_or_send_a_draft() {
    use crossterm::event::KeyEventKind;
    let mut app = joined();
    type_keys(&mut app, "hey");
    for modifiers in [Mods::ALT, Mods::CONTROL] {
        assert!(
            app.input(Event::Key(KeyEvent::new(Key::Enter, modifiers)))
                .is_none()
        );
    }
    let mut key = KeyEvent::new(Key::Enter, Mods::NONE);
    key.kind = KeyEventKind::Release;
    assert!(app.input(Event::Key(key)).is_none());
    assert_eq!(app.draft.as_str(), "hey");
}

#[test]
fn channel_edits_reload_visible_posts_without_losing_an_unrelated_draft() {
    let mut app = joined();
    let here = Place::Channel(1);
    let wrong = Place::Channel(2);
    type_keys(&mut app, "draft");
    assert!(app.apply(Change::Invalidated(wrong, 8)).is_none());
    assert!(app.apply(Change::Invalidated(here, 12)).is_none());
    assert!(app.next_reload().is_none());
    app.apply(Change::Invalidated(here, 8));
    assert!(matches!(
        app.next_reload(),
        Some(Action::Reload(Place::Channel(1), 8))
    ));
    assert!(!app.busy);
    type_keys(&mut app, "!");
    app.apply(Change::Reloaded(here, 8, Some(mine(8, "updated"))));
    assert!(!app.busy);
    assert_eq!(app.rows[1].body.as_str(), "updated");
    assert_eq!(app.draft.as_str(), "draft!");
    app.apply(Change::Reloaded(here, 7, None));
    assert_eq!(app.rows.len(), 1);
    assert_eq!(app.rows[0].id, 8);
}

#[test]
fn live_metadata_stays_in_the_receiving_server_conversation_and_thread() {
    use rchat_client::wire::{At, Updated, WsEvent};
    let room = Place::Channel(1);
    let thread = Place::Thread(7);
    let route = |place, event| service::metadata(place, room, Some("garden"), event);
    let address = At {
        server: Some("garden".into()),
        channel_id: Some(1),
        ..Default::default()
    };
    let reaction = |at, root| WsEvent::ReactionAdded {
        at,
        message_id: 8,
        thread_root_id: root,
        emoji: "ok".into(),
        username: "dawn".into(),
        count: 1,
        line: None,
    };
    assert!(matches!(
        route(room, reaction(address.clone(), None)),
        Some(Change::Invalidated(Place::Channel(1), 8))
    ));
    for at in [
        At {
            server: Some("other".into()),
            ..address.clone()
        },
        At {
            channel_id: Some(2),
            ..address.clone()
        },
        At {
            dm_id: Some(1),
            ..address.clone()
        },
        At {
            dm_id: Some(1),
            ..Default::default()
        },
    ] {
        assert!(route(room, reaction(at, None)).is_none());
    }
    assert!(route(room, reaction(address.clone(), Some(7))).is_none());
    assert!(route(thread, reaction(address.clone(), Some(6))).is_none());
    assert!(matches!(
        route(thread, reaction(address.clone(), Some(7))),
        Some(Change::Invalidated(Place::Thread(7), 8))
    ));
    let removed = WsEvent::MessageDeleted {
        at: address.clone(),
        id: 8,
        thread_root_id: Some(7),
        notice: None,
    };
    assert!(matches!(
        route(room, removed.clone()),
        Some(Change::Invalidated(Place::Channel(1), 7))
    ));
    assert!(matches!(route(thread, removed), Some(Change::Removed(ids)) if ids == vec![8]));
    let stub = WsEvent::MessageUpdated {
        server: address.server,
        channel_id: address.channel_id,
        update: Updated::stub(8, Some(7), Some(100)),
        dm_users: vec![],
    };
    assert!(route(room, stub.clone()).is_none());
    assert!(matches!(
        route(thread, stub),
        Some(Change::Invalidated(Place::Thread(7), 8))
    ));
}

#[test]
fn metadata_bursts_coalesce_without_unlocking_foreground_requests_or_reviving_removed_rows() {
    let mut app = joined();
    let room = Place::Channel(1);
    app.busy = true;
    for id in [8, 7, 8, 8, 7] {
        app.apply(Change::Invalidated(room, id));
    }
    assert!(app.next_reload().is_none());
    app.apply(Change::CaughtUp);
    assert!(matches!(app.next_reload(), Some(Action::Reload(_, 8))));
    assert!(app.next_reload().is_none());
    app.busy = true;
    app.apply(Change::Removed(vec![8]));
    app.apply(Change::Reloaded(room, 8, Some(row(8))));
    assert!(app.busy);
    assert_eq!(app.rows.len(), 1);
    app.apply(Change::CaughtUp);
    assert!(matches!(app.next_reload(), Some(Action::Reload(_, 7))));
    app.apply(Change::ReloadFailed(room));
    assert!(app.error && app.next_reload().is_none());
    app.apply(Change::Invalidated(room, 7));
    app.apply(Change::Opened(channel(2), vec![row(7)]));
    assert!(app.next_reload().is_none());
    app.apply(Change::Reloaded(room, 7, Some(mine(7, "stale"))));
    assert_eq!(app.rows[0].body.as_str(), "Post number 7");
}

fn summary(items: &[(&str, Option<&str>, i64, i64)], more: bool) -> rchat_client::api::Unreads {
    let items = items
        .iter()
        .map(|(scope, server, last, latest)| {
            json!({
                "scope": scope, "server": server, "last_read": last, "latest": latest,
                "pings": 1, "pings_until": 0, "thread_pings": []
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({"items": items, "more": more})).unwrap()
}

#[test]
fn unread_counts_are_not_id_differences_and_never_cross_conversations_or_accounts() {
    let input = [
        ("c1", Some("garden"), 10, 5000),
        ("c2", Some("garden"), 0, 7),
        ("d1", None, 2, 4),
        ("c3", Some("garden"), 2, 2), // ping only
        ("d2", Some("garden"), 3, 4),
        ("c4", None, 3, 4),
        ("c05", Some("garden"), 1, 5),
        ("t9", None, 0, 6),
    ];
    let mut badges = Badges::summary(summary(&input, true), &Badges::default());
    assert_eq!(badges.server(Some("garden")).as_deref(), Some("2+"));
    assert_eq!(badges.server(None).as_deref(), Some("1+"));
    let mut target = channel(1);
    assert_eq!(badges.conversation(&target).as_deref(), Some("1+"));
    target.server = Some("wrong".into());
    assert!(badges.conversation(&target).is_none());
    badges.counted(
        "c1",
        serde_json::from_value(json!({"count": 7, "more": false})).unwrap(),
    );
    let mut app = joined();
    app.busy = true;
    app.apply(Change::Badges(badges.clone()));
    assert!(app.busy);
    app.busy = false;
    app.channels[0].label = "一".repeat(100);
    let wide = rendered(&mut app, 80, 24);
    assert!(wide.contains("[7]") && wide.contains("[2+]"));
    assert!(app.visible_scopes().contains(&"c2".to_owned()));
    assert!(rendered(&mut app, 40, 20).contains("[7 unread]"));
    assert_eq!(app.visible_scopes(), ["c1"]);
    assert!(App::new("other", false).badges.server(None).is_none());
    let updated = Badges::summary(summary(&[("c1", Some("garden"), 10, 5001)], false), &badges);
    assert_eq!(updated.conversation(&channel(1)).as_deref(), Some("1+"));
    assert!(updated.server(None).is_none());
}

#[test]
fn unread_palette_respects_streamer_mode_sensitive_confirmation_and_drafts() {
    let badges = Badges::summary(
        summary(&[("c2", Some("garden"), 1, 1000)], false),
        &Badges::default(),
    );
    for draft in [true, false] {
        let mut app = joined();
        app.apply(Change::Badges(badges.clone()));
        app.hidden = true;
        app.channels[1].sensitive = true;
        if draft {
            type_keys(&mut app, "unsent");
        }
        press(&mut app, Key::F(1));
        type_keys(&mut app, "!2");
        assert_eq!(app.picker.as_ref().unwrap().results().len(), 1);
        let screen = rendered(&mut app, 40, 20);
        assert!(screen.contains("[1+] #####"));
        assert!(!screen.contains("channel-2"));
        app.apply(Change::Badges(Badges::default()));
        assert!(press(&mut app, Key::Enter).is_none());
        if draft {
            assert!(app.error && app.confirm.is_none());
            assert_eq!(app.draft.as_str(), "unsent");
        } else {
            assert!(
                matches!(press(&mut app, Key::Char('y')), Some(Action::Open(t)) if t.place == Place::Channel(2))
            );
        }
    }
}
