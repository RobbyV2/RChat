//! The P2P evaluator uses Rc internally. Keep it in a synchronous scope on a
//! blocking worker. Only verified canonical wires and packed records cross
//! back to the database transaction.
use super::*;
use rchat_p2p_native::core::{
    acl::{
        binding::{genesis_bundle, owner_key, sign_device_cert2},
        checkpoint::{CheckpointBody, Transfer, form_of, sign_checkpoint, sum_digest},
        js,
        room::{AclItem, AclRoom, IMPL, PlanReq, Received},
        rules::everyone_bits,
        summary::canonical_summary,
    },
    history::dag::Chain,
    server::emit::Plan,
};
use rchat_p2p_proto::{
    canonical::{canonical_bytes, parse_canonical_bytes},
    event2::{ChainFields, build_event2, wire_checks},
    keys::KeyPair,
};
use zeroize::{Zeroize, Zeroizing};

pub(super) const RULES: i64 = 6;
/// Registry ceiling for bounded table scans only. New admissions use the
/// site's configured limit and restoring an existing room reads its full log.
#[allow(dead_code)]
pub(super) const MAX_ACL: usize = rchat_settings::items::FED_SHARED_ACL_EVENTS.max() as usize;
pub(super) const MAX_WIRE: usize = 64 * 1024;

pub(super) struct Keys {
    pub ik: KeyPair,
    pub dk: KeyPair,
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.ik.sk.zeroize();
        self.dk.sk.zeroize();
    }
}

impl Keys {
    pub fn new() -> Result<Self, ApiError> {
        Ok(Self {
            ik: KeyPair::from_seed(random::array().map_err(ApiError::internal)?),
            dk: KeyPair::from_seed(random::array().map_err(ApiError::internal)?),
        })
    }

    fn binding(room: &str, ik: &str) -> String {
        format!("{room}/{ik}")
    }

    pub fn seal(&self, room: &str, sealer: &secrets::Sealer) -> Result<Vec<u8>, ApiError> {
        let mut raw = Zeroizing::new([0u8; 64]);
        raw[..32].copy_from_slice(&self.ik.sk);
        raw[32..].copy_from_slice(&self.dk.sk);
        let text = Zeroizing::new(b64u(&*raw));
        sealer
            .seal(
                "fed_room_identities",
                "secrets",
                &Self::binding(room, &self.ik.id()),
                &text,
            )
            .ok_or_else(|| {
                unavailable("Configure a database encryption key before sharing servers.")
            })
    }

    pub async fn open(
        state: &AppState,
        tx: &mut AnyConnection,
        room: &str,
        ik: &str,
        sealed: Vec<u8>,
    ) -> Result<Self, ApiError> {
        let text = secrets::open_or_on(
            &db::ring(&state.db),
            tx,
            "fed_room_identities",
            "secrets",
            &Self::binding(room, ik),
            Some(sealed),
            String::new(),
        )
        .await
        .map_err(ApiError::internal)?;
        let raw = Zeroizing::new(bytes_of::<64>(&text).ok_or_else(invalid)?);
        let out = Self {
            ik: KeyPair::from_seed(raw[..32].try_into().expect("identity seed")),
            dk: KeyPair::from_seed(raw[32..].try_into().expect("device seed")),
        };
        if out.ik.id() != ik {
            return Err(invalid());
        }
        Ok(out)
    }
}

pub(super) struct Event {
    pub id: String,
    pub wire: Vec<u8>,
    pub value: Value,
    pub record: Option<Vec<u8>>,
}

impl Event {
    pub fn parse(wire: Vec<u8>) -> Result<Self, ApiError> {
        if wire.len() > MAX_WIRE {
            return Err(invalid());
        }
        let value = parse_canonical_bytes(&wire).ok_or_else(invalid)?;
        let id = rchat_p2p_proto::event2::claimed_id2(&value).ok_or_else(invalid)?;
        Ok(Self {
            id,
            value,
            wire,
            record: None,
        })
    }

    fn from_value(value: Value) -> Result<Self, ApiError> {
        Self::parse(canonical_bytes(&value).ok_or_else(invalid)?)
    }

    pub fn field(&self, key: &str) -> &str {
        self.value["ev"][key].as_str().unwrap_or_default()
    }

    pub fn body(&self, key: &str) -> &str {
        self.value["c"][key].as_str().unwrap_or_default()
    }

    pub fn seq(&self) -> i64 {
        self.value["ev"]["seq"].as_i64().unwrap_or(-1)
    }
    pub fn ts(&self) -> i64 {
        self.value["ev"]["ts"].as_i64().unwrap_or(-1)
    }

    pub fn genesis(keys: &Keys, descriptor: Value, now: i64) -> Result<Self, ApiError> {
        let mut entry = owner_key(&keys.ik, Some(RULES));
        entry.insert("ik".into(), json!(keys.ik.id()));
        entry.insert("dk".into(), json!(keys.dk.id()));
        let mut body = json!({"rules":RULES,"nonce":b64u(&random::array::<16>().map_err(ApiError::internal)?),
            "owners":[entry],"everyone_bits":everyone_bits(),"name":descriptor["name"],"shared":descriptor});
        body["owners"][0] = genesis_bundle(
            &keys.ik,
            &keys.dk.id(),
            body.as_object().ok_or_else(invalid)?,
        )
        .ok_or_else(invalid)?;
        let (_, wire) = build_event2(
            &keys.ik,
            &keys.dk,
            None,
            "genesis",
            "a",
            &body,
            &ChainFields::default(),
            now,
            Some(&json!(RULES)),
        )
        .ok_or_else(invalid)?;
        let mut event = Event::from_value(wire)?;
        let mut room = AclRoom::new(&event.id, Default::default());
        admit(&mut room, &mut event, now)?;
        Ok(event)
    }
}

fn admit(room: &mut AclRoom, event: &mut Event, now: i64) -> Result<(), ApiError> {
    let genesis = event.field("t") == "genesis";
    let checked = wire_checks(
        &event.value,
        (!genesis).then_some(&*room.srv),
        Some(&json!(RULES)),
        true,
    )
    .map_err(|_| invalid())?;
    if checked.id != event.id
        || (genesis && (event.id != *room.srv || event.value["c"]["rules"] != RULES))
        || event.ts() > now.saturating_add(300_000)
    {
        return Err(invalid());
    }
    let verdict = if event.field("L") == "a" {
        room.receive_acl(&event.id, &event.value, now as f64)
    } else {
        room.receive_content(&event.id, &event.value, now as f64)
    };
    match verdict {
        Received::A {
            rec, prov: false, ..
        } => {
            event.record = Some(serde_json::to_vec(&rec.json()).map_err(ApiError::internal)?);
        }
        Received::C { timer: 0, .. } => {}
        Received::P { .. } | Received::H => {
            return Err(unavailable("Waiting for earlier room events."));
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

/// Only ACL records are needed to decide a new message. A device's durable
/// sequence and previous content id come from the log, including after restart.
pub(super) struct Replica {
    pub room: String,
    pub acl: Vec<(String, Vec<u8>, Vec<u8>)>,
    pub chain: Option<Chain>,
    pub heads: Vec<String>,
}

impl Replica {
    pub(super) fn restore(&self) -> Result<AclRoom, ApiError> {
        let items: Vec<_> = self
            .acl
            .iter()
            .map(|(id, wire, record)| {
                Ok(AclItem {
                    id: js::id(id),
                    w: serde_json::from_slice(wire).map_err(ApiError::internal)?,
                    rec: Some(serde_json::from_slice(record).map_err(ApiError::internal)?),
                    hdr: false,
                })
            })
            .collect::<Result<_, ApiError>>()?;
        let mut room = AclRoom::new(&self.room, Default::default());
        let (out, _) = room.restore(&items, Vec::new(), &[], &[], &[], None);
        if !out.refused.is_empty() || !out.lost.is_empty() || room.r.order.len() != items.len() {
            return Err(invalid());
        }
        Ok(room)
    }

    pub fn receive(self, mut event: Event, now: i64) -> Result<Event, ApiError> {
        let mut room = self.restore()?;
        admit(&mut room, &mut event, now)?;
        Ok(event)
    }

    pub fn sign(
        self,
        keys: Keys,
        kind: &'static str,
        body: Value,
        now: i64,
    ) -> Result<Vec<Event>, ApiError> {
        let mut room = self.restore()?;
        Self::emit(&mut room, &keys, self.chain, self.heads, kind, body, now)
    }

    fn emit(
        room: &mut AclRoom,
        keys: &Keys,
        mut chain: Option<Chain>,
        heads: Vec<String>,
        kind: &'static str,
        mut body: Value,
        now: i64,
    ) -> Result<Vec<Event>, ApiError> {
        let mut events = Vec::new();
        let a = keys.ik.id();
        let dev = keys.dk.id();
        let content = matches!(kind, "msg" | "edit" | "redact" | "react" | "pin" | "seal");
        loop {
            let q = PlanReq {
                t: kind.into(),
                l: if content { 'c' } else { 'a' },
                a: a.clone(),
                dev: dev.clone(),
                to: body["to"].as_str().map(str::to_owned),
                ..Default::default()
            };
            let raw = room.plan(&q);
            let plan: Plan = serde_json::from_value(raw.clone()).map_err(ApiError::internal)?;
            let mark = match plan.action(chain.as_ref(), content) {
                "sign" => false,
                "mark" if events.is_empty() => true,
                _ => return Err(invalid()),
            };
            let cprev = chain.as_ref().and_then(|c| c.cprev.clone());
            let fields = plan.fields(chain, (content && !mark).then(|| heads.clone()));
            let ts = now.max(raw["ts"].as_i64().unwrap_or_default());
            if kind == "join" {
                let cert = sign_device_cert2(
                    &keys.ik,
                    &room.srv,
                    &a,
                    &dev,
                    fields.iprev.as_deref().unwrap_or(""),
                );
                body["idb"] = json!({"ik":a,"dcert":cert});
            }
            if kind == "kick" && body.get("seen").is_none() {
                body["seen"] = raw["seen"].clone();
            }
            let empty = json!({});
            let (_, wire) = build_event2(
                &keys.ik,
                &keys.dk,
                Some(&room.srv),
                if mark { "mark" } else { kind },
                if content && !mark { "c" } else { "a" },
                if mark { &empty } else { &body },
                &fields,
                ts,
                Some(&json!(RULES)),
            )
            .ok_or_else(invalid)?;
            let mut event = Event::from_value(wire)?;
            admit(room, &mut event, ts)?;
            chain = Some(Chain {
                seq: fields.seq,
                aprev: Some(event.id.clone()),
                cprev,
            });
            events.push(event);
            if !mark {
                return Ok(events);
            }
        }
    }

    /// Build the initial ACL in one evaluator. Every individual wire still
    /// goes through the ordinary planner and admission checks. Keep device
    /// limits intact, interleaving real joins with channel creation so both
    /// parties acknowledge their causal predecessors.
    pub fn seed(
        self,
        owner: &Keys,
        home: &str,
        channels: Vec<Value>,
        members: Vec<(String, Keys, i64)>,
        at: i64,
    ) -> Result<Vec<Event>, ApiError> {
        let mut room = self.restore()?;
        let mut events = Vec::new();
        let mut channels = channels.into_iter().peekable();
        let mut members = members.into_iter().peekable();
        let mut chain = self.chain;
        let mut time = at;
        while channels.peek().is_some() || members.peek().is_some() {
            if let Some(body) = channels.next() {
                let event = Self::emit(&mut room, owner, chain, vec![], "channel", body, time)?
                    .pop()
                    .ok_or_else(invalid)?;
                chain = Some(Chain {
                    seq: event.seq(),
                    aprev: Some(event.id.clone()),
                    cprev: None,
                });
                events.push(event);
            }
            if let Some((name, keys, joined)) = members.next() {
                time = time.max(joined);
                let body = json!({"to":keys.ik.id(),"dk":keys.dk.id(),"account":name,"host":home});
                let event = Self::emit(&mut room, owner, chain, vec![], "add", body, time)?
                    .pop()
                    .ok_or_else(invalid)?;
                chain = Some(Chain {
                    seq: event.seq(),
                    aprev: Some(event.id.clone()),
                    cprev: None,
                });
                events.push(event);
                events.extend(Self::emit(
                    &mut room,
                    &keys,
                    None,
                    vec![],
                    "join",
                    json!({}),
                    time,
                )?);
            }
        }
        Ok(events)
    }

    /// Reuse a verified ACL for a bounded page. Sequence and chain
    /// pointers are per device, while prev follows the room's content.
    pub fn posts(
        self,
        mut devices: std::collections::HashMap<String, (Keys, Option<Chain>)>,
        posts: Vec<(i64, String, Value, i64)>,
    ) -> Result<Vec<(Event, Option<i64>)>, ApiError> {
        let mut room = self.restore()?;
        let mut heads = self.heads;
        let mut out = Vec::with_capacity(posts.len());
        for (id, ik, body, at) in posts {
            let (keys, chain) = devices.get_mut(&ik).ok_or_else(invalid)?;
            let mut aprev = chain.as_ref().and_then(|c| c.aprev.clone());
            let events = Self::emit(
                &mut room,
                keys,
                chain.take(),
                heads.clone(),
                "msg",
                body,
                at,
            )?;
            for event in events {
                let message = match event.field("t") {
                    "mark" => {
                        aprev = Some(event.id.clone());
                        None
                    }
                    "msg" => {
                        *chain = Some(Chain {
                            seq: event.seq(),
                            aprev: aprev.take(),
                            cprev: Some(event.id.clone()),
                        });
                        heads = vec![event.id.clone()];
                        Some(id)
                    }
                    _ => return Err(invalid()),
                };
                out.push((event, message));
            }
            if chain.is_none() {
                return Err(invalid());
            }
        }
        Ok(out)
    }

    pub fn checkpoint(self, keys: Keys) -> Result<Vec<u8>, ApiError> {
        let mut room = self.restore()?;
        let mut sigs = std::collections::HashMap::new();
        let mut events = Vec::new();
        for (id, wire, _) in self.acl {
            let event = Event::parse(wire)?;
            sigs.insert(
                id,
                event.value["sig"].as_str().ok_or_else(invalid)?.to_owned(),
            );
            events.push(event.value);
        }
        let form = form_of(&room.r.acl, &room.r.store, &|id| sigs[id].clone());
        let cp = sign_checkpoint(
            CheckpointBody {
                srv: js::id(&self.room),
                frontier: form.frontier,
                count: form.count as i64,
                recs: form.digests.recs,
                front: form.digests.front,
                hdrs: form.digests.hdrs,
                sum: sum_digest(&canonical_summary(&room.fresh_summary())),
                imp: IMPL,
                signer: js::id(&keys.ik.id()),
                dev: js::id(&keys.dk.id()),
            },
            &keys.ik,
            &keys.dk,
            Some(RULES),
        );
        let transfer = Transfer {
            cp,
            events,
            ids: form.ids,
            recs: form.recs,
            packed: form.packed,
            front: form.front,
        };
        Ok(transfer.json().into_bytes())
    }
}

// Even a correctly signed checkpoint is only a claim. Verify the bounded
// transfer in full before any of the offered room becomes locally visible.
#[cfg(test)]
pub(super) fn verify(room: &str, bytes: &[u8], now: i64) -> Result<Vec<Event>, ApiError> {
    verify_bounded(room, bytes, now, MAX_ACL)
}

pub(super) fn verify_bounded(
    room: &str,
    bytes: &[u8],
    now: i64,
    limit: usize,
) -> Result<Vec<Event>, ApiError> {
    let transfer: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let events = transfer["events"]
        .as_array()
        .filter(|e| (2..=limit).contains(&e.len()))
        .ok_or_else(invalid)?;
    let mut replica = AclRoom::new(room, Default::default());
    if replica.adopt_checkpoint(&transfer).is_some() {
        return Err(invalid());
    }
    let checked = replica
        .verify_step(now as f64, events.len())
        .ok_or_else(invalid)?;
    if checked["state"] != "verified" {
        return Err(invalid());
    }
    let records = checked["fresh"]
        .as_array()
        .filter(|r| r.len() == events.len())
        .ok_or_else(invalid)?;
    events
        .iter()
        .zip(records)
        .map(|(wire, row)| {
            let mut event = Event::from_value(wire.clone())?;
            if row["id"] != event.id || event.ts() > now.saturating_add(300_000) {
                return Err(invalid());
            }
            event.record = Some(serde_json::to_vec(&row["rec"]).map_err(ApiError::internal)?);
            Ok(event)
        })
        .collect()
}
