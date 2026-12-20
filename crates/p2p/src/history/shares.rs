//! A rolling day of per-author receipts, counted in local hour buckets.
use crate::proto::canonical::MAX_SAFE;
use serde_json::Value;

pub type Share = Vec<[f64; 3]>;

pub fn live(value: &Value, now: f64, hour_ms: f64, hours: f64) -> Share {
    let from = (now / hour_ms).floor() - hours + 1.;
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| {
            let [hour, count, bytes] = v.as_array()?.as_slice() else {
                return None;
            };
            let row = [hour.as_f64()?, count.as_f64()?, bytes.as_f64()?];
            (row[0] >= from
                && row
                    .iter()
                    .all(|n| n.fract() == 0. && (0.0..=MAX_SAFE as f64).contains(n)))
            .then_some(row)
        })
        .collect()
}

pub fn add(mut rows: Share, now: f64, bytes: f64, hour_ms: f64) -> Share {
    let hour = (now / hour_ms).floor();
    if let Some(last) = rows.last_mut().filter(|b| b[0] == hour) {
        last[1] += 1.;
        last[2] += bytes;
    } else {
        rows.push([hour, 1., bytes]);
    }
    rows
}

pub fn total(rows: &[[f64; 3]]) -> (f64, f64) {
    rows.iter()
        .fold((0., 0.), |(n, b), [_, count, bytes]| (n + count, b + bytes))
}

pub fn within(rows: &[[f64; 3]], size: f64, fraction: f64, cap: f64, bytes: f64) -> bool {
    let (n, b) = total(rows);
    n + 1. <= (cap * fraction).floor() && b + size <= (bytes * fraction).floor()
}
