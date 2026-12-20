//! A room's expiry index. Only scheduling metadata is read at startup. Once restored,
//! the queue keeps event ids and deadlines until the host confirms a successful purge.
use crate::{
    acl::reach::Map,
    history::{expired, expires_ms, shorten},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    id: String,
    #[serde(default, rename = "type")]
    kind: String,
    received_at: f64,
    sent: f64,
    disappear_at: Option<f64>,
    #[serde(default)]
    expired: bool,
    chan: Option<String>,
    thread: Option<String>,
    target: Option<String>,
    copy_receipt: Option<String>,
    #[serde(skip)]
    changed: bool,
    #[serde(skip)]
    indexed: bool,
}

impl Row {
    fn cap(&mut self, at: Option<f64>) {
        if let Some(earlier) = shorten(self.disappear_at, at) {
            self.disappear_at = Some(earlier);
            self.changed = true;
        }
    }
}

#[derive(Default)]
pub struct Scan(Map<String, Row>);

#[derive(Serialize, Default)]
pub struct Repairs {
    pub expired: Vec<String>,
    pub updates: Vec<Update>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Update {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    deadline: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    copy_receipt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target: Option<String>,
}

impl Scan {
    pub fn add(&mut self, row: Row) {
        self.0.insert(row.id.clone(), row);
    }

    pub fn restore(
        self,
        queue: &mut Deadlines,
        timers: &[(String, f64)],
        receipts: Vec<(String, String)>,
        now: f64,
    ) -> Repairs {
        let mut rows = self.0;
        for (id, seconds) in timers {
            if let Some(row) = rows.get_mut(id) {
                row.cap(expires_ms(row.sent, now.min(row.received_at), *seconds));
            }
        }
        for (id, receipt) in receipts {
            if let Some(row) = rows.get_mut(&id)
                && row.copy_receipt.as_ref() != Some(&receipt)
            {
                row.copy_receipt = Some(receipt);
                row.indexed = true;
            }
        }

        // A publication may have been delivered several times. Use the earliest
        // deadline across all copies and give its edits a local target.
        let mut copies = Map::<String, usize>::default();
        for (i, row) in rows.values().enumerate() {
            if row.kind == "fcopy"
                && let Some(receipt) = &row.copy_receipt
                && copies.get(receipt).is_none_or(|&j| {
                    row.disappear_at.unwrap_or(f64::INFINITY)
                        < rows[j].disappear_at.unwrap_or(f64::INFINITY)
                })
            {
                copies.insert(receipt.clone(), i);
            }
        }
        for i in 0..rows.len() {
            if let Some(&j) = rows[i].copy_receipt.as_ref().and_then(|r| copies.get(r)) {
                let deadline = rows[j].disappear_at;
                rows[i].cap(deadline);
                if rows[i].kind == "fedit" && rows[i].target.as_ref() != Some(&rows[j].id) {
                    rows[i].target = Some(rows[j].id.clone());
                    rows[i].indexed = true;
                }
            }
            if let Some(root) = rows[i].thread.as_ref().and_then(|id| rows.get(id))
                && root.kind == "msg"
                && root.thread.is_none()
                && root.chan == rows[i].chan
            {
                let deadline = root.disappear_at;
                rows[i].cap(deadline);
            }
        }
        // Resolve edits and reactions after replies, regardless of arrival order.
        // Never walk untrusted chains beyond these two edges.
        let mut repairs = Repairs::default();
        for i in 0..rows.len() {
            if let Some(target) = rows[i].target.as_ref().and_then(|id| rows.get(id))
                && matches!(target.kind.as_str(), "msg" | "fcopy")
            {
                let deadline = target.disappear_at;
                rows[i].cap(deadline);
            }
            let row = &rows[i];
            if !row.expired
                && let Some(at) = row.disappear_at
            {
                queue.note(row.id.clone(), at);
            }
            if expired(row.disappear_at, row.expired, now) {
                repairs.expired.push(row.id.clone());
            }
            if row.changed || row.indexed {
                repairs.updates.push(Update {
                    id: row.id.clone(),
                    deadline: row.changed.then_some(row.disappear_at).flatten(),
                    copy_receipt: row.indexed.then(|| row.copy_receipt.clone()).flatten(),
                    target: (row.indexed && row.kind == "fedit")
                        .then(|| row.target.clone())
                        .flatten(),
                });
            }
        }
        repairs
    }
}

#[derive(Default)]
pub struct Deadlines(Map<String, f64>);

#[derive(Serialize, Default)]
pub struct Sweep<'a> {
    pub due: Vec<&'a str>,
    pub next: Option<f64>,
}

impl Deadlines {
    pub fn note(&mut self, id: String, at: f64) -> f64 {
        let deadline = self.0.entry(id).or_insert(at);
        *deadline = deadline.min(at);
        *deadline
    }

    pub fn sweep(&self, now: f64) -> Sweep<'_> {
        let mut sweep = Sweep::default();
        for (id, &at) in &self.0 {
            if at <= now {
                sweep.due.push(id);
            } else if sweep.next.is_none_or(|next| next > at) {
                sweep.next = Some(at);
            }
        }
        sweep
    }

    pub fn committed(&mut self, ids: &[String]) {
        for id in ids {
            self.0.swap_remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn scan(rows: Value) -> Scan {
        let mut scan = Scan::default();
        for mut row in rows.as_array().unwrap().iter().cloned() {
            row["sent"] = json!(20.);
            row["receivedAt"] = json!(10.);
            scan.add(serde_json::from_value(row).unwrap());
        }
        scan
    }
    #[test]
    fn restore_bounds_backfill_without_crossing_channels_or_extending_old_deadlines() {
        let stored = scan(json!([
            {"id":"edit","type":"edit","target":"reply"},
            {"id":"reply","type":"msg","thread":"root","chan":"c"},
            {"id":"other","type":"msg","thread":"root","chan":"d"},
            {"id":"root","type":"msg","chan":"c"},
            {"id":"shorter","type":"msg","disappearAt":20},
            {"id":"gone","type":"msg","expired":true,"disappearAt":20}
        ]));
        let mut q = Deadlines::default();
        let repairs = stored.restore(
            &mut q,
            &[("root".into(), 300.), ("shorter".into(), 3600.)],
            vec![],
            100.,
        );
        assert_eq!(repairs.expired, ["shorter", "gone"]);
        assert_eq!(repairs.updates.len(), 3);
        assert_eq!(q.sweep(100.).due, ["shorter"]);
        assert_eq!(q.sweep(100.).next, Some(300_010.));
        assert_eq!(q.sweep(300_010.).due, ["edit", "reply", "root", "shorter"]);
    }

    #[test]
    fn multiple_deliveries_bind_their_edits_to_the_earliest_copy() {
        let stored = scan(json!([
            {"id":"edit","type":"fedit","target":"later","copyReceipt":"k"},
            {"id":"later","type":"fcopy","disappearAt":600,"copyReceipt":"k"},
            {"id":"first","type":"fcopy","disappearAt":300}
        ]));
        let mut q = Deadlines::default();
        let r = stored.restore(&mut q, &[], vec![("first".into(), "k".into())], 100.);
        assert_eq!(r.updates[0].target.as_deref(), Some("first"));
        assert_eq!(r.updates[2].copy_receipt.as_deref(), Some("k"));
        assert_eq!(q.sweep(300.).due, ["edit", "later", "first"]);
    }

    #[test]
    fn a_failed_write_keeps_its_work_and_the_next_deadline() {
        let mut q = Deadlines::default();
        q.note("a".into(), 11.);
        q.note("a".into(), 20.);
        q.note("b".into(), 80.);
        assert_eq!(q.sweep(11.).due, ["a"]);
        assert_eq!(q.sweep(30.).due, ["a"]);
        q.committed(&["a".into()]);
        assert!(q.sweep(30.).due.is_empty());
        assert_eq!(q.sweep(30.).next, Some(80.));
    }
}
