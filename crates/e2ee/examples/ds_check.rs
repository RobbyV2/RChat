//! The delivery service's side of the interop check: reads one JSON request a line on standard
//! input, answers one JSON line each. Bytes are lowercase hex.
//!
//! `{"op":"created","group_info":..,"tree":..}`, `{"op":"add","kp":..}`, `{"op":"remove",
//! "leaf":n}`, `{"op":"commit","commit":..,"group_info":..}`, `{"op":"trim","welcome":..}`,
//! `{"op":"state"}`.

use rchat_e2ee::Error;
use rchat_e2ee::codec::{hex, unhex};
use rchat_e2ee::ds::{DsSigner, View, trim_welcome};
use serde_json::{Value, json};
use std::io::{BufRead, Write};

fn bytes(v: &Value, key: &str) -> Result<Vec<u8>, Error> {
    v[key].as_str().and_then(unhex).ok_or(Error::Message)
}

fn state(view: &View) -> Result<Value, Error> {
    let leaves: Vec<Value> = view
        .leaves()?
        .into_iter()
        .map(|l| {
            json!({
                "index": l.index,
                "username": l.identity.username,
                "device_id": l.identity.device_id,
                "signature_pub": hex(&l.signature_pub),
            })
        })
        .collect();
    Ok(json!({ "epoch": view.epoch(), "leaves": leaves, "tree": hex(&view.tree()?) }))
}

fn answer(ds: &DsSigner, view: &mut Option<View>, req: &Value) -> Result<Value, Error> {
    let op = req["op"].as_str().ok_or(Error::Message)?;
    if op == "created" {
        let (made, created) = View::from_created(&bytes(req, "group_info")?, &bytes(req, "tree")?)?;
        let out = json!({
            "gid": hex(&created.gid),
            "creator": created.creator.identity.username,
            "instance": created.ext.instance,
            "ds_is_sender": created.external_senders == vec![ds.public()],
        });
        *view = Some(made);
        return Ok(out);
    }
    if op == "trim" {
        let parts: Vec<Value> = trim_welcome(&bytes(req, "welcome")?)?
            .into_iter()
            .map(|p| json!({ "ref": hex(&p.key_package), "welcome": hex(&p.welcome) }))
            .collect();
        return Ok(json!({ "parts": parts }));
    }
    let view = view.as_mut().ok_or(Error::NoGroup)?;
    match op {
        "add" => {
            let (made, kp) = view.add_proposal(&bytes(req, "kp")?, ds)?;
            view.store_proposal(&made.message)?;
            Ok(json!({
                "proposal": hex(&made.message),
                "ref": hex(&made.r#ref),
                "kp_ref": hex(&kp),
            }))
        }
        "remove" => {
            let leaf = req["leaf"].as_u64().and_then(|n| u32::try_from(n).ok());
            let made = view.remove_proposal(leaf.ok_or(Error::Message)?, ds)?;
            view.store_proposal(&made.message)?;
            Ok(json!({ "proposal": hex(&made.message), "ref": hex(&made.r#ref) }))
        }
        "commit" => {
            let checked = view.check_commit(&bytes(req, "commit")?)?;
            view.check_group_info(&bytes(req, "group_info")?, &checked)?;
            let out = json!({
                "external": checked.external,
                "added": checked.staged.added.len(),
                "removed": checked.staged.removed,
                "removes_by_value": checked.staged.removes_by_value,
                "path": checked.staged.path,
            });
            view.merge(checked)?;
            Ok(out)
        }
        "state" => state(view),
        _ => Err(Error::Message),
    }
}

fn main() {
    let ds = DsSigner::from_secret(&[5; 32]);
    let mut view = None;
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{}", json!({ "ds_pub": hex(&ds.public()) }));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let reply = serde_json::from_str::<Value>(&line)
            .map_err(|_| Error::Message)
            .and_then(|req| answer(&ds, &mut view, &req))
            .unwrap_or_else(|e| json!({ "error": e.to_string() }));
        let _ = writeln!(out, "{reply}");
        let _ = out.flush();
    }
}
