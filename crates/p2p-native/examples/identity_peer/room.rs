//! Join the fresh server created by the browser test. Its short ACL history
//! fits one state response. No direct database or browser state access.
use super::{Result, now};
use rchat_p2p_native::{
    EvalPool,
    core::{
        acl::binding::sign_device_cert2,
        history::dag::Chain,
        host::Eval,
        proto::{event2, keys::KeyPair, limits},
        server::{codes, emit::Plan},
    },
};
use serde_json::{Value, json};

enum Step {
    Redeem,
    Link(String),
    History(String),
    Join(String),
    Confirm(String),
    Reply,
    Done,
}

pub struct Room<'a> {
    room: String,
    step: Step,
    ik: &'a KeyPair,
    dk: &'a KeyPair,
    hello: &'a Value,
    rules: Option<Value>,
    channel: Option<String>,
    worker: EvalPool,
    chain: Option<Chain>,
}

impl<'a> Room<'a> {
    pub fn begin(
        code: &str,
        peer: &str,
        ik: &'a KeyPair,
        dk: &'a KeyPair,
        hello: &'a Value,
    ) -> Result<(Self, Value)> {
        let code = codes::parse(code, false).ok_or("invalid server code")?;
        if !code["peers"].as_array().unwrap().iter().any(|v| v == peer) {
            return Err("code does not name current peer".into());
        }
        let room = code["room"].as_str().unwrap().to_owned();
        let mut request =
            json!({"t":"gredeem","room":room,"secret":code["secret"],"profile":hello["profile"]});
        if let Some(id) = code.get("code") {
            request["code"] = id.clone();
        }
        Ok((
            Self {
                room,
                step: Step::Redeem,
                ik,
                dk,
                hello,
                rules: None,
                channel: None,
                worker: EvalPool::new(&limits::registry().local([]))?,
                chain: None,
            },
            request,
        ))
    }

    pub fn done(&self) -> bool {
        matches!(self.step, Step::Done)
    }

    // Check each signature and room binding before handing it to the ACL evaluator.
    async fn accept(&mut self, w: &Value) -> Result<String> {
        let kind = w["ev"]["t"].as_str().ok_or("missing event type")?;
        let genesis = kind == "genesis";
        let id = event2::wire_checks(
            w,
            (!genesis).then_some(&self.room),
            self.rules.as_ref(),
            true,
        )
        .map_err(|e| e.name())?
        .id;
        if genesis {
            if id != self.room || self.rules.is_some() {
                return Err("unrelated genesis".into());
            }
            self.rules = Some(w["c"]["rules"].clone());
        }
        let acl = w["ev"]["L"] == "a";
        let response=self.worker.run(json!({"op":if acl{"acl"}else{"content"},"room":self.room,"ev":id,"w":w,"now":now()})).await?;
        let result = if acl { &response["out"] } else { &response };
        if result["s"] != if acl { "A" } else { "C" } {
            return Err(format!(
                "room engine refused {kind}: {} {}",
                result["s"], result["why"]
            )
            .into());
        }
        if kind == "channel" && w["c"]["name"] == "general" {
            self.channel = w["c"]["id"].as_str().map(str::to_owned);
        }
        Ok(id)
    }

    async fn sign(&mut self, kind: &str) -> Result<(String, Value)> {
        let content = kind == "msg";
        let side = if content { "c" } else { "a" };
        let ik = self.ik.id();
        let dk = self.dk.id();
        let raw = self
            .worker
            .run(json!({"op":"plan","room":self.room,
            "q":{"t":kind,"L":side,"a":ik,"dev":dk}}))
            .await?;
        let ts = raw["ts"].as_i64().unwrap_or(0).max(now());
        let plan: Plan = serde_json::from_value(raw)?;
        if plan.action(self.chain.as_ref(), content) != "sign" {
            return Err("device chain not ready".into());
        }
        let chain = self.chain.take().unwrap_or_default();
        let prior = Chain {
            seq: chain.seq,
            aprev: chain.aprev.clone(),
            cprev: chain.cprev.clone(),
        };
        let fields = plan.fields(content.then_some(prior), content.then(Vec::new));
        let body = if content {
            let channel = self.channel.as_ref().ok_or("general channel missing")?;
            json!({"body":"hello in the room from native","ch":channel})
        } else {
            let dcert = sign_device_cert2(
                self.ik,
                &self.room,
                &ik,
                &dk,
                fields.iprev.as_deref().unwrap_or(""),
            );
            json!({"idb":{"ik":ik,"dcert":dcert},"profile":self.hello["profile"],"cert":self.hello["certs"][0]})
        };
        let (id, w) = event2::build_event2(
            self.ik,
            self.dk,
            Some(&self.room),
            kind,
            side,
            &body,
            &fields,
            ts,
            self.rules.as_ref(),
        )
        .ok_or("failed to sign room event")?;
        self.accept(&w).await?;
        self.chain = Some(chain.insert(id.clone(), fields.seq, !content));
        Ok((id, json!({"t":"spush","room":self.room,"ev":w})))
    }

    pub async fn message(&mut self, msg: &Value) -> Result<Option<Value>> {
        let kind = msg["t"].as_str().unwrap_or_default();
        let mentions = msg["rooms"]
            .as_array()
            .is_some_and(|rooms| rooms.iter().any(|r| r == &self.room));
        if mentions && kind == "grlink" && !matches!(self.step, Step::Redeem) {
            return Ok(Some(json!({"t":"grlink_ok","rooms":[self.room],"busy":[]})));
        }
        if !mentions && msg["room"] != self.room {
            return Ok(None);
        }
        let ack = |id: &String| {
            msg["ids"]
                .as_array()
                .is_some_and(|list| list.iter().any(|x| x == id))
        };
        let reply = match (&self.step, kind) {
            (Step::Redeem, "gredeemed") => {
                let grant = &msg["ev"];
                if msg["ok"] != true
                    || grant["ev"]["t"] != "add"
                    || grant["c"]["to"] != self.ik.id()
                {
                    return Err("server invitation refused".into());
                }
                let id = event2::wire_checks(grant, Some(&self.room), None, true)
                    .map_err(|e| e.name())?
                    .id;
                self.step = Step::Link(id);
                json!({"t":"grlink","rooms":[self.room]})
            }
            (Step::Link(add), "grlink_ok") if mentions => {
                let request = json!({"t":"swant","rid":1,"room":self.room,"from":[add],"have":[],"limit":64,"state":true});
                self.step = Step::History(add.clone());
                request
            }
            (Step::History(add), "sevents") if msg["rid"] == 1 => {
                let grant = add.clone();
                let events = msg["evs"]
                    .as_array()
                    .filter(|e| e.len() <= 64 && msg["more"] != true)
                    .ok_or("invalid state response")?;
                let mut admitted = false;
                for w in events {
                    admitted |= self.accept(w).await? == grant;
                }
                if !admitted {
                    return Err("missing invitation in server history".into());
                }
                eprintln!("Verified {} server events", events.len());
                let (id, wire) = self.sign("join").await?;
                self.step = Step::Join(id);
                wire
            }
            (Step::Join(id), "sack") if ack(id) => {
                eprintln!("Browser acknowledged native room membership");
                let (id, wire) = self.sign("msg").await?;
                self.step = Step::Confirm(id);
                wire
            }
            (Step::Confirm(id), "sack") if ack(id) => {
                self.step = Step::Reply;
                eprintln!("Browser acknowledged native room message");
                return Ok(None);
            }
            (Step::Reply, "spush") if msg["ev"]["ev"]["t"] == "msg" => {
                let wire = &msg["ev"];
                if wire["c"]["body"] != "hello in the room from browser"
                    || wire["c"]["ch"] != self.channel.as_deref().unwrap_or_default()
                {
                    return Err("unexpected server reply".into());
                }
                let id = self.accept(wire).await?;
                eprintln!("Verified browser room message");
                self.step = Step::Done;
                json!({"t":"sack","room":self.room,"ids":[id]})
            }
            (_, "sack") => return Err("browser refused native room event".into()),
            _ => return Ok(None),
        };
        Ok(Some(reply))
    }
}
