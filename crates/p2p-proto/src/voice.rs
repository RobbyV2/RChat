//! Each extension authenticates its own fields plus the frame's stamp. An older
//! relay may forward just the base frame without breaking its signature.
use crate::keys::{sign_tagged, verify_tagged};
use serde_json::{Value, json};

const VOICE: &str = "rchat-p2p-voice1\0";
const EXTENSIONS: [(&str, &str, &str); 4] = [
    ("aud", "audio", "rchat-p2p-voice-audio1\0"),
    ("vid", "video", "rchat-p2p-voice-video1\0"),
    ("sfu", "sfu", "rchat-p2p-voice-sfu1\0"),
    ("seat", "seat", "rchat-p2p-voice-seat1\0"),
];

fn body(f: &Value, ik: &str, kind: &str) -> Value {
    let mut out = json!({"room":f["room"],"ch":f["ch"],"n":f["n"],"ik":ik});
    match kind {
        "aud" => {
            out["m"] = (f["aud"]["m"] == true).into();
            out["d"] = (f["aud"]["d"] == true).into();
        }
        "vid" => {
            out["c"] = (f["vid"]["c"] == true).into();
            out["s"] = (f["vid"]["s"] == true).into();
        }
        "seat" => out["joined"] = f["seat"]["joined"].clone(),
        "sfu" => {
            for k in ["host", "rid", "sid"] {
                out[k] = f["sfu"][k].clone();
            }
        }
        _ => {
            out["on"] = f["on"].clone();
            out["video"] = (f["video"] == true).into();
            out["relays"] = f.get("relays").cloned().unwrap_or_else(|| json!([]));
        }
    }
    out
}

/// Sign the base and any present extensions on our own device.
pub fn sign(sk: &[u8; 32], ik: &str, mut f: Value) -> Option<Value> {
    f.as_object()?;
    f["sig"] = sign_tagged(sk, VOICE, &body(&f, ik, "voice"))?.into();
    for (field, _, tag) in EXTENSIONS {
        if f.get(field).is_some() {
            f[field].as_object()?;
            f[field]["sig"] = sign_tagged(sk, tag, &body(&f, ik, field))?.into();
        }
    }
    Some(f)
}

/// Check a parsed frame from a member's known device. Invalid extensions are
/// discarded separately. Each yields its own strike against the sending session.
pub fn verify(ik: &str, mut f: Value) -> (Option<Value>, Vec<&'static str>) {
    let Some(dk) = f["dk"].as_str() else {
        return (None, vec!["voice"]);
    };
    if !verify_tagged(dk, VOICE, &body(&f, ik, "voice"), &f["sig"]) {
        return (None, vec!["voice"]);
    }
    let mut bad = vec![];
    for (field, name, tag) in EXTENSIONS {
        if let Some(x) = f.get(field)
            && !verify_tagged(dk, tag, &body(&f, ik, field), &x["sig"])
        {
            bad.push((field, name));
        }
    }
    if let Some(map) = f.as_object_mut() {
        for &(field, _) in &bad {
            map.remove(field);
        }
    }
    (Some(f), bad.into_iter().map(|(_, name)| name).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::KeyPair;

    #[test]
    fn old_relays_preserve_the_base_and_parts_cannot_change_stamp() {
        let key = KeyPair::from_seed([19; 32]);
        let f = sign(
            &key.sk,
            "member",
            json!({
                "room":"r","ch":"c","on":true,"n":19,"dk":key.id(),
                "aud":{"d":true},"vid":{"s":true},"sfu":{"host":"host"},"seat":{"joined":8}
            }),
        )
        .unwrap();
        assert_eq!(verify("member", f.clone()), (Some(f.clone()), vec![]));
        assert_eq!(verify("other", f.clone()), (None, vec!["voice"]));
        let mut old = f.clone();
        for (k, _, _) in EXTENSIONS {
            old.as_object_mut().unwrap().remove(k);
        }
        assert_eq!(verify("member", old.clone()), (Some(old.clone()), vec![]));
        old["n"] = 20.into();
        let base = sign(&key.sk, "member", old).unwrap();
        let mut newer = base.clone();
        for (k, _, _) in EXTENSIONS {
            newer[k] = f[k].clone();
        }
        assert_eq!(
            verify("member", newer),
            (Some(base), vec!["audio", "video", "sfu", "seat"])
        );
    }
}
