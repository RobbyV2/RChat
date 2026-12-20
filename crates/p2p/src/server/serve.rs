//! Delivery after the evaluator checked membership, history and channel visibility.
use serde::{Deserialize, Serialize};

pub fn gate(member: &str, passage: bool, joined_only: bool) -> &'static str {
    match member {
        "join" if joined_only => "joined",
        "join" => "all",
        "invite" => "acl",
        _ if passage => "acl",
        _ => "none",
    }
}
pub fn pushable(gate: &str, acl: bool, visible: bool) -> bool {
    match gate {
        "all" => acl || visible,
        "acl" | "joined" => acl,
        _ => false,
    }
}

#[derive(Deserialize)]
pub struct Candidate {
    #[serde(default)]
    seq: u64,
    size: usize,
    #[serde(default)]
    expired: bool,
    deadline: Option<f64>,
    #[serde(default)]
    hidden: bool,
}
#[derive(Serialize)]
pub struct Page {
    pub indices: Vec<usize>,
    pub more: bool,
}
/// Apply budgets *after* hiding inaccessible messages. The first row is always allowed
/// even if oversized. Content goes back in local receipt order, ACLs in evaluator order.
pub fn page(rows: &[Candidate], mut bytes: usize, now: f64, mut more: bool) -> Page {
    let mut indices = vec![];
    for (i, row) in rows.iter().enumerate() {
        if row.hidden || crate::history::expired(row.deadline, row.expired, now) {
            continue;
        }
        if !indices.is_empty() && row.size > bytes {
            more = true;
            break;
        }
        bytes = bytes.saturating_sub(row.size);
        indices.push(i);
    }
    indices.sort_by_key(|i| rows[*i].seq);
    Page { indices, more }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn members_without_full_history_cannot_receive_content_pushes() {
        for gate in ["none", "acl", "joined", "unknown"] {
            assert!(!pushable(gate, false, true));
        }
        assert!(!pushable("none", true, true));
        assert!(pushable("acl", true, false));
        assert!(!pushable("all", false, false));
        assert!(pushable("all", false, true));
        assert_eq!(gate("ban", true, false), "acl");
        assert_eq!(gate("leave", false, false), "none");
    }
    #[test]
    fn inaccessible_or_expired_rows_never_spend_credit() {
        let rows:Vec<_>=serde_json::from_str(r#"[{"size":9,"hidden":true},{"size":9,"deadline":10},{"size":8,"seq":2},{"size":1,"seq":1},{"size":2}]"#).unwrap();
        let p = page(&rows, 9, 10., false);
        assert_eq!(p.indices, [3, 2]);
        assert!(p.more);
        let p = page(&rows, 1, 10., false);
        assert_eq!(p.indices, [2]);
        assert!(p.more);
    }
}
