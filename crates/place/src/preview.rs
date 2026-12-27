//! A server card contains presentation choices. Channel names, counts and activity come
//! from the viewer's own data.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use unicode_normalization::UnicodeNormalization;

pub const BLOCKS: usize = 6;
pub const TOPICS: usize = 5;
pub const TOPIC_LEN: usize = 24;
pub const NOTE_LEN: usize = 160;

/// Members see the block on their card. With `invite`, it is also visible on the invite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PreviewAudience {
    Members,
    Invite,
}

/// Only members may see this block, even when the server has a public invite.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PreviewMembers {
    Members,
}

/// A small section takes half a row. A wide section takes the whole row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PreviewSize {
    Small,
    #[default]
    Wide,
}

impl PreviewSize {
    // Leave unsized v1 cards byte-compatible with existing readers.
    fn is_wide(&self) -> bool {
        *self == Self::Wide
    }
}

/// One section of a server card. Counts and channel labels come from the viewer's current server data.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PreviewBlock {
    About {
        /// Whether the section also appears on invites.
        audience: PreviewAudience,
        /// Width of the description. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Note {
        /// Whether the section also appears on invites.
        audience: PreviewAudience,
        /// A single line of up to 160 UTF-16 code units.
        text: String,
        /// Width of the note. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Topics {
        /// Whether the section also appears on invites.
        audience: PreviewAudience,
        /// Up to five distinct topics, each at most 24 UTF-16 code units.
        tags: Vec<String>,
        /// Width of the topics. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Online {
        /// Always `members`. Invites omit this section.
        audience: PreviewMembers,
        /// Width of the online count. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Members {
        /// Always `members`. Invites omit this section.
        audience: PreviewMembers,
        /// Width of the member count. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Voice {
        /// Always `members`. Invites omit this section.
        audience: PreviewMembers,
        /// Width of the voice count. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Channel {
        /// Always `members`. Invites omit this section.
        audience: PreviewMembers,
        /// Channel identifier. Members without access do not receive this block.
        id: String,
        /// Show a preview of the latest message available locally to this member.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        snippet: bool,
        /// Width of the channel link. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    Events {
        /// Always `members`. Viewers use only the schedule of rooms they can view.
        audience: PreviewMembers,
        /// Width of the upcoming event. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
    App {
        /// Always `members`. The viewer reads the title from their own list of available apps.
        audience: PreviewMembers,
        /// Installation identifier in this server. The card never carries app content.
        app: i64,
        /// Width of the tile. Defaults to wide.
        #[serde(default, skip_serializing_if = "PreviewSize::is_wide")]
        #[cfg_attr(feature = "schema", schema(required = false))]
        size: PreviewSize,
    },
}

/// Ordered sections of a server card. An empty list removes custom sections.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct PreviewLayout {
    /// Layout format. Must be 1.
    v: u8,
    /// Up to six distinct blocks in display order.
    blocks: Vec<PreviewBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckedPreview(PreviewLayout);

fn line(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max * 3
        && text.encode_utf16().count() <= max
        && text.trim() == text
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn tag_key(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

impl PreviewLayout {
    pub fn check(self) -> Option<CheckedPreview> {
        if self.v != 1 || self.blocks.len() > BLOCKS {
            return None;
        }
        let mut named = HashSet::new();
        let mut channels = HashSet::new();
        for block in &self.blocks {
            let valid = match block {
                PreviewBlock::About { .. }
                | PreviewBlock::Online { .. }
                | PreviewBlock::Members { .. }
                | PreviewBlock::Events { .. }
                | PreviewBlock::Voice { .. } => true,
                PreviewBlock::App { app, .. } => (1..=9_007_199_254_740_991).contains(app),
                PreviewBlock::Note { text, .. } => line(text, NOTE_LEN),
                PreviewBlock::Topics { tags, .. } => {
                    let mut seen = HashSet::new();
                    (1..=TOPICS).contains(&tags.len())
                        && tags
                            .iter()
                            .all(|tag| line(tag, TOPIC_LEN) && seen.insert(tag_key(tag)))
                }
                PreviewBlock::Channel { id, .. } => {
                    if !line(id, 128) || !channels.insert(id) {
                        return None;
                    }
                    continue;
                }
            };
            if !valid || !named.insert(std::mem::discriminant(block)) {
                return None;
            }
        }
        Some(CheckedPreview(self))
    }
}

impl CheckedPreview {
    pub fn layout(&self) -> &PreviewLayout {
        &self.0
    }

    pub fn text(&self) -> impl Iterator<Item = &str> {
        self.0.blocks.iter().flat_map(|block| {
            let lines = match block {
                PreviewBlock::Note { text, .. } => std::slice::from_ref(text),
                PreviewBlock::Topics { tags, .. } => tags.as_slice(),
                _ => &[],
            };
            lines.iter().map(String::as_str)
        })
    }

    pub fn channels(&self) -> impl Iterator<Item = &str> {
        self.0.blocks.iter().filter_map(|block| match block {
            PreviewBlock::Channel { id, .. } => Some(id.as_str()),
            _ => None,
        })
    }

    pub fn for_invite(mut self) -> PreviewLayout {
        self.0.blocks.retain(|block| match block {
            PreviewBlock::About { audience, .. }
            | PreviewBlock::Note { audience, .. }
            | PreviewBlock::Topics { audience, .. } => *audience == PreviewAudience::Invite,
            PreviewBlock::Members { .. }
            | PreviewBlock::Online { .. }
            | PreviewBlock::Events { .. }
            | PreviewBlock::App { .. }
            | PreviewBlock::Channel { .. }
            | PreviewBlock::Voice { .. } => false,
        });
        self.0
    }

    pub fn for_member(mut self, shows: impl Fn(&str) -> bool) -> PreviewLayout {
        self.0.blocks.retain(|block| match block {
            PreviewBlock::Channel { id, .. } => shows(id),
            _ => true,
        });
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn checked(blocks: Value) -> Option<CheckedPreview> {
        serde_json::from_value::<PreviewLayout>(json!({"v": 1, "blocks": blocks}))
            .ok()?
            .check()
    }

    #[test]
    fn a_snippet_follows_channel_access_and_an_app_supplies_no_content() {
        let app = json!({"kind":"app","audience":"members","app":7});
        let ch = json!({"kind":"channel","id":"3","audience":"members","snippet":true});
        let card = checked(json!([ch, app])).unwrap();
        assert_eq!(card.channels().collect::<Vec<_>>(), ["3"]);
        assert!(card.text().next().is_none());
        assert_eq!(
            serde_json::to_value(card.clone().for_invite()).unwrap()["blocks"],
            json!([])
        );
        assert_eq!(
            serde_json::to_value(card.for_member(|_| false)).unwrap()["blocks"],
            json!([app])
        );
        for blocks in [
            json!([app, app]),
            json!([{"kind":"app","audience":"invite","app":7}]),
            json!([{"kind":"app","audience":"members","app":0}]),
            json!([{"kind":"app","audience":"members","app":7,"title":"Hidden"}]),
            json!([{"kind":"channel","audience":"members","id":"3","snippet":"body"}]),
        ] {
            assert!(checked(blocks).is_none());
        }
    }

    #[test]
    fn widths_survive_projections_and_legacy_cards_keep_their_shape() {
        let legacy = json!({"kind":"about","audience":"invite"});
        let note = json!({"kind":"note","audience":"invite","text":"Hello","size":"small"});
        let channel = json!({"kind":"channel","id":"8","audience":"members","size":"small"});
        let events = json!({"kind":"events","audience":"members","size":"small"});
        let card = checked(json!([legacy, note, channel, events])).unwrap();
        assert_eq!(
            serde_json::to_value(card.clone().for_invite()).unwrap()["blocks"],
            json!([legacy, note])
        );
        assert_eq!(
            serde_json::to_value(card.for_member(|_| false)).unwrap()["blocks"],
            json!([legacy, note, events])
        );
        let wide = checked(json!([{"kind":"about","audience":"invite","size":"wide"}])).unwrap();
        assert_eq!(
            serde_json::to_value(wide.layout()).unwrap()["blocks"],
            json!([legacy])
        );
    }

    #[test]
    fn a_width_never_adds_another_block_or_allows_event_data() {
        for blocks in [
            json!([{"kind":"about","audience":"invite","size":"large"}]),
            json!([{"kind":"members","audience":"members","size":null}]),
            json!([{"kind":"events","audience":"invite"}]),
            json!([{"kind":"events","audience":"members","title":"Private"}]),
            json!([{"kind":"events","audience":"members","id":"8"}]),
            json!([
                {"kind":"events","audience":"members"},
                {"kind":"events","audience":"members","size":"small"}
            ]),
        ] {
            assert!(checked(blocks).is_none());
        }
    }

    #[test]
    fn invite_and_member_projections_omit_inaccessible_references() {
        let printed = json!({"kind":"topics","tags":["Film"],"audience":"invite"});
        let first = json!({"kind":"channel","id":"11","audience":"members"});
        let private = json!({"kind":"note","text":"Group night","audience":"members"});
        let card = checked(json!([printed,first,private,
            {"kind":"channel","id":"12","audience":"members"},
            {"kind":"voice","audience":"members"}
        ]))
        .unwrap();
        assert_eq!(card.channels().collect::<Vec<_>>(), ["11", "12"]);
        assert_eq!(card.text().collect::<Vec<_>>(), ["Film", "Group night"]);
        let invite = card.clone().for_invite();
        assert_eq!(
            serde_json::to_value(invite).unwrap()["blocks"],
            json!([printed])
        );
        let member = card.for_member(|id| id == "11");
        assert_eq!(
            serde_json::to_value(member).unwrap()["blocks"],
            json!([
                printed,first,private,{"kind":"voice","audience":"members"}
            ])
        );
    }

    #[test]
    fn blocks_are_bounded_plain_text_with_no_open_ended_payloads() {
        assert!(checked(json!([])).is_some());
        let channel = json!({"kind":"channel","id":"7","audience":"members"});
        for blocks in [
            json!([channel, channel]),
            json!([{"kind":"note","audience":"invite","text":"one\ntwo"}]),
            json!([{"kind":"note","audience":"members","text":"😀".repeat(81)}]),
            json!([{"kind":"topics","audience":"members","tags":["Ｆilm","film"]}]),
            json!([{"kind":"topics","audience":"invite","tags":[]}]),
            json!([{"kind":"online","audience":"invite"}]),
            json!([{"kind":"channel","audience":"invite","id":"9"}]),
            json!([{"kind":"voice","audience":"members","url":"https://example.org/"}]),
        ] {
            assert!(checked(blocks).is_none());
        }
    }
}
