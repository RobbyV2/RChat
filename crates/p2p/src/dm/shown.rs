//! The common message shape shared by hosted and peer places. The web adapter resolves
//! profiles and formats text, rich embeds and polls.
use crate::proto::content::read_fwd_src;
use serde_json::{Value, json};

pub fn number(last: f64, ms: f64) -> f64 {
    (ms * 1000.).max(last + 1.)
}

pub fn numbering(times: &[f64]) -> Vec<f64> {
    let mut last = 0.;
    times
        .iter()
        .map(|&ms| {
            last = number(last, ms);
            last
        })
        .collect()
}

fn seconds(ms: &Value) -> Option<i64> {
    ms.as_i64().map(|n| n.div_euclid(1000))
}

pub fn call_log(sender: &str, time: i64, call: &Value) -> Value {
    let Some(outcome) = call["outcome"].as_str() else {
        return Value::Null;
    };
    let ended = outcome == "ended";
    let end = time.div_euclid(1000);
    let answered = ended.then(|| end.saturating_sub(call["dur"].as_i64().unwrap_or_default()));
    json!({"from":sender,"answered_at":answered,"ended_at":end,
        "outcome":if ended{"completed"}else{outcome},"p2p":true,"video":call["video"]})
}

fn forward(fwd: &Value) -> Value {
    if !fwd.is_object() {
        return Value::Null;
    }
    json!({
        "author":{"username":fwd["name"],"display_name":fwd["name"],"avatar_kind":"color","avatar_color":null,"avatar_image":null},
        "created_at":seconds(&fwd["ts"]),"source_id":0,"origin":null,"dropped":null,"origin_channel":null,
        "origin_channel_id":null,"origin_server":null,"origin_server_channel":null,"p2p":read_fwd_src(fwd),
    })
}

pub fn message(m: &Value) -> Value {
    let system = &m["system"];
    let call = call_log(
        m["sender"].as_str().unwrap_or_default(),
        m["ts"].as_i64().unwrap_or_default(),
        &m["call"],
    );
    let kind = system["kind"].as_str().unwrap_or_else(|| {
        if call.is_object() {
            "call"
        } else if m["poll"] == true {
            "poll"
        } else {
            "user"
        }
    });
    let reactions:Vec<_>=m["reactions"].as_array().into_iter().flatten().map(|r|
        json!({"emoji":r["key"],"count":r["count"],"me":r["me"],"first_at":seconds(&r["first"])})).collect();
    let mut row = json!({
        "expires_at":m["expiresAt"],"channel_id":null,"dm_id":null,"thread_root_id":null,
        "created_at":seconds(&m["ts"]),"reply_count":m["replies"].as_u64().unwrap_or_default(),"media":null,
        "embeds":[],"kind":kind,"call":call,"reactions":reactions,"edited_at":seconds(&m["edited"]),
        "forward":forward(&m["fwd"]),"pinned_at":seconds(&m["pinned"]),"pin_message_id":null,
        "webhook":(m["hook"]==true).then(||json!({"id":0})),
    });
    if m["unreadable"] == true {
        row["unreadable"] = Value::Bool(true)
    }
    if m["embedsHidden"] == true {
        row["embeds_hidden"] = Value::Bool(true);
        row["no_previews"] = Value::Bool(true);
    }
    let follow = &m["follow"];
    if follow.is_object() {
        row["follow"] = json!({
            "server":follow["serverName"],"channel":follow["channelName"],"published_at":seconds(&follow["published"]),
            "source_id":null,"follow_id":null,
            "p2p":{"room":follow["room"],"ch":follow["channel"],"original":follow["original"],
                "deliveredBy":follow["deliveredBy"],"follow":follow["id"]},
        })
    }
    if let Some(at) = seconds(&m["publishedAt"]) {
        row["published_at"] = at.into()
    }
    let automation = if kind == "automation" {
        system["auto"].as_str().filter(|s| !s.is_empty())
    } else {
        None
    };
    if let Some(name) = automation
        .or_else(|| m["auto"].as_str())
        .filter(|s| !s.is_empty())
    {
        row["automation"] = json!({"name":name})
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn message_ids_always_increase_and_call_times_are_seconds() {
        assert_eq!(
            numbering(&[0., 25., 25., 24.]),
            [1., 25000., 25001., 25002.]
        );
        let row = message(
            &json!({"ts":12345,"sender":"a","call":{"outcome":"ended","dur":3,"video":true},"embedsHidden":true}),
        );
        assert_eq!(row["kind"], "call");
        assert_eq!(
            row["call"],
            json!({"from":"a","answered_at":9,"ended_at":12,"outcome":"completed","p2p":true,"video":true})
        );
        assert_eq!(row["no_previews"], true);
        assert_eq!(row["embeds_hidden"], true);
    }
}
