//! Search filters past text, place, author and dates: excluded words, excluded authors, what a
//! message has, whom it mentions and whether it is pinned. SQL narrows plain rows; a row stored
//! sealed passes the text-derived conditions there and is checked once its text is opened.

use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};

use super::Bind;
use crate::api::admin::like_pattern;

/// Words, authors or kinds one search may leave out, each.
pub(super) const EXCLUSIONS_MAX: usize = 10;
/// Characters of one excluded word or phrase, or of a mentioned name.
pub(super) const TERM_MAX: usize = 200;

/// What a message has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HasKind {
    /// Any attachment.
    File,
    /// An image attachment.
    Image,
    /// A video attachment.
    Video,
    /// `http://` or `https://` in its text.
    Link,
    /// A poll.
    Poll,
}

impl HasKind {
    pub(super) fn parse(v: &str) -> Option<HasKind> {
        match v.trim().to_ascii_lowercase().as_str() {
            "file" => Some(HasKind::File),
            "image" => Some(HasKind::Image),
            "video" => Some(HasKind::Video),
            "link" => Some(HasKind::Link),
            "poll" => Some(HasKind::Poll),
            _ => None,
        }
    }

    fn sql(self, wanted: bool) -> &'static str {
        match (self, wanted) {
            (HasKind::File, true) => "m.media_id IS NOT NULL",
            (HasKind::File, false) => "m.media_id IS NULL",
            (HasKind::Image, true) => {
                "(m.media_id IS NOT NULL AND COALESCE(m.media_mime,'') LIKE 'image/%')"
            }
            (HasKind::Image, false) => {
                "NOT (m.media_id IS NOT NULL AND COALESCE(m.media_mime,'') LIKE 'image/%')"
            }
            (HasKind::Video, true) => {
                "(m.media_id IS NOT NULL AND COALESCE(m.media_mime,'') LIKE 'video/%')"
            }
            (HasKind::Video, false) => {
                "NOT (m.media_id IS NOT NULL AND COALESCE(m.media_mime,'') LIKE 'video/%')"
            }
            (HasKind::Link, true) => {
                "(m.body IS NOT NULL OR lower(m.content) LIKE '%http://%' OR lower(m.content) LIKE '%https://%')"
            }
            (HasKind::Link, false) => {
                "(m.body IS NOT NULL OR NOT (lower(m.content) LIKE '%http://%' OR lower(m.content) LIKE '%https://%'))"
            }
            (HasKind::Poll, true) => "m.kind = 'poll'",
            (HasKind::Poll, false) => "m.kind <> 'poll'",
        }
    }
}

/// Whether `text` holds a link, as `has:link` reads it.
fn has_link(text: &str) -> bool {
    let lower = text.to_lowercase();
    lower.contains("http://") || lower.contains("https://")
}

/// Message search filters that narrow what the other filters find. All combine with AND.
/// Repeatable ones take up to 10 values each; later ones are ignored.
#[derive(Clone, Debug, Default, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct Narrow {
    /// Leave out messages whose text contains this (case-insensitive), repeatable
    /// (`not=a&not=b`). At most 200 characters each. Must not contain NUL.
    #[param(required = false)]
    pub(super) not: Vec<String>,
    /// Leave out messages by this username (case-insensitive), repeatable. Must not contain NUL.
    #[param(required = false)]
    pub(super) not_from: Vec<String>,
    /// Only messages that have this, repeatable (`has=image&has=link`); unknown values are
    /// ignored.
    #[param(required = false, inline)]
    pub(super) has: Vec<HasKind>,
    /// Leave out messages that have this, repeatable; unknown values are ignored.
    #[param(required = false, inline)]
    pub(super) not_has: Vec<HasKind>,
    /// Only messages whose text mentions this username (`@` optional). Must not contain NUL.
    pub(super) mentions: Option<String>,
    /// `true` keeps only pinned messages, `false` only messages that are not pinned.
    pub(super) pinned: Option<bool>,
}

impl Narrow {
    /// Reads one query parameter; false when `key` is not one of these filters. Values past the
    /// caps, blank values and unknown kinds are ignored.
    pub(super) fn take(&mut self, key: &str, value: &str) -> bool {
        let term = || {
            let t = value.trim().to_lowercase();
            (!t.is_empty()).then(|| t.chars().take(TERM_MAX).collect::<String>())
        };
        let push = |list: &mut Vec<String>, t: Option<String>| {
            if let Some(t) = t
                && list.len() < EXCLUSIONS_MAX
                && !list.contains(&t)
            {
                list.push(t);
            }
        };
        let kind = |list: &mut Vec<HasKind>| {
            if let Some(k) = HasKind::parse(value)
                && list.len() < EXCLUSIONS_MAX
                && !list.contains(&k)
            {
                list.push(k);
            }
        };
        match key {
            "not" => push(&mut self.not, term()),
            "not_from" => push(&mut self.not_from, term()),
            "has" => kind(&mut self.has),
            "not_has" => kind(&mut self.not_has),
            "mentions" => self.mentions = term().map(|t| t.trim_start_matches('@').to_string()),
            "pinned" => {
                self.pinned = match value.trim() {
                    "true" | "1" => Some(true),
                    "false" | "0" => Some(false),
                    _ => None,
                }
            }
            _ => return false,
        }
        true
    }

    pub(super) fn has_nul(&self) -> bool {
        let Narrow {
            not,
            not_from,
            has: _,
            not_has: _,
            mentions,
            pinned: _,
        } = self;
        not.iter()
            .chain(not_from)
            .chain(mentions)
            .any(|t| t.contains('\0'))
    }

    /// Adds the SQL conditions over `m`, binding after the `at` binds already placed.
    pub(super) fn conds(&self, conds: &mut Vec<String>, binds: &mut Vec<Bind>, at: usize) {
        let Narrow {
            not,
            not_from,
            has,
            not_has,
            mentions,
            pinned,
        } = self;
        for term in not {
            binds.push(Bind::S(like_pattern(term, false)));
            conds.push(format!(
                "(m.body IS NOT NULL OR lower(m.content) NOT LIKE ${} ESCAPE '\\')",
                at + binds.len()
            ));
        }
        for author in not_from {
            binds.push(Bind::S(author.clone()));
            conds.push(format!("m.author <> ${}", at + binds.len()));
        }
        for kind in has {
            conds.push(kind.sql(true).to_string());
        }
        for kind in not_has {
            conds.push(kind.sql(false).to_string());
        }
        if let Some(name) = mentions {
            binds.push(Bind::S(like_pattern(&format!("@{name}"), false)));
            conds.push(format!(
                "(m.body IS NOT NULL OR lower(m.content) LIKE ${} ESCAPE '\\')",
                at + binds.len()
            ));
        }
        match pinned {
            Some(true) => conds.push("m.pinned_at IS NOT NULL".to_string()),
            Some(false) => conds.push("m.pinned_at IS NULL".to_string()),
            None => {}
        }
    }

    /// Whether the shown text of a found message passes the text-derived filters.
    pub(super) fn keeps(&self, content: &str) -> bool {
        let Narrow {
            not,
            not_from: _,
            has,
            not_has,
            mentions,
            pinned: _,
        } = self;
        let lower = content.to_lowercase();
        let link = has_link(content);
        not.iter().all(|t| !lower.contains(t.as_str()))
            && (!has.contains(&HasKind::Link) || link)
            && (!not_has.contains(&HasKind::Link) || !link)
            && mentions.as_ref().is_none_or(|name| {
                rchat_content::mentions::candidates(content)
                    .iter()
                    .any(|c| c == name)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn take_caps_lowercases_and_ignores_unknown_kinds() {
        let mut n = Narrow::default();
        for i in 0..20 {
            assert!(n.take("not", &format!("Word{i}")));
        }
        assert!(n.take("has", "IMAGE"));
        assert!(n.take("has", "sticker"));
        assert!(n.take("mentions", "@Pat"));
        assert!(n.take("pinned", "true"));
        assert!(!n.take("q", "x"));
        assert_eq!(n.not.len(), EXCLUSIONS_MAX);
        assert_eq!(n.not[0], "word0");
        assert_eq!(n.has, vec![HasKind::Image]);
        assert_eq!(n.mentions.as_deref(), Some("pat"));
        assert_eq!(n.pinned, Some(true));
    }

    #[test]
    fn keeps_reads_exclusions_links_and_mentions_from_the_text() {
        let mut n = Narrow::default();
        n.take("not", "draft");
        assert!(n.keeps("final copy"));
        assert!(!n.keeps("the DRAFT copy"));
        let mut n = Narrow::default();
        n.take("has", "link");
        n.take("mentions", "pat");
        assert!(n.keeps("@pat see https://example.com"));
        assert!(!n.keeps("@patrick see https://example.com"));
        assert!(!n.keeps("@pat no link"));
    }
}
