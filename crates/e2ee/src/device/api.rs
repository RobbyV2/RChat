//! What the instance's encryption routes for devices take and answer. Keys and signatures are
//! base64url text; times are Unix seconds. Fields a route adds later are ignored.

use serde::{Deserialize, Serialize};

/// The account's encryption key and record, as `GET /e2ee/me` shows them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub identity_pub: String,
    pub identity_seq: u32,
    #[serde(default)]
    pub approved_only: bool,
}

/// The device this session is bound to, and its stock of KeyPackages.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceState {
    pub id: String,
    pub state: String,
    #[serde(default)]
    pub keypackages: u32,
    #[serde(default)]
    pub last_resort_at: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeMe {
    pub account: Option<Account>,
    pub device: Option<DeviceState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cert {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<super::application::Application>,
    pub issued_at: u64,
    pub identity_seq: u32,
    pub sig: String,
}

/// The account record: whether only approved devices may read, signed by the account's key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    pub approved_only: bool,
    pub at: u64,
    pub sig: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRotation {
    pub old_pub: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCert {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_list: Option<super::application::SignedChats>,
    pub device_id: String,
    pub cert: Cert,
}

/// How the person at the device confirmed who they are; passed through as the page made it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ReAuth(pub serde_json::Value);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IdentityPut {
    pub identity_pub: String,
    pub account: AccountRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotation: Option<IdentityRotation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certs: Option<Vec<DeviceCert>>,
    pub reauth: ReAuth,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityOut {
    pub identity_pub: String,
    pub identity_seq: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNew {
    pub device_id: String,
    pub signature_pub: String,
    pub history_pub: String,
    pub label: String,
    pub shared: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    pub cert: Option<Cert>,
    pub keypackages: Vec<String>,
    pub last_resort: String,
}

/// A device as the directory lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chat_list: Option<super::application::SignedChats>,
    pub id: String,
    pub username: String,
    pub kind: String,
    pub state: String,
    pub label: Option<String>,
    pub created_at: u64,
    pub approved_at: Option<u64>,
    pub revoked_at: Option<u64>,
    #[serde(default)]
    pub revoked_reason: Option<String>,
    pub signature_pub: String,
    pub history_pub: String,
    pub cert: Option<Cert>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceOut {
    pub device: Device,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindChallenge {
    pub nonce: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindReq {
    pub nonce: String,
    pub sig: String,
}

/// A change of the account's key: the old key's signature when it made one, and the device of
/// the account that made it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RotationRecord {
    pub seq: u32,
    pub old_pub: Option<String>,
    pub new_pub: String,
    pub sig: Option<String>,
    pub device_id: Option<String>,
    pub at: u64,
}

/// An account's encryption keys as the instance lists them to anyone who may write to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directory {
    pub identity_pub: Option<String>,
    pub identity_seq: Option<u32>,
    pub account: Option<AccountRecord>,
    pub devices: Vec<Device>,
    #[serde(default)]
    pub rotations: Vec<RotationRecord>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApproveReq {
    pub cert: Cert,
    pub secrets: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub secrets: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub share: String,
}

/// The account key's record revoking a device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeRecord {
    pub at: u64,
    pub sig: String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct RevokeReq {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reauth: Option<ReAuth>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub record: Option<RevokeRecord>,
}

/// A group as the delivery service shows it to a member.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupView {
    pub id: String,
    pub space_id: String,
    pub audience: String,
    pub generation: u32,
    #[serde(default)]
    pub dm_id: Option<i64>,
    pub dm_users: Vec<String>,
    pub state: String,
    pub epoch: u64,
}

/// One message of a group's handshake log. `data` is base64url.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handshake {
    pub id: u64,
    pub epoch: u64,
    pub kind: String,
    pub sender: String,
    pub data: String,
    pub created_at: u64,
}

/// A Welcome waiting for this device. `data` is base64url.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub id: u64,
    pub group_id: String,
    pub epoch: u64,
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupInfoOut {
    pub epoch: u64,
    pub group_info: String,
    pub tree: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupPut {
    pub group_info: String,
    pub tree: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitReq {
    pub epoch: u64,
    pub after: u64,
    pub refs: Vec<String>,
    pub commit: String,
    pub group_info: String,
    pub welcome: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitOut {
    pub epoch: u64,
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalReq {
    pub epoch: u64,
    pub commit: String,
    pub group_info: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalOut {
    pub epoch: u64,
    pub id: u64,
}

/// When this device renews its keys in a group: at `epoch`, past handshake `after`, with the
/// proposals `refs`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slot {
    pub epoch: u64,
    pub after: u64,
    pub refs: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProblemReq {
    pub kind: String,
    pub epoch: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyPackagesUp {
    pub keypackages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_resort: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    const OPENAPI: &str = include_str!("../../../../assets/openapi.json");

    // `sample` has every field set. Its fields are all the schema's; what the schema requires
    // is enough to read it, and one the device sends leaves out no field the schema requires.
    fn agrees<T: Serialize + DeserializeOwned>(schemas: &Value, name: &str, sample: T) {
        check(schemas, name, sample, true);
    }

    // A route's answer, of which the device reads only some fields.
    fn reads<T: Serialize + DeserializeOwned>(schemas: &Value, name: &str, sample: T) {
        check(schemas, name, sample, false);
    }

    fn check<T: Serialize + DeserializeOwned>(schemas: &Value, name: &str, sample: T, sent: bool) {
        let schema = &schemas[name];
        let props = schema["properties"].as_object().expect(name);
        let required: Vec<&str> = schema["required"]
            .as_array()
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let made = serde_json::to_value(&sample).unwrap();
        let fields = made.as_object().expect(name);
        for field in fields.keys() {
            assert!(
                props.contains_key(field),
                "{name}.{field} is not in the document"
            );
        }
        for field in required.iter().filter(|_| sent) {
            assert!(fields.contains_key(*field), "{name} leaves out {field}");
        }
        let minimal: serde_json::Map<String, Value> = fields
            .iter()
            .filter(|(k, _)| required.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let read: Result<T, _> = serde_json::from_value(Value::Object(minimal));
        assert!(
            sent || read.is_ok(),
            "{name} needs more than the document requires"
        );
    }

    fn cert() -> Cert {
        Cert {
            v: None,
            app: None,
            issued_at: 1,
            identity_seq: 1,
            sig: "s".into(),
        }
    }

    fn record() -> AccountRecord {
        AccountRecord {
            approved_only: true,
            at: 1,
            sig: "s".into(),
        }
    }

    fn device() -> Device {
        Device {
            chat_list: None,
            id: "d".into(),
            username: "u".into(),
            kind: "device".into(),
            state: "active".into(),
            label: Some("l".into()),
            created_at: 1,
            approved_at: Some(1),
            revoked_at: Some(1),
            revoked_reason: Some("lost".into()),
            signature_pub: "k".into(),
            history_pub: "h".into(),
            cert: Some(cert()),
        }
    }

    #[test]
    fn route_types_agree_with_the_openapi_document() {
        let doc: Value = serde_json::from_str(OPENAPI).expect("document");
        let s = &doc["components"]["schemas"];
        let reauth = || ReAuth(json!({ "fresh_session": true }));
        agrees(s, "Cert", cert());
        reads(s, "Cert", cert());
        agrees(s, "AccountRecord", record());
        reads(s, "AccountRecord", record());
        reads(s, "Device", device());
        reads(s, "DeviceOut", DeviceOut { device: device() });
        reads(
            s,
            "Account",
            Account {
                identity_pub: "k".into(),
                identity_seq: 1,
                approved_only: true,
            },
        );
        reads(
            s,
            "DeviceState",
            DeviceState {
                id: "d".into(),
                state: "active".into(),
                keypackages: 3,
                last_resort_at: Some(1),
            },
        );
        reads(
            s,
            "E2eeMe",
            E2eeMe {
                account: None,
                device: None,
            },
        );
        agrees(
            s,
            "IdentityRotation",
            IdentityRotation {
                old_pub: "k".into(),
                sig: Some("s".into()),
            },
        );
        agrees(
            s,
            "DeviceCert",
            DeviceCert {
                chat_list: None,
                device_id: "d".into(),
                cert: cert(),
            },
        );
        agrees(
            s,
            "IdentityPut",
            IdentityPut {
                identity_pub: "k".into(),
                account: record(),
                rotation: Some(IdentityRotation {
                    old_pub: "k".into(),
                    sig: None,
                }),
                certs: Some(Vec::new()),
                reauth: reauth(),
            },
        );
        reads(
            s,
            "IdentityOut",
            IdentityOut {
                identity_pub: "k".into(),
                identity_seq: 1,
            },
        );
        agrees(
            s,
            "DeviceNew",
            DeviceNew {
                device_id: "d".into(),
                signature_pub: "k".into(),
                history_pub: "h".into(),
                label: "l".into(),
                shared: true,
                share: Some("s".into()),
                cert: Some(cert()),
                keypackages: Vec::new(),
                last_resort: "p".into(),
            },
        );
        reads(s, "BindChallenge", BindChallenge { nonce: "n".into() });
        agrees(
            s,
            "BindReq",
            BindReq {
                nonce: "n".into(),
                sig: "s".into(),
            },
        );
        reads(
            s,
            "RotationRecord",
            RotationRecord {
                seq: 2,
                old_pub: Some("k".into()),
                new_pub: "n".into(),
                sig: Some("s".into()),
                device_id: Some("d".into()),
                at: 1,
            },
        );
        reads(
            s,
            "Directory",
            Directory {
                identity_pub: Some("k".into()),
                identity_seq: Some(1),
                account: Some(record()),
                devices: vec![device()],
                rotations: Vec::new(),
            },
        );
        agrees(
            s,
            "ApproveReq",
            ApproveReq {
                cert: cert(),
                secrets: "s".into(),
            },
        );
        reads(
            s,
            "Approval",
            Approval {
                secrets: "s".into(),
            },
        );
        reads(s, "Share", Share { share: "s".into() });
        agrees(
            s,
            "RevokeRecord",
            RevokeRecord {
                at: 1,
                sig: "s".into(),
            },
        );
        agrees(
            s,
            "RevokeReq",
            RevokeReq {
                reason: Some("lost".into()),
                reauth: Some(reauth()),
                record: Some(RevokeRecord {
                    at: 1,
                    sig: "s".into(),
                }),
            },
        );
    }
}
