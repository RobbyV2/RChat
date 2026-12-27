//! The client keeps its original value alongside an authentication tag. No
//! server-side draft cache is needed. The tag proves which value was read,
//! never permission to read or write it again.
use super::{Actor, ApiError, Field, Kind, Value, content, plain, structured};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::borrow::Cow;

const MAX_INLINE: usize = 1 << 20;
const TAG: usize = 32;

impl Field {
    fn authenticate(
        &self,
        actor: &Actor,
        uid: i64,
        version: i64,
        original: &[u8],
    ) -> Result<Hmac<Sha256>, ApiError> {
        if actor.pepper.is_empty() {
            return Err(ApiError::internal("Missing document authentication key"));
        }
        let mut mac =
            <Hmac<Sha256> as KeyInit>::new_from_slice(&actor.pepper).map_err(ApiError::internal)?;
        // Keep existing text drafts valid. A text value spelling a JSON
        // object cannot be used as a signed workbook, deck or scene.
        mac.update(match self.kind {
            Kind::Text => b"rchat-app-doc-base-v1\0",
            Kind::Sheet => b"rchat-app-doc-sheet-v1\0",
            Kind::Slides => b"rchat-app-doc-slides-v1\0",
            Kind::Scene => b"rchat-app-doc-scene-v1\0",
        });
        for number in [uid, self.app, self.revision, self.created_at, version] {
            mac.update(&number.to_be_bytes());
        }
        // Frame the variable-length fields. rec is the canonical id from
        // records::read, even when the request used a client id.
        for part in [&actor.name, &self.rec, &self.key] {
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part.as_bytes());
        }
        mac.update(original);
        Ok(mac)
    }

    pub(super) fn edit_base(&self, actor: &Actor, uid: i64) -> Result<Option<String>, ApiError> {
        let original = match self.kind {
            Kind::Text => {
                let Some(text) = self.value.as_str() else {
                    return Ok(None);
                };
                Cow::Borrowed(text.as_bytes())
            }
            _ => Cow::Owned(serde_json::to_vec(&self.value).map_err(ApiError::internal)?),
        };
        if original.len() > MAX_INLINE {
            return Err(content::full());
        }
        let mac = self.authenticate(actor, uid, self.version, &original)?;
        let mut bytes = Vec::with_capacity(TAG + original.len());
        bytes.extend_from_slice(&mac.finalize().into_bytes());
        bytes.extend_from_slice(&original);
        Ok(Some(BASE64.encode(bytes)))
    }

    pub(super) fn merge_value(
        &self,
        actor: &Actor,
        uid: i64,
        version: i64,
        token: &str,
        draft: Value,
    ) -> Result<Value, ApiError> {
        if !(1..=self.version).contains(&version)
            || token.len() > (MAX_INLINE + TAG).div_ceil(3) * 4
        {
            return Err(content::stale());
        }
        let bytes = BASE64.decode(token).map_err(|_| content::stale())?;
        let (tag, payload) = bytes
            .split_first_chunk::<TAG>()
            .ok_or_else(content::stale)?;
        self.authenticate(actor, uid, version, payload)?
            .verify_slice(tag)
            .map_err(|_| content::stale())?;
        // Only server-issued, size-limited values reach this decoder. A
        // base is never applied directly to the document or its history.
        if self.kind != Kind::Text {
            let original: Value = serde_json::from_slice(payload).map_err(|_| content::stale())?;
            if version == self.version && original != self.value {
                return Err(content::stale());
            }
            return structured::merge(self.kind, &original, &self.value, draft)
                .ok_or_else(content::stale);
        }
        let current = self.value.as_str().ok_or_else(content::stale)?;
        let draft = draft.as_str().ok_or_else(content::stale)?;
        if draft.len() > MAX_INLINE {
            return Err(content::full());
        }
        let original = std::str::from_utf8(payload).map_err(|_| content::stale())?;
        if version == self.version && original != current {
            return Err(content::stale());
        }
        let merged = reconcile(original, current, draft).ok_or_else(content::stale)?;
        if merged.len() > MAX_INLINE {
            return Err(content::full());
        }
        Ok(Value::String(merged))
    }
}

// All offsets are byte boundaries in the authenticated original. Applying
// both sets in that coordinate space prevents an insertion from shifting a
// concurrent replacement onto the wrong characters.
struct Edit<'a> {
    start: usize,
    end: usize,
    insert: &'a str,
}

// Use the same conservative interval as the editor. A single pair of
// snapshots cannot distinguish several smaller changes from one replacement.
// If a repeated run could lose a character at either end, cover the whole run.
// The common prefix and suffix are counted independently at UTF-8 boundaries.
fn difference<'a>(before: &str, after: &'a str) -> Edit<'a> {
    let (at, removed, _) = plain::change(before, after);
    let end = (at + removed) as usize;
    let tail = before.len() - end;
    let shortest = before.len().min(after.len());
    let mut start = at as usize;
    if start + tail == shortest {
        let suffix: usize = before
            .chars()
            .rev()
            .zip(after.chars().rev())
            .take_while(|(a, b)| a == b)
            .map(|(ch, _)| ch.len_utf8())
            .sum();
        start = start.min(shortest - suffix);
    }
    Edit {
        start,
        end,
        insert: &after[start..after.len() - tail],
    }
}

fn reconcile(base: &str, current: &str, draft: &str) -> Option<String> {
    if current == draft || draft == base {
        return Some(current.to_owned());
    }
    if current == base {
        return Some(draft.to_owned());
    }
    let live = difference(base, current);
    let local = difference(base, draft);
    let (left, right) = if live.start <= local.start {
        (live, local)
    } else {
        (local, live)
    };
    // Adjacent replacements are safe, but an insertion touching another
    // edit can belong on either side of it. Do not guess an order.
    if left.end > right.start
        || (left.end == right.start && (left.start == left.end || right.start == right.end))
    {
        return None;
    }
    Some(
        [
            &base[..left.start],
            left.insert,
            &base[left.end..right.start],
            right.insert,
            &base[right.end..],
        ]
        .concat(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disjoint_edits_are_independent_of_arrival_order() {
        for (base, live, local, expected) in [
            ("word", "first word", "word last", "first word last"),
            ("abc", "Xbc", "aYc", "XYc"),
            ("abc", "ac", "abc!", "ac!"),
            (
                "one two three",
                "ONE two three",
                "one two THREE",
                "ONE two THREE",
            ),
            (
                "\u{e9}\u{1f331}\nright",
                "\u{1f642}\u{1f331}\nright",
                "\u{e9}\u{1f331}\nLEFT",
                "\u{1f642}\u{1f331}\nLEFT",
            ),
            ("a", "b", "b", "b"),
            ("a", "", "a", ""),
            ("", "text", "", "text"),
        ] {
            assert_eq!(reconcile(base, live, local).as_deref(), Some(expected));
            assert_eq!(reconcile(base, local, live).as_deref(), Some(expected));
        }
    }

    #[test]
    fn ambiguous_insertions_and_overlapping_edits_require_review() {
        for (base, live, local) in [
            ("", "a", "b"),
            ("abc", "abc!", "abc?"),
            ("abc", "ac", "aXc"),
            ("aaa", "aa", "baa"),
            ("abc", "bc", "aXbc"),
            ("red green blue", "RED green BLUE", "red GREEN blue"),
            ("\u{1f331}\u{1f331}", "\u{1f331}", "X\u{1f331}"),
            ("abc", "", "aXbc"),
            ("hello world", "hello left", "hello right"),
            ("one two three", "A two C", "one two D"),
        ] {
            assert_eq!(reconcile(base, live, local), None);
            assert_eq!(reconcile(base, local, live), None);
        }
    }
}
