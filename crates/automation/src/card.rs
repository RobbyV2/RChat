//! The text of a log or alert card, the same on both sides: what happened, to or by whom and
//! where, every name inert so a card mentions nobody, and the message's text quoted only when
//! the caller passes it (a `log` with `content: text` on a channel its trigger lists).

use crate::eval::Event;
use crate::model::{ButtonStyle, Component, Components, Id, ModerationAction, Press};
use crate::onboarding::Gate;
use crate::template::inert;

/// The longest quote of a message's text in a card.
pub const QUOTE_MAX: usize = 500;

fn what(ev: &Event) -> String {
    match ev.kind.as_str() {
        "message_sent" => "Message sent".into(),
        "message_edited" => "Message edited".into(),
        "message_deleted" => "Message deleted".into(),
        "reaction_added" => "Reaction added".into(),
        "reaction_removed" => "Reaction removed".into(),
        "member_joined" => "Member joined".into(),
        "member_admitted" => "Member let in".into(),
        "member_left" if ev.banned => "Member banned".into(),
        "member_left" if ev.kicked => "Member kicked".into(),
        "member_left" => "Member left".into(),
        "profile_updated" => "Profile changed".into(),
        "role_added" => "Role given".into(),
        "role_removed" => "Role taken".into(),
        "voice_joined" => "Joined voice".into(),
        "voice_left" => "Left voice".into(),
        "audit_entry" => match &ev.action {
            Some(action) => format!("Audit: {}", inert(action)),
            None => "Audit entry".into(),
        },
        "report_filed" => "Report filed".into(),
        "join_rate" => match &ev.joins {
            Some(j) => format!("{} joins in {} s", j.count, j.seconds),
            None => "Many joins".into(),
        },
        "command" => match &ev.command {
            Some(name) => format!("Command {}", inert(name)),
            None => "Command".into(),
        },
        "component" => "Button pressed".into(),
        "schedule" => "On schedule".into(),
        other => inert(other),
    }
}

/// The moderation buttons an alert card exposes for the event it describes. The target is
/// copied into the component so the press path can re-read it and apply the presser's rights.
pub fn moderation_components(ev: &Event) -> Components {
    let button = |action, target| {
        let (cid, label, style) = match action {
            ModerationAction::Unban => ("mod-unban", "Unban", ButtonStyle::Primary),
            ModerationAction::Restore => ("mod-restore", "Restore", ButtonStyle::Primary),
            ModerationAction::LetIn => ("mod-let-in", "Let in", ButtonStyle::Primary),
            ModerationAction::DeleteMessage => {
                ("mod-delete", "Delete message", ButtonStyle::Danger)
            }
            ModerationAction::Timeout => ("mod-timeout", "Time out", ButtonStyle::Danger),
        };
        Component::Button {
            cid: cid.into(),
            label: label.into(),
            emoji: None,
            style,
            press: Press::Moderation { action, target },
        }
    };
    let mut row = Vec::new();
    match ev.kind.as_str() {
        "staff_action_rate" => {
            let Some(member) = &ev.member else {
                return Vec::new();
            };
            row.push(button(
                ModerationAction::Restore,
                Id::Str(member.name.clone()),
            ));
        }
        "member_joined" | "member_admitted" | "member_left" => {
            let Some(member) = &ev.member else {
                return Vec::new();
            };
            let target = Id::Str(member.name.clone());
            if ev.kind == "member_left" {
                if ev.banned {
                    row.push(button(ModerationAction::Unban, target.clone()));
                }
            } else if matches!(member.gate, Gate::Pending | Gate::Held) {
                row.push(button(ModerationAction::LetIn, target.clone()));
            }
            row.push(button(ModerationAction::Timeout, target));
        }
        "message_sent" | "message_edited" => {
            let Some(id) = &ev.message else {
                return Vec::new();
            };
            row.push(button(ModerationAction::DeleteMessage, id.clone()));
        }
        _ => return Vec::new(),
    }
    vec![row]
}

/// The card's text for `ev`: what happened, the member and who did it, the channel by
/// `channel` (its name), and `text` quoted.
pub fn card(ev: &Event, channel: Option<&str>, text: Option<&str>) -> String {
    let mut line = what(ev);
    if let Some(m) = &ev.member {
        line.push_str(" \u{b7} ");
        line.push_str(&inert(m.display.as_deref().unwrap_or(&m.name)));
    }
    if let Some(by) = ev.by.as_deref().filter(|b| !b.starts_with('@')) {
        line.push_str(" \u{b7} by ");
        line.push_str(&inert(by));
    }
    if let Some(channel) = channel {
        line.push_str(" \u{b7} in #");
        line.push_str(&inert(channel));
    }
    if let Some(reason) = ev.reason.as_deref().filter(|r| !r.is_empty()) {
        line.push_str(" \u{b7} ");
        line.push_str(&inert(reason));
    }
    if let Some(text) = text.map(str::trim).filter(|t| !t.is_empty()) {
        let cut: String = text.chars().take(QUOTE_MAX).collect();
        for l in cut.lines() {
            line.push_str("\n> ");
            line.push_str(&inert(l));
        }
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::Member;

    fn plain(s: &str) -> String {
        s.replace('\u{2060}', "")
    }

    #[test]
    fn alert_components_name_the_action_and_target() {
        let banned = Event {
            kind: "member_left".into(),
            banned: true,
            member: Some(Member {
                name: "bob".into(),
                ..Member::default()
            }),
            ..Event::default()
        };
        let rows = moderation_components(&banned);
        assert_eq!(rows[0].len(), 2);
        assert!(matches!(
            &rows[0][0],
            Component::Button {
                press: Press::Moderation {
                    action: ModerationAction::Unban,
                    target: Id::Str(t)
                },
                ..
            } if t == "bob"
        ));
        assert!(matches!(
            &rows[0][1],
            Component::Button {
                press: Press::Moderation {
                    action: ModerationAction::Timeout,
                    target: Id::Str(t)
                },
                ..
            } if t == "bob"
        ));
        let message = Event {
            kind: "message_sent".into(),
            message: Some(Id::Num(9)),
            ..Event::default()
        };
        assert!(matches!(
            moderation_components(&message)[0][0],
            Component::Button {
                press: Press::Moderation {
                    action: ModerationAction::DeleteMessage,
                    target: Id::Num(9)
                },
                ..
            }
        ));
    }

    #[test]
    fn a_card_says_what_happened_who_and_where_and_quotes_only_what_it_is_given() {
        let ev = Event {
            kind: "message_deleted".into(),
            member: Some(Member {
                name: "carol".into(),
                display: Some("Carol".into()),
                ..Member::default()
            }),
            by: Some("bob".into()),
            ..Event::default()
        };
        assert_eq!(
            plain(&card(&ev, Some("general"), None)),
            "Message deleted \u{b7} Carol \u{b7} by bob \u{b7} in #general"
        );
        assert_eq!(
            plain(&card(&ev, None, Some("line one\nline two"))),
            "Message deleted \u{b7} Carol \u{b7} by bob\n> line one\n> line two"
        );
        let kicked = Event {
            kind: "member_left".into(),
            kicked: true,
            by: Some("@auto:3".into()),
            ..Event::default()
        };
        assert_eq!(plain(&card(&kicked, None, None)), "Member kicked");
        let named = Event {
            member: Some(Member {
                name: "x".into(),
                display: Some("@everyone".into()),
                ..Member::default()
            }),
            ..ev
        };
        assert!(
            card(&named, None, None).contains("@\u{2060}"),
            "names are inert"
        );
    }
}
