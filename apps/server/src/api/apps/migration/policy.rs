//! Compare already validated expressions. Recognize added conjunctions, but
//! never infer permission from example records, identities or expression text
//! inside a quoted literal. An unrecognized change requires review.

use super::{Value, items};
use std::collections::BTreeSet;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Rule<'a>(BTreeSet<Vec<&'a str>>);

impl<'a> Rule<'a> {
    fn parse(mut source: &'a str) -> Self {
        let mut tokens = Vec::new();
        while !source.is_empty() {
            source = source.trim_start();
            if source.starts_with('#') {
                source = source.split_once('\n').map_or("", |(_, tail)| tail);
                continue;
            }
            let Some(first) = source.chars().next() else {
                break;
            };
            let length = if first == '"' {
                let mut chars = source[first.len_utf8()..].chars();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        break;
                    }
                    if c == '\\' {
                        chars.next();
                    }
                }
                source.len() - chars.as_str().len()
            } else if first.is_ascii_alphanumeric() || first == '_' {
                source
                    .bytes()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                    .count()
            } else if ["&&", "||", "==", "!=", ">=", "<="]
                .iter()
                .any(|op| source.starts_with(*op))
            {
                2
            } else {
                first.len_utf8()
            };
            tokens.push(&source[..length]);
            source = &source[length..];
        }
        let mut terms = BTreeSet::new();
        conjuncts(&tokens, &mut terms);
        Self(terms)
    }

    fn always(&self) -> bool {
        self.0.len() == 1 && self.0.contains(&["true"][..])
    }

    fn no_wider_than(&self, old: &Self) -> bool {
        old.always() || self.0.contains(&["false"][..]) || old.0.is_subset(&self.0)
    }
}

fn conjuncts<'a>(tokens: &[&'a str], out: &mut BTreeSet<Vec<&'a str>>) {
    let mut depth = 0;
    let mut wrapped = tokens.first() == Some(&"(");
    let mut boundaries = Vec::new();
    for (i, token) in tokens.iter().enumerate() {
        match *token {
            "(" | "[" => depth += 1,
            ")" | "]" => depth -= 1,
            "||" if depth == 0 => {
                // A && B || C does not retain A as a requirement.
                out.insert(tokens.to_vec());
                return;
            }
            "&&" if depth == 0 => boundaries.push(i),
            _ => {}
        }
        if depth == 0 && i + 1 < tokens.len() {
            wrapped = false;
        }
    }
    if wrapped && tokens.len() > 2 {
        conjuncts(&tokens[1..tokens.len() - 1], out);
    } else if boundaries.is_empty() {
        out.insert(tokens.to_vec());
    } else {
        let mut start = 0;
        for end in boundaries.into_iter().chain([tokens.len()]) {
            conjuncts(&tokens[start..end], out);
            start = end + 1;
        }
    }
}

pub(super) fn unconditional(rule: &Value) -> bool {
    rule.as_str().is_some_and(|s| Rule::parse(s).always())
}

/// None for no semantic change, otherwise whether access could expand.
pub(super) fn compare(old: &str, new: &str) -> Option<bool> {
    if old == new {
        return None;
    }
    let old = Rule::parse(old);
    let new = Rule::parse(new);
    (old != new).then(|| !new.no_wider_than(&old))
}

struct Group<'a> {
    targets: Option<BTreeSet<&'a str>>,
    rule: Rule<'a>,
}

fn groups<'a>(coll: &'a Value, key: &str) -> Vec<Group<'a>> {
    items(coll, key)
        .iter()
        .map(|group| Group {
            targets: group["fields"]
                .as_array()
                .map(|keys| keys.iter().filter_map(Value::as_str).collect()),
            rule: Rule::parse(group["rule"].as_str().unwrap_or_default()),
        })
        .collect()
}

fn applied<'a>(groups: &'a [Group<'a>], field: &str) -> BTreeSet<&'a Rule<'a>> {
    groups
        .iter()
        .filter(|group| {
            group
                .targets
                .as_ref()
                .is_none_or(|names| names.contains(field))
        })
        .map(|group| &group.rule)
        .collect()
}

/// Updates accept any passing rule for the field. Masks require all of them.
pub(super) fn field_changes(
    old: &Value,
    new: &Value,
    key: &str,
    mut changed: impl FnMut(&str, bool),
) {
    if old[key] == new[key] {
        return;
    }
    let before = groups(old, key);
    let after = groups(new, key);
    let mask = key == "see_fields";
    let fields = items(old, "fields")
        .iter()
        .map(super::name)
        .chain(mask.then_some("author"));
    for name in fields {
        let a = applied(&before, name);
        let b = applied(&after, name);
        if a == b {
            continue;
        }
        let wider = if mask {
            a.iter()
                .any(|first| !first.always() && !b.iter().any(|last| last.no_wider_than(first)))
        } else {
            b.iter().any(|last| {
                !last.0.contains(&["false"][..]) && !a.iter().any(|first| last.no_wider_than(first))
            })
        };
        changed(name, wider);
    }
}
