//! A signed capabilities exchange. Verify the exact answer bytes before
//! interpreting the peer's service levels, policies or clock.

use std::collections::{BTreeMap, BTreeSet};

use prost::Message;

use crate::{
    call::{Origin, Signer},
    health::{HelloOk, TheirPolicy},
    keys::{self, KeySet},
    levels::{SEALED, Service},
    limits::hello::HELLO_BYTES,
    negotiate::{Caps, Level},
    pb::{self, CallHead, Hello, HelloAnswer, HelloRequest, HelloResponse, Malformed, Policy},
    registry::budgets_fit,
};

pub fn answer(signer: &Signer, jti: &[u8], reply: HelloAnswer) -> HelloResponse {
    let answer = reply.encode_to_vec();
    HelloResponse {
        proof_kid: signer.kid.clone(),
        proof: keys::hello_proof(&signer.key, jti, &signer.origin, &answer),
        answer,
    }
}

#[derive(Debug, PartialEq)]
pub struct Peer {
    pub name: String,
    pub version: String,
    pub hello: HelloOk,
    pub endorsements: Vec<pb::KeyEndorsement>,
    /// Sealed mail is optional within the Letters service. A separate refusal
    /// must not close unsealed mail or be lost when we reduce service policy.
    pub sealed_refused: bool,
}

impl Peer {
    /// Only for the authenticated Hello method. Its CallHead signs the request body.
    pub fn caller(head: &CallHead, body: &[u8], served: &KeySet) -> Result<Self, Malformed> {
        let h = pb::decode_ranged::<HelloRequest>(body, HELLO_BYTES)?
            .caller
            .ok_or(Malformed::Range)?;
        if h.instance_id != head.instance_id || h.rev != head.hello_rev {
            return Err(Malformed::Range);
        }
        Self::read(h, &head.iss, &head.kid, served, head.iat, &[])
    }

    pub fn callee(
        origin: &Origin,
        jti: &[u8],
        body: &[u8],
        served: &KeySet,
    ) -> Result<Self, Malformed> {
        let proof = pb::decode::<HelloResponse>(body, HELLO_BYTES)?;
        let key = served.get(&proof.proof_kid).ok_or(Malformed::Range)?;
        if !keys::hello_proof_ok(key, jti, origin.as_str(), &proof.answer, &proof.proof) {
            return Err(Malformed::Range);
        }
        let reply = pb::decode_ranged::<HelloAnswer>(&proof.answer, HELLO_BYTES)?;
        Self::read(
            reply.callee.ok_or(Malformed::Range)?,
            origin.as_str(),
            &proof.proof_kid,
            served,
            reply.now,
            &reply.policy,
        )
    }

    fn read(
        h: Hello,
        origin: &str,
        signer: &str,
        served: &KeySet,
        their_now: i64,
        policies: &[pb::FeaturePolicy],
    ) -> Result<Self, Malformed> {
        let mut majors = BTreeSet::new();
        let mut names = BTreeSet::new();
        let mut listed = BTreeSet::new();
        if h.origin != origin
            || h.software != "rchat"
            || h.rev == 0
            || h.instance_id.is_empty()
            || h.version.is_empty()
            || h.majors.is_empty()
            || h.majors.iter().any(|&v| v == 0 || !majors.insert(v))
            || h.features.iter().any(|f| {
                f.name.is_empty() || f.min == 0 || f.min > f.level || !names.insert(&f.name)
            })
            || !keys::speaks(&h.suites)
            || !served.contains_key(signer)
            || !h.call_kids.iter().any(|k| k == signer)
            || h.call_kids
                .iter()
                .any(|k| !served.contains_key(k) || !listed.insert(k))
        {
            return Err(Malformed::Range);
        }
        let caps = Caps {
            majors: h.majors,
            features: h
                .features
                .into_iter()
                .map(|f| Level {
                    name: f.name,
                    level: f.level,
                    min: f.min,
                })
                .collect(),
        };
        let mut policy = BTreeMap::new();
        let mut sealed_refused = false;
        let mut features = BTreeSet::new();
        for p in policies {
            if !features.insert(&p.name) || caps.feature(&p.name).is_none() {
                return Err(Malformed::Range);
            }
            let value = match p.policy() {
                Policy::Accepted => TheirPolicy::Accepted,
                Policy::Refused => TheirPolicy::Refused,
                Policy::Unspecified => return Err(Malformed::Range),
            };
            if p.name == SEALED {
                sealed_refused = value == TheirPolicy::Refused;
            }
            for svc in Service::ALL {
                if svc.needs().contains(&p.name.as_str()) && svc.listed_by(&caps) {
                    let entry = policy.entry(svc).or_insert(value);
                    if value == TheirPolicy::Refused {
                        *entry = value;
                    }
                }
            }
        }
        let mut budgets = BTreeMap::new();
        let mut services = BTreeSet::new();
        let mut total = 0_u64;
        for b in &h.budgets {
            if b.service.is_empty() || !services.insert(&b.service) {
                return Err(Malformed::Range);
            }
            if let Some(svc) = Service::from_name(&b.service) {
                budgets.insert(svc, b.calls_per_minute);
            } else {
                total += u64::from(b.calls_per_minute);
            }
        }
        let available = u64::from(h.limits.as_ref().map_or(0, |l| l.total_calls_per_minute))
            .checked_sub(total)
            .ok_or(Malformed::Range)?;
        if !budgets_fit(available as u32, &budgets) {
            return Err(Malformed::Range);
        }
        Ok(Peer {
            sealed_refused,
            name: h.name,
            version: h.version,
            endorsements: h.endorsements,
            hello: HelloOk {
                caps,
                id: h.instance_id,
                rev: h.rev,
                policy,
                their_now,
                jwks: served.keys().cloned().collect(),
                call_kids: h.call_kids,
                endorsed: Vec::new(),
                signer: signer.to_string(),
                budgets,
            },
        })
    }
}
