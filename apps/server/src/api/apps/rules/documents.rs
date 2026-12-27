//! The record projection must match the shapes the office editors consume.
use super::fields::fits;
use serde_json::Value;
use std::collections::HashSet;

pub(super) fn supported(doc: &Value) -> bool {
    matches!(
        doc["kind"].as_str(),
        Some("text" | "rich" | "sheet" | "slides" | "scene")
    ) && doc
        .get("max_kib")
        .is_none_or(|n| n.as_u64().is_some_and(|n| (1..=262_144).contains(&n)))
        && doc.get("history").is_none()
}

fn keys(value: &Value, n: usize) -> bool {
    value.as_object().is_some_and(|m| m.len() == n)
}

pub(super) fn valid(doc: &Value, value: &Value) -> bool {
    if let Some(kib) = doc["max_kib"].as_u64()
        && !fits(value, kib.min(262_144) as usize * 1024)
    {
        return false;
    }
    match doc["kind"].as_str() {
        Some("text" | "rich") => value.is_string(),
        Some("sheet") => keys(value, 1) && value["tabs"].as_array().is_some_and(|tabs| sheet(tabs)),
        Some("slides") => {
            keys(value, 1)
                && value["slides"].as_array().is_some_and(|slides| {
                    slides.len() <= 500
                        && slides
                            .iter()
                            .all(|s| keys(s, 2) && s["title"].is_string() && s["body"].is_string())
                })
        }
        Some("scene") => {
            keys(value, 1)
                && value["shapes"].as_array().is_some_and(|shapes| {
                    shapes.len() <= 250
                        && shapes.iter().all(|s| {
                            keys(s, 4)
                                && matches!(s["kind"].as_str(), Some("box" | "oval" | "note"))
                                && ["x", "y"]
                                    .into_iter()
                                    .all(|k| s[k].as_u64().is_some_and(|n| n <= 100))
                                && s["text"]
                                    .as_str()
                                    .is_some_and(|text| text.encode_utf16().count() <= 500)
                        })
                })
        }
        _ => false,
    }
}

fn address(at: &str) -> bool {
    let col = at.bytes().take_while(u8::is_ascii_uppercase).count();
    if !(1..=3).contains(&col) {
        return false;
    }
    let (letters, digits) = at.split_at(col);
    letters
        .bytes()
        .fold(0u32, |n, b| n * 26 + u32::from(b - b'A' + 1))
        <= 16_384
        && !digits.starts_with('0')
        && digits.bytes().all(|b| b.is_ascii_digit())
        && digits
            .parse::<u32>()
            .is_ok_and(|n| (1..=1_048_576).contains(&n))
}

fn sheet(tabs: &[Value]) -> bool {
    let mut names = HashSet::new();
    let mut total = 0;
    tabs.len() <= 64
        && tabs.iter().all(|tab| {
            let (Some(name), Some(cells)) = (tab["name"].as_str(), tab["cells"].as_array()) else {
                return false;
            };
            total += cells.len();
            let mut seen = HashSet::new();
            keys(tab, 2)
                && !name.trim().is_empty()
                && name.encode_utf16().count() <= 31
                && !name.chars().any(char::is_control)
                && !name.contains(['\\', '/', ':', '?', '*', '[', ']'])
                && !name.starts_with('\'')
                && !name.ends_with('\'')
                && names.insert(name.to_lowercase())
                && total <= 200_000
                && cells.iter().all(|cell| {
                    keys(cell, 2)
                        && cell["at"]
                            .as_str()
                            .is_some_and(|at| address(at) && seen.insert(at))
                        && cell["input"]
                            .as_str()
                            .is_some_and(|s| s.encode_utf16().count() <= 32_767)
                })
        })
}
