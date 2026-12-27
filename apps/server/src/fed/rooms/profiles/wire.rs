//! Only a member's room extras belong here. In particular this encoder never
//! receives an account profile, badge, local upload id or moderation reason.
use super::*;
use api::profiles::{LOCKED_FOR_GOOD, MemberLook, ProfileField};
use rchat_p2p_native::core::acl::profile::{reset_until, room_extras};

const FOREVER: i64 = 9_007_199_254_740_991;

fn encode(join: &str, profile: &Stored) -> Result<Value, ApiError> {
    if profile.look.avatar_image.is_some() {
        return Err(unavailable(
            "Uploaded profile pictures cannot be shared in this room.",
        ));
    }
    let mut body = json!({"in":join});
    if let Some(name) = &profile.look.name {
        body["nick"] = json!(name);
    }
    if let Some(bio) = &profile.bio {
        body["bio"] = json!(bio);
    }
    if let Some(kind) = profile.look.avatar_kind {
        body["av"] = json!({"kind":kind.as_str()});
        if let Some(color) = &profile.look.avatar_color {
            body["av"]["bg"] = json!(color);
        }
    }
    if let Some(color) = &profile.banner_color {
        body["bn"] = json!(color);
    }
    Ok(body)
}

pub(super) fn decode(body: &Value) -> Result<Stored, ApiError> {
    let join = body["in"].as_str().ok_or_else(invalid)?;
    bytes_of::<32>(join).ok_or_else(invalid)?;
    let extras = room_extras(body.as_object().ok_or_else(invalid)?);
    let (avatar_kind, avatar_color) = match extras.av {
        Some((kind, color)) => (Some(db::avatar_kind(&kind)?), color),
        None => (None, None),
    };
    let out = Stored {
        look: MemberLook {
            name: extras.nick,
            avatar_kind,
            avatar_color,
            avatar_image: None,
        },
        bio: extras.bio,
        banner_color: extras.bn,
        locked_until: None,
    };
    // The client parser ignores unknown and malformed parts independently.
    // Reject lossy values and extra account fields on this bridge instead.
    if encode(join, &out)? != *body {
        return Err(invalid());
    }
    Ok(out)
}

pub(super) fn profile(row: &Value, next: &Stored) -> Result<Value, ApiError> {
    let join = row["joinId"].as_str().ok_or_else(invalid)?;
    let body = encode(join, next)?;
    let plain = Stored {
        locked_until: None,
        ..next.clone()
    };
    if decode(&body)? != plain {
        return Err(unsupported());
    }
    Ok(body)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Reset {
    pub to: String,
    pub fields: Vec<ProfileField>,
    pub until: Option<i64>,
}

impl Reset {
    pub(super) fn new(to: &str, fields: &[ProfileField], until: Option<i64>) -> Self {
        Self {
            to: to.to_owned(),
            fields: ProfileField::ALL
                .into_iter()
                .filter(|f| fields.contains(f))
                .collect(),
            until,
        }
    }

    pub(super) fn body(&self) -> Value {
        let mut body = json!({"to":self.to,"fields":self.fields});
        if let Some(at) = self.until {
            body["until"] = json!(if at == LOCKED_FOR_GOOD { FOREVER } else { at });
        }
        body
    }

    pub(super) fn read(body: &Value) -> Result<Self, ApiError> {
        let mut reset: Self = serde_json::from_value(body.clone()).map_err(|_| invalid())?;
        rchat_p2p_proto::keys::key_bytes(&reset.to).ok_or_else(invalid)?;
        let until = reset_until(body.get("until")).ok_or_else(invalid)?;
        if reset.fields.is_empty() && until.is_none()
            || !reset.fields.is_empty() && until == Some(0)
            || reset
                .fields
                .iter()
                .enumerate()
                .any(|(i, f)| reset.fields[..i].contains(f))
        {
            return Err(invalid());
        }
        if until == Some(FOREVER) {
            reset.until = Some(LOCKED_FOR_GOOD);
        }
        Ok(reset)
    }
}

pub(super) fn validate(event: &Event) -> Result<(), ApiError> {
    if event.field("L") != "a" {
        return Err(invalid());
    }
    match event.field("t") {
        "profile" => {
            decode(&event.value["c"])?;
        }
        "profile_reset" => {
            Reset::read(&event.value["c"])?;
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

/// Project only the evaluated registers of this membership. The ACL applies
/// rank, deny, causal ordering and resets before we interpret any field.
pub(super) fn effective(row: &Value, at: i64) -> Result<Stored, ApiError> {
    if row["m"] != "join" || row["joinId"].as_str().is_none() {
        return Err(invalid());
    }
    let mut profile = match &row["profile"] {
        Value::Null => Stored::default(),
        body if body["in"] == row["joinId"] => decode(body)?,
        _ => return Err(invalid()),
    };
    let reset = &row["reset"];
    if reset.is_null() {
        return Ok(profile);
    }
    let mut hide: Vec<ProfileField> =
        serde_json::from_value(reset["hide"].clone()).map_err(|_| invalid())?;
    if let Some(lock) = reset.get("lock") {
        let until = lock["until"].as_i64().ok_or_else(invalid)?;
        if until > at {
            profile.locked_until = Some(if until == FOREVER {
                LOCKED_FOR_GOOD
            } else {
                until
            });
            let fields: Vec<ProfileField> =
                serde_json::from_value(lock["fields"].clone()).map_err(|_| invalid())?;
            hide.extend(fields);
        }
    }
    Ok(hide.into_iter().fold(profile, Stored::without))
}
