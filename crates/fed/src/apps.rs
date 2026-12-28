//! Map only projected app data to federation payloads. Authentication,
//! authorization, record visibility and the installed contract live above
//! this layer. Dynamic values use the same lossless codec as the public API.

use crate::{
    negotiate::Payload,
    pb::{
        self, AppCall, AppLinkPhase, AppLinkStatement, AppLinkTransfer, AppResult, api,
        app_call::Input, app_result::Data, app_write::Change,
    },
};
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;

impl Serialize for pb::AppValue {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.document
            .as_ref()
            .and_then(api::to_value)
            .ok_or_else(|| serde::ser::Error::custom("invalid app value"))?
            .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for pb::AppValue {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let document = api::from_value(&Value::deserialize(reader)?)
            .ok_or_else(|| serde::de::Error::custom("invalid app value"))?;
        Ok(Self {
            document: Some(document),
        })
    }
}

// Preserve the internally tagged write operation used by the app validator.
// Each variant has its own field allowlist.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase")]
enum Write {
    Create(pb::AppCreate),
    Update(pb::AppUpdate),
    Delete(pb::AppDelete),
}

impl<'de> Deserialize<'de> for pb::AppWrite {
    fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
        let change = match Write::deserialize(reader)? {
            Write::Create(create) => Change::Create(create),
            Write::Update(update) => Change::Update(update),
            Write::Delete(delete) => Change::Delete(delete),
        };
        Ok(Self {
            change: Some(change),
        })
    }
}

impl Serialize for pb::AppWrite {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        #[serde(tag = "op", rename_all = "lowercase")]
        enum WriteRef<'a> {
            Create(&'a pb::AppCreate),
            Update(&'a pb::AppUpdate),
            Delete(&'a pb::AppDelete),
        }
        match self.change.as_ref() {
            Some(Change::Create(create)) => WriteRef::Create(create),
            Some(Change::Update(update)) => WriteRef::Update(update),
            Some(Change::Delete(delete)) => WriteRef::Delete(delete),
            None => return Err(serde::ser::Error::custom("missing write operation")),
        }
        .serialize(serializer)
    }
}

pub const REQUEST: usize = 1024 * 1024;
pub const RESPONSE: usize = 2 * REQUEST;
pub const AUTH: usize = 16 * 1024;
const LINK: usize = 64 * 1024;

// A compressed app dictionary may repeat long names across many records.
// Stop writing the projected view as soon as the whole request/reply is full.
struct Limited(Vec<u8>, usize);

impl io::Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.1 - self.0.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn project(value: &impl Serialize, max: usize) -> Option<Value> {
    let mut out = Limited(Vec::new(), max);
    serde_json::to_writer(&mut out, value).ok()?;
    serde_json::from_slice(&out.0).ok()
}

fn object(bytes: &[u8]) -> Option<Value> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    value.is_object().then_some(value)
}

// Keep the route, the original signed envelope and both typed cases in
// lockstep. A reply signature never authorizes a request with the same nonce.
macro_rules! calls {
    ($($method:ident => $request:ident, $response:ident);+ $(;)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Method { $($method),+ }

        impl Method {
            pub const ALL: &'static [Self] = &[$(Self::$method),+];

            pub fn path(self) -> &'static str {
                match self {
                    $(Self::$method => concat!("/rchat.fed.v1.AppsService/", stringify!($method))),+
                }
            }

            pub fn reply_path(self) -> &'static str {
                match self {
                    $(Self::$method => concat!("/rchat.fed.v1.AppsService/", stringify!($method), "/Reply")),+
                }
            }

            fn input(self, value: &Value) -> Option<Input> {
                Some(match self {
                    $(Self::$method => Input::$method(Deserialize::deserialize(value).ok()?)),+
                })
            }

            fn arguments(self, input: Input) -> Option<Value> {
                match (self, input) {
                    $((Self::$method, Input::$method(v)) => project(&v, REQUEST),)+
                    _ => None,
                }
            }

            fn data(self, value: &Value) -> Option<Data> {
                Some(match self {
                    $(Self::$method => Data::$method(Deserialize::deserialize(value).ok()?)),+
                })
            }

            fn result(self, data: Data) -> Option<Value> {
                match (self, data) {
                    $((Self::$method, Data::$method(v)) => project(&v, RESPONSE),)+
                    _ => None,
                }
            }

            pub fn encode(self, nonce: [u8; 16], format: Payload, request: &Value) -> Option<Vec<u8>> {
                let payload = encode(format, request, REQUEST, || self.call(request))?;
                Some(match self {
                    $(Self::$method => pb::$request { nonce: nonce.to_vec(), payload }.encode_to_vec()),+
                })
            }

            pub fn read(self, body: &[u8]) -> Option<([u8; 16], Payload, Value)> {
                let (nonce, payload) = match self {
                    $(Self::$method => {
                        let msg = pb::decode::<pb::$request>(body, REQUEST + 64).ok()?;
                        (msg.nonce, msg.payload)
                    }),+
                };
                let nonce = nonce.try_into().ok()?;
                if payload.len() > REQUEST { return None }
                let format = Payload::detect(&payload);
                let request = match format {
                    Payload::Json => object(&payload)?,
                    Payload::Protobuf => self.request(pb::decode_ranged(&payload, REQUEST).ok()?)?,
                };
                Some((nonce, format, request))
            }

            pub fn answer(self, authorization: String, payload: Vec<u8>) -> Vec<u8> {
                match self {
                    $(Self::$method => pb::$response { authorization, payload }.encode_to_vec()),+
                }
            }

            // Do not project or re-encode a response before signature verification.
            pub fn unpack(self, body: &[u8]) -> Option<(String, Vec<u8>)> {
                let (authorization, payload) = match self {
                    $(Self::$method => {
                        let msg = pb::decode::<pb::$response>(body, RESPONSE + AUTH + 64).ok()?;
                        (msg.authorization, msg.payload)
                    }),+
                };
                if authorization.is_empty() || authorization.len() > AUTH || payload.is_empty() || payload.len() > RESPONSE {
                    return None;
                }
                Some((authorization, payload))
            }
        }
    };
}

calls! {
    Open => AppsServiceOpenRequest, AppsServiceOpenResponse;
    Page => AppsServicePageRequest, AppsServicePageResponse;
    Write => AppsServiceWriteRequest, AppsServiceWriteResponse;
    Run => AppsServiceRunRequest, AppsServiceRunResponse;
    Signal => AppsServiceSignalRequest, AppsServiceSignalResponse;
    DocState => AppsServiceDocStateRequest, AppsServiceDocStateResponse;
    DocEdit => AppsServiceDocEditRequest, AppsServiceDocEditResponse;
    Subscribe => AppsServiceSubscribeRequest, AppsServiceSubscribeResponse;
    Push => AppsServicePushRequest, AppsServicePushResponse;
    Revoked => AppsServiceRevokedRequest, AppsServiceRevokedResponse;
}

// A writer already checked its projected size before commit. If a supported
// app document exceeds the structured codec's limits or expands beyond the
// envelope budget, sign its existing bounded representation instead. There
// is one network call and no retry of a possibly committed mutation.
fn encode<M: Message>(
    format: Payload,
    value: &Value,
    max: usize,
    protobuf: impl FnOnce() -> Option<M>,
) -> Option<Vec<u8>> {
    if !value.is_object() {
        return None;
    }
    if format == Payload::Protobuf
        && let Some(message) = protobuf()
        && message.encoded_len() <= max
    {
        return Some(message.encode_to_vec());
    }
    let bytes = serde_json::to_vec(value).ok()?;
    (bytes.len() <= max).then_some(bytes)
}

impl Method {
    fn call(self, request: &Value) -> Option<AppCall> {
        // Preserve invalid forms for the normal domain gate. In particular,
        // a null dry_run must never turn into an omitted flag and run a write.
        let lease = match request.get("lease") {
            Some(value) => Some(value.as_str()?.to_owned()),
            None => None,
        };
        let fields = request.as_object()?.len();
        let identity = 3 + usize::from(lease.is_some());
        let input = match self {
            Self::Push if fields == identity + 2 && request["data"] == json!({"reload":true}) => {
                Input::Push(pb::AppPush {
                    seq: request["seq"].as_i64()?,
                    reload: true,
                })
            }
            Self::Revoked if fields == 3 && lease.is_none() => Input::Revoked(pb::AppEmpty {}),
            Self::Push | Self::Revoked => return None,
            Self::Run
                if ["confirmed", "dry_run"].iter().any(|key| {
                    request["input"]
                        .get(*key)
                        .is_some_and(|value| !value.is_boolean())
                }) =>
            {
                return None;
            }
            _ if fields == identity + 1 => self.input(request.get("input")?)?,
            _ => return None,
        };
        Some(AppCall {
            app: request["app"].as_i64()?,
            member: request["member"].as_str()?.to_owned(),
            session: request["session"].as_str()?.to_owned(),
            lease,
            input: Some(input),
        })
    }

    fn request(self, call: AppCall) -> Option<Value> {
        let mut request = json!({"member":call.member, "session":call.session, "app":call.app});
        if let Some(lease) = call.lease {
            request["lease"] = lease.into();
        }
        let mut input = self.arguments(call.input?)?;
        match self {
            Self::Push => {
                request["seq"] = input["seq"].take();
                request["data"] = json!({"reload":input["reload"]});
            }
            Self::Revoked => {}
            Self::Run => {
                // Missing flags have a domain default of false.
                for key in ["confirmed", "dry_run"] {
                    if input[key].is_null() {
                        input.as_object_mut()?.remove(key);
                    }
                }
                request["input"] = input;
            }
            _ => request["input"] = input,
        }
        (serde_json::to_vec(&request).ok()?.len() <= REQUEST).then_some(request)
    }

    pub fn reply_payload(self, format: Payload, reply: &Value) -> Option<Vec<u8>> {
        encode(format, reply, RESPONSE, || {
            let data = match self {
                Self::Push | Self::Revoked => reply,
                _ => reply.get("data")?,
            };
            Some(AppResult {
                expires_at: reply.get("expires_at").and_then(Value::as_i64),
                lease: reply
                    .get("lease")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                data: Some(self.data(data)?),
            })
        })
    }

    /// Decode only after checking the exact received bytes and reply nonce.
    pub fn read_reply(self, bytes: &[u8]) -> Option<Value> {
        if bytes.len() > RESPONSE {
            return None;
        }
        if Payload::detect(bytes) == Payload::Json {
            return object(bytes);
        }
        let response = pb::decode_ranged::<AppResult>(bytes, RESPONSE).ok()?;
        let data = self.result(response.data?)?;
        let value = match (self, response.lease, response.expires_at) {
            (Self::Subscribe, Some(lease), Some(expires_at)) => {
                json!({"data":data, "lease":lease, "expires_at":expires_at})
            }
            (Self::Subscribe, ..) => return None,
            (Self::Push | Self::Revoked, None, None) => data,
            (_, None, None) => json!({"data":data}),
            _ => return None,
        };
        (serde_json::to_vec(&value).ok()?.len() <= RESPONSE).then_some(value)
    }
}

fn transfer(mut value: Value) -> Option<AppLinkTransfer> {
    let phase = match value["phase"].as_str()? {
        "probe" => AppLinkPhase::Probe,
        "permit" => AppLinkPhase::Permit,
        "data" => AppLinkPhase::Data,
        "receipt" => AppLinkPhase::Receipt,
        _ => return None,
    };
    value["phase"] = (phase as i32).into();
    serde_json::from_value(value).ok()
}

/// Convert an approved local projection before signing it. The transport
/// receipt is unchanged and carries no authority to advance link state.
pub fn link_payload(format: Payload, send: bool, bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > LINK {
        return None;
    }
    if format == Payload::Json {
        return Some(bytes);
    }
    let payload = if send {
        transfer(object(&bytes)?)?.encode_to_vec()
    } else {
        serde_json::from_slice::<AppLinkStatement>(&bytes)
            .ok()?
            .encode_to_vec()
    };
    Some(if payload.len() <= LINK {
        payload
    } else {
        bytes
    })
}

/// The signed RPC name determines the only allowed type of statement.
pub fn link_statement(send: bool, bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.is_empty() || bytes.len() > LINK {
        return None;
    }
    if Payload::detect(&bytes) == Payload::Json {
        return Some(bytes);
    }
    let json = if send {
        let message = pb::decode_ranged::<AppLinkTransfer>(&bytes, LINK).ok()?;
        let phase = match message.phase() {
            AppLinkPhase::Probe => "probe",
            AppLinkPhase::Permit => "permit",
            AppLinkPhase::Data => "data",
            AppLinkPhase::Receipt => "receipt",
            AppLinkPhase::Unspecified => return None,
        };
        if (phase == "data") != message.values.is_some() {
            return None;
        }
        let mut frame = project(&message, LINK)?;
        frame["phase"] = phase.into();
        if message.values.is_none() {
            frame.as_object_mut()?.remove("values");
        }
        serde_json::to_vec(&frame).ok()?
    } else {
        let message = pb::decode_ranged::<AppLinkStatement>(&bytes, LINK).ok()?;
        serde_json::to_vec(&message).ok()?
    };
    (json.len() <= LINK).then_some(json)
}
