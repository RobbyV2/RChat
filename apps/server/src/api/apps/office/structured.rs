//! Three-way merge over the visible record value. The base was authenticated,
//! the live value was projected by records::read, and the draft passed the
//! field rules. None means that a person needs to compare the two copies.
use super::{Kind, Value};
use std::collections::{HashMap, HashSet};

pub(super) fn merge(kind: Kind, base: &Value, live: &Value, mut draft: Value) -> Option<Value> {
    // A one-sided change can include structural edits. This also covers a
    // newer record version caused by an edit to a different field.
    if live == base {
        return Some(draft);
    }
    if draft == *base || draft == *live {
        return Some(live.clone());
    }
    let key = match kind {
        Kind::Sheet => "tabs",
        Kind::Slides => "slides",
        Kind::Scene => "shapes",
        Kind::Text => return None,
    };
    let old = base.get(key)?.as_array()?;
    let current = live.get(key)?.as_array()?;
    let local = draft.get_mut(key)?.as_array_mut()?;
    if old.len() != current.len() || old.len() != local.len() {
        return None;
    }
    if kind == Kind::Sheet {
        for ((before, remote), pending) in old.iter().zip(current).zip(local) {
            // A name change might be a rename or a tab replacement. Never
            // guess which grid to apply an address to in that case.
            if before["name"] != remote["name"] || before["name"] != pending["name"] {
                return None;
            }
            let cells = merge_cells(
                before.get("cells")?.as_array()?,
                remote.get("cells")?.as_array()?,
                pending.get("cells")?.as_array()?,
            )?;
            pending["cells"] = Value::Array(cells);
        }
    } else {
        same_positions(kind, old, current)?;
        same_positions(kind, old, local)?;
        let mut merged = HashSet::new();
        for ((before, remote), pending) in old.iter().zip(current).zip(local) {
            for (key, value) in pending.as_object_mut()? {
                let original = before.get(key.as_str())?;
                let other = remote.get(key.as_str())?;
                if value == original {
                    value.clone_from(other);
                } else if other != original && value != other {
                    return None;
                }
            }
            if !merged.insert(anchors(kind, pending)?) {
                return None;
            }
        }
    }
    Some(draft)
}

fn index(cells: &[Value]) -> Option<HashMap<&str, &Value>> {
    let mut by_address = HashMap::with_capacity(cells.len());
    for cell in cells {
        let at = cell.get("at")?.as_str()?;
        if by_address.insert(at, cell).is_some() {
            return None;
        }
    }
    Some(by_address)
}

// The grid editor moves a cell to the end when it changes its input.
// Compare cells by address, including absence as a possible value. Keep
// the live ordering for sheet_values and append additions in draft order.
fn merge_cells(base: &[Value], live: &[Value], draft: &[Value]) -> Option<Vec<Value>> {
    let old = index(base)?;
    let mut pending = index(draft)?;
    let mut out = Vec::with_capacity(live.len());
    for cell in live {
        let at = cell.get("at")?.as_str()?;
        let original = old.get(at).copied();
        let local = pending.remove(at);
        if local == original || local == Some(cell) {
            out.push(cell.clone());
        } else if original == Some(cell) {
            if let Some(edited) = local {
                out.push(edited.clone());
            }
        } else {
            // Different writes or a delete against a changed cell.
            return None;
        }
    }
    for cell in draft {
        let at = cell.get("at")?.as_str()?;
        if pending.remove(at).is_none() {
            continue;
        }
        match old.get(at) {
            None => out.push(cell.clone()),
            Some(&original) if cell == original => (), // Deleted on the server.
            Some(_) => return None,
        }
    }
    Some(out)
}

// Slides and shapes have no stable ids in the record schema. Only combine
// changes at an index when at least one unchanged property identifies the
// same item among the changed positions. A shape's kind is structural.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Anchor<'a> {
    Title(&'a str),
    Body(&'a str),
    Position(&'a str, u64, u64),
    Label(&'a str, &'a str),
}

fn anchors(kind: Kind, row: &Value) -> Option<[Anchor<'_>; 2]> {
    match kind {
        Kind::Slides => Some([
            Anchor::Title(row["title"].as_str()?),
            Anchor::Body(row["body"].as_str()?),
        ]),
        Kind::Scene => {
            let shape = row["kind"].as_str()?;
            Some([
                Anchor::Position(shape, row["x"].as_u64()?, row["y"].as_u64()?),
                Anchor::Label(shape, row["text"].as_str()?),
            ])
        }
        _ => None,
    }
}

fn same_positions(kind: Kind, old: &[Value], side: &[Value]) -> Option<()> {
    let mut positions = HashMap::new();
    let mut seen = HashSet::new();
    for (i, row) in old.iter().enumerate() {
        let keys = anchors(kind, row)?;
        if !seen.insert(keys) {
            return None;
        }
        if *row != side[i] {
            for key in keys {
                positions
                    .entry(key)
                    .and_modify(|pos| *pos = None)
                    .or_insert(Some(i));
            }
        }
    }
    seen.clear();
    for (i, row) in side.iter().enumerate() {
        let keys = anchors(kind, row)?;
        if !seen.insert(keys) {
            return None;
        }
        if *row != old[i] {
            let mut matched = false;
            for key in keys {
                if let Some(&Some(position)) = positions.get(&key) {
                    if position != i {
                        return None;
                    }
                    matched = true;
                }
            }
            if !matched {
                return None;
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_combination_of_cell_add_edit_delete_and_no_change() {
        fn cells(input: Option<&str>) -> Vec<Value> {
            input
                .into_iter()
                .map(|s| json!({"at":"A1","input":s}))
                .collect()
        }
        // A missing cell is distinct from an explicitly empty input.
        let options = [None, Some(""), Some("a"), Some("b")];
        for old in options {
            for live in options {
                for draft in options {
                    let expected = if live == old {
                        Some(cells(draft))
                    } else if draft == old || draft == live {
                        Some(cells(live))
                    } else {
                        None
                    };
                    assert_eq!(
                        merge_cells(&cells(old), &cells(live), &cells(draft)),
                        expected,
                        "old={old:?} live={live:?} draft={draft:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn address_matching_keeps_live_order_and_appends_draft_additions() {
        let cell = |at: &str, input: &str| json!({"at":at,"input":input});
        let a = cell("A1", "1");
        let b = cell("B1", "2");
        let removed_here = cell("C1", "3");
        let removed_there = cell("D1", "4");
        let base = [
            a.clone(),
            b.clone(),
            removed_here.clone(),
            removed_there.clone(),
        ];
        let live = [b, cell("Z1", "=A1+B1"), cell("A1", "5"), removed_here];
        let draft = [
            a,
            removed_there,
            cell("B1", "6"),
            cell("F1", "7"),
            cell("E1", "8"),
        ];
        assert_eq!(
            merge_cells(&base, &live, &draft).unwrap(),
            [
                cell("B1", "6"),
                cell("Z1", "=A1+B1"),
                cell("A1", "5"),
                cell("F1", "7"),
                cell("E1", "8")
            ]
        );
    }

    #[test]
    fn structural_changes_need_review_when_another_edit_is_pending() {
        let cases = [
            (
                Kind::Sheet,
                json!({"tabs":[
                    {"name":"One","cells":[{"at":"A1","input":"1"}]},
                    {"name":"Two","cells":[]}
                ]}),
                "tabs",
            ),
            (
                Kind::Slides,
                json!({"slides":[{"title":"One","body":""},{"title":"Two","body":""}]}),
                "slides",
            ),
            (
                Kind::Scene,
                json!({"shapes":[
                    {"kind":"box","x":1,"y":1,"text":"One"},
                    {"kind":"box","x":2,"y":2,"text":"Two"}
                ]}),
                "shapes",
            ),
        ];
        for (kind, original, key) in cases {
            let mut changed = original.clone();
            match kind {
                Kind::Sheet => changed[key][0]["cells"][0]["input"] = json!("new"),
                Kind::Slides => changed[key][0]["body"] = json!("new"),
                Kind::Scene => changed[key][0]["text"] = json!("new"),
                Kind::Text => unreachable!(),
            }
            for op in 0..3 {
                let mut other = original.clone();
                let items = other[key].as_array_mut().unwrap();
                match op {
                    0 => items.reverse(),
                    1 => items.truncate(1),
                    _ => items.push(match kind {
                        Kind::Sheet => json!({"name":"Three","cells":[]}),
                        Kind::Slides => json!({"title":"Three","body":""}),
                        Kind::Scene => json!({"kind":"note","x":3,"y":3,"text":"Three"}),
                        Kind::Text => unreachable!(),
                    }),
                }
                assert!(merge(kind, &original, &other, changed.clone()).is_none());
                assert!(merge(kind, &original, &changed, other.clone()).is_none());
                assert_eq!(
                    merge(kind, &original, &original, other.clone()),
                    Some(other.clone())
                );
                assert_eq!(merge(kind, &original, &other, other.clone()), Some(other));
            }
        }
    }

    #[test]
    fn ambiguous_replacements_and_edits_to_moved_items_are_not_combined() {
        let book = |name: &str, input: &str| json!({"tabs":[{"name":name,"cells":[{"at":"A1","input":input}]}]});
        assert!(
            merge(
                Kind::Sheet,
                &book("Plan", "1"),
                &book("Budget", "1"),
                book("Plan", "2")
            )
            .is_none()
        );
        let deck = |a, b, c, d| json!({"slides":[{"title":a,"body":b},{"title":c,"body":d}]});
        let original = deck("A", "one", "B", "two");
        let changed = deck("A", "new", "B", "two");
        for other in [
            deck("B", "revised", "A", "one"),
            deck("A", "one", "A", "one"),
            deck("B", "two", "A", "one"),
            deck("C", "three", "B", "two"),
            deck("A", "conflict", "B", "two"),
        ] {
            assert!(merge(Kind::Slides, &original, &changed, other).is_none());
        }
        assert_eq!(
            merge(
                Kind::Slides,
                &original,
                &changed,
                deck("A", "one", "Z", "two")
            ),
            Some(deck("A", "new", "Z", "two"))
        );
        // The two sides are each distinct, but combining their edits
        // would leave two indistinguishable slides at different positions.
        assert!(
            merge(
                Kind::Slides,
                &original,
                &deck("B", "one", "B", "two"),
                deck("A", "one", "B", "one")
            )
            .is_none()
        );
        let scene = |x, y, text| json!({"shapes":[{"kind":"note","x":x,"y":y,"text":text}]});
        let original = scene(10, 20, "old");
        let moved = scene(30, 40, "old");
        assert_eq!(
            merge(Kind::Scene, &original, &moved, scene(10, 20, "new")),
            Some(scene(30, 40, "new"))
        );
        assert!(merge(Kind::Scene, &original, &moved, scene(35, 40, "old")).is_none());
    }

    #[test]
    fn different_shapes_can_change_but_replacing_the_shape_kind_needs_review() {
        let scene = |kind: &str, x: u64, label: &str| {
            json!({"shapes":[
                {"kind":kind,"x":x,"y":20,"text":""},
                {"kind":"box","x":40,"y":20,"text":label}
            ]})
        };
        let original = scene("box", 10, "");
        let local = scene("box", 10, "label");
        assert_eq!(
            merge(Kind::Scene, &original, &scene("box", 30, ""), local.clone()),
            Some(scene("box", 30, "label"))
        );
        assert!(merge(Kind::Scene, &original, &scene("oval", 10, ""), local).is_none());
    }
}
