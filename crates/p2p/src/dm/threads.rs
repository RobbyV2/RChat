//! A historical reply can still belong to a deleted root. New replies cannot.
use serde::Deserialize;
use std::collections::HashMap;

pub fn is_root(
    room: &str,
    source: &str,
    kind: &str,
    nested: bool,
    gone: bool,
    sending: bool,
) -> bool {
    room == source && kind == "msg" && !nested && !(sending && gone)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reply {
    thread: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    redacted: bool,
    sort_key: String,
}

/// The order of each root's first visible reply is stable. Its newest reply decides
/// where the thread appears in the thread list.
pub fn latest(rows: &[Reply]) -> Vec<(&str, &str)> {
    let mut indices = HashMap::<&str, usize>::new();
    let mut out = Vec::<(&str, &str)>::new();
    for row in rows {
        let Some(root) = row.thread.as_deref().filter(|id| !id.is_empty()) else {
            continue;
        };
        if row.redacted || row.kind != "msg" || row.sort_key.is_empty() {
            continue;
        }
        if let Some(i) = indices.get(root) {
            out[*i].1 = out[*i].1.max(&row.sort_key);
        } else {
            indices.insert(root, out.len());
            out.push((root, &row.sort_key));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_deleted_top_level_message_keeps_its_existing_thread() {
        assert!(is_root("a", "a", "msg", false, true, false));
        assert!(!is_root("a", "a", "msg", false, true, true));
        assert!(!is_root("a", "b", "msg", false, false, false));
        assert!(!is_root("a", "a", "msg", true, false, false));
    }
}
