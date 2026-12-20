//! A sender, reader and automation runner must see the same searchable text and
//! author of a message. Only the current member's grants cross from the room.
use serde_json::{Value, json};

pub fn text(message: &Value) -> String {
    let forward = &message["fwd"];
    let mut parts = vec![&message["title"], &message["body"], &forward["body"]];
    for poll in [&message["poll"], &forward["poll"]] {
        parts.push(&poll["question"]);
        if let Some(options) = poll["options"].as_array() {
            parts.extend(options.iter().map(|o| &o["text"]));
        }
    }
    parts
        .into_iter()
        .filter_map(Value::as_str)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn event(d: &Value, facts: &Value) -> Value {
    let guest = d["guest"] == true;
    let hook = d["hook"] == true;
    let auto = d["auto"].as_str().filter(|_| !guest && !hook);
    let author = if guest {
        json!({"kind":"guest"})
    } else if hook {
        json!({"kind":"webhook"})
    } else if let Some(id) = auto {
        json!({"kind":"automation","id":id})
    } else {
        json!({"kind":"member"})
    };
    let mut out = json!({
        "kind":"message_sent", "at":d["at"], "channel":d["ch"], "author":author,
        "content":{"text":d["body"], "mentions":d["mentions"], "attachments":d["attachments"],
            "reply":d["reply"],"thread":d["thread"],"poll":d["poll"] == true}
    });
    if let Some(category) = facts["category"].as_str().filter(|cat| !cat.is_empty()) {
        out["category"] = category.into();
    }
    if !guest && auto.is_none() {
        let mut member = json!({"name":d["sender"], "roles":[], "bits":0});
        if facts["joined"] == true {
            member["roles"] = facts["roles"].clone();
            member["bits"] = facts["bits"].clone();
        }
        out["member"] = member;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guards_read_both_polls_and_ignore_unknown_fields() {
        let m = json!({
            "title":"topic","body":"m","unknown":"no",
            "poll":{"question":"A","options":[{"text":"1"}]},
            "fwd":{"body":"f","poll":{"question":"B","options":[4,{"text":""},{"text":"2"}]}}
        });
        assert_eq!(text(&m), "topic\nm\nf\nA\n1\nB\n2");
    }

    #[test]
    fn a_guest_never_inherits_the_bridges_grants() {
        let facts = json!({"joined":true,"bits":123,"roles":["admin"],"category":"cat"});
        let mut draft = json!({"guest":true,"sender":"bridge","thread":true,"poll":true});
        let posted = event(&draft, &facts);
        assert_eq!(posted["author"]["kind"], "guest");
        assert!(posted.get("member").is_none());
        assert_eq!(posted["content"]["poll"], true);
        draft["guest"] = false.into();
        assert_eq!(event(&draft, &facts)["member"]["bits"], 123);
        draft["auto"] = "a".into();
        assert!(event(&draft, &facts).get("member").is_none());
    }
}
