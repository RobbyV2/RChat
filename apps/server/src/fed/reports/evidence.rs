//! Only successful deliveries create a hold. The bytes come from the durable
//! outbound bundle, so deleting a mailbox before its acknowledgement is safe.
use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_fed::{
    ids, keys,
    reports::{HoldEntry, ItemState, check_items},
};
use serde_json::Value;
use sqlx::{AnyConnection, Row};

use super::*;
use crate::{
    api::reports::letters::reveal,
    db::letters::RemoteBundle,
    identity::{self, BindingClaims},
};

/// The result of checking a reference supplied by the reporting instance.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct FedReportItem {
    /// Message, annotation or event id. Empty for an unverifiable P2P event.
    pub id: String,
    /// The type of evidence, one of `message`, `annotation` or `p2p_event`.
    pub kind: String,
    /// checked, not_delivered_to_you, or not_found.
    pub state: String,
    /// Text visible only in authorized case details while the item can still be verified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

impl FedReportItem {
    fn new(id: &str, kind: &str, state: ItemState, content: Option<String>) -> Self {
        Self {
            id: id.into(),
            kind: kind.into(),
            state: match state {
                ItemState::Checked => "checked",
                ItemState::NotDeliveredToYou => "not_delivered_to_you",
                ItemState::NotFound => "not_found",
            }
            .into(),
            content,
        }
    }
}

struct Held<'a> {
    id: &'a str,
    core: &'a [u8],
    seal: &'a [u8],
    annotation: bool,
}

impl Held<'_> {
    fn signer(&self, state: &AppState) -> Option<String> {
        let seal = pb::decode::<pb::Seal>(self.seal, 8192).ok()?;
        state
            .instance
            .keys
            .jwks()
            .keys
            .into_iter()
            .find(|k| k.kid.as_deref() == Some(&seal.kid))
            .map(|k| k.public)
    }

    /// A local signature also authenticates shared ancestors. A remote object
    /// in the same bundle cannot create evidence against a local account.
    fn verified_author(&self, home: &str, signer: Option<&str>) -> Option<String> {
        let (typ, expected, author, uid) = if self.annotation {
            let ann = pb::decode::<pb::AnnotationCore>(self.core, MAX_BODY).ok()?;
            (
                "ann",
                ids::content_id(b"rchat-letter-ann2\0", self.core),
                ann.actor,
                ann.uid,
            )
        } else if self.seal.is_empty() && signer.is_none() {
            // The original plain-Letters adapter signs the whole delivery and
            // carries no object seal. Its only object is the local sender's.
            let (_, name, _, _, _) = crate::fed::core_fields(self.core)?;
            return (ids::letter_id(self.core) == self.id && api::names::could_be_username(&name))
                .then(|| format!("{name}@{home}"));
        } else {
            let msg = pb::decode::<pb::LetterCore>(self.core, MAX_BODY).ok()?;
            ("msg", ids::letter_id(self.core), msg.author, msg.uid)
        };
        if expected != self.id || address(&author)?.1 != home {
            return None;
        }
        let seal = pb::decode::<pb::Seal>(self.seal, 8192).ok()?;
        let body = pb::decode::<pb::SealBody>(&seal.body, 2048).ok()?;
        let keys = keys::key_set(&[keys::Jwk {
            kid: None,
            public: signer?.into(),
        }])?;
        (body.iss == format!("https://{home}")
            && body.typ == typ
            && body.sub == author
            && body.uid == uid
            && body.id == self.id
            && keys::verified(
                keys.get(&seal.kid)?,
                &[b"rchat-letter-seal2\0".as_slice(), &seal.body].concat(),
                &seal.sig,
            ))
        .then_some(author)
    }

    fn content(&self, req: &ForwardRequest) -> Option<String> {
        if self.annotation {
            let ann = pb::decode::<pb::AnnotationCore>(self.core, MAX_BODY).ok()?;
            if !req.message_ids.contains(&ann.target) {
                return None;
            }
            if !ann.sealed.is_empty() {
                let key = req
                    .sealed_keys
                    .iter()
                    .find(|k| k.message_id == ann.target)?;
                let opened = api::reports::letters::reveal_annotation(
                    &ann.sealed,
                    key.key.as_slice().try_into().ok()?,
                )?;
                return Some(format!(
                    "{}\n{}{}",
                    opened.subject, opened.body, opened.emoji
                ));
            }
            return Some(format!("{}\n{}{}", ann.subject, ann.body, ann.emoji));
        }
        if self.seal.is_empty() {
            let (_, _, title, body, _) = crate::fed::core_fields(self.core)?;
            return Some(format!("{title}\n{body}"));
        }
        let core = pb::decode::<pb::LetterCore>(self.core, MAX_BODY).ok()?;
        if core.sealed.is_empty() {
            return Some(format!("{}\n{}", core.subject, core.body));
        }
        let key = req.sealed_keys.iter().find(|k| k.message_id == self.id)?;
        let opened = reveal(&core, key.key.as_slice().try_into().ok()?)?;
        Some(format!("{}\n{}", opened.subject, opened.body))
    }
}

pub(in crate::fed) async fn hold(
    state: &AppState,
    bundle: &RemoteBundle,
    at: i64,
) -> sqlx::Result<()> {
    let Some(home) = local_host(state) else {
        return Ok(());
    };
    let request = crate::fed::make_request(bundle)
        .ok_or_else(|| sqlx::Error::Protocol("invalid delivered Letter bundle".into()))?;
    let objects = request
        .objects
        .iter()
        .map(|o| Held {
            id: &o.id,
            core: &o.core,
            seal: &o.seal,
            annotation: false,
        })
        .chain(request.anns.iter().map(|a| Held {
            id: &a.aid,
            core: &a.core,
            seal: &a.seal,
            annotation: true,
        }));
    let until = at + i64::from(state.limits.fed_report_hold_days) * DAY;
    let mut tx = db::begin_write(&state.db).await?;
    for item in objects {
        let signer = item.signer(state);
        let Some(author) = item.verified_author(&home, signer.as_deref()) else {
            continue;
        };
        if item.seal.is_empty()
            && (bundle.version != 1
                || item.id != bundle.id
                || author != format!("{}@{home}", bundle.sender))
        {
            continue;
        }
        sqlx::query("INSERT INTO fed_report_hold(id,author,core,seal,signer,until) VALUES($1,$2,$3,$4,$5,$6)
             ON CONFLICT(id) DO UPDATE SET until=excluded.until WHERE fed_report_hold.until < excluded.until")
            .bind(item.id).bind(&author).bind(item.core).bind(item.seal).bind(signer).bind(until)
            .execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO fed_report_hold_hosts(id,host,delivered_at) VALUES($1,$2,$3)
             ON CONFLICT(id,host) DO UPDATE SET delivered_at=excluded.delivered_at
             WHERE fed_report_hold_hosts.delivered_at < excluded.delivered_at",
        )
        .bind(item.id)
        .bind(&bundle.host)
        .bind(at)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

async fn letter_items(
    conn: &mut AnyConnection,
    caller: &str,
    req: &ForwardRequest,
    now: i64,
) -> sqlx::Result<Vec<FedReportItem>> {
    let mut items = Vec::new();
    let Some((_, home)) = address(&req.subject) else {
        return Ok(items);
    };
    for (annotation, ids) in [(false, &req.message_ids), (true, &req.annotation_ids)] {
        let kind = if annotation { "annotation" } else { "message" };
        let mut held = BTreeMap::new();
        let mut text = BTreeMap::new();
        for id in ids {
            let Some(row) = sqlx::query(
                "SELECT h.author,h.core,h.seal,h.signer,h.until,d.host
                FROM fed_report_hold h LEFT JOIN fed_report_hold_hosts d ON d.id=h.id AND d.host=$2
                WHERE h.id=$1 AND h.author=$3 AND h.until>=$4",
            )
            .bind(id)
            .bind(caller)
            .bind(&req.subject)
            .bind(now)
            .fetch_optional(&mut *conn)
            .await?
            else {
                continue;
            };
            let item = Held {
                id,
                core: row.try_get("core")?,
                seal: row.try_get("seal")?,
                annotation,
            };
            if item
                .verified_author(home, row.try_get("signer")?)
                .as_deref()
                != Some(req.subject.as_str())
            {
                continue;
            }
            let delivered: Option<String> = row.try_get("host")?;
            if delivered.is_some() {
                if annotation {
                    let Some(ann) = pb::AnnotationCore::decode(item.core).ok() else {
                        continue;
                    };
                    if !items.iter().any(|m: &FedReportItem| {
                        m.kind == "message" && m.id == ann.target && m.state == "checked"
                    }) {
                        continue;
                    }
                }
                let Some(content) = item.content(req) else {
                    continue;
                };
                text.insert(id, content);
            }
            held.insert(
                id.clone(),
                HoldEntry {
                    author: row.try_get("author")?,
                    until: row.try_get("until")?,
                    delivered_to: delivered.into_iter().collect(),
                },
            );
        }
        for (id, state) in ids
            .iter()
            .zip(check_items(ids, &req.subject, caller, &held, now))
        {
            items.push(FedReportItem::new(id, kind, state, text.remove(id)));
        }
    }
    Ok(items)
}

fn valid_claims(claims: &BindingClaims, subject: &str, now: i64) -> bool {
    claims.sub == subject
        && claims.aud == identity::BINDING_AUD
        && address(subject).is_some_and(|(_, host)| claims.iss == format!("https://{host}"))
        && claims.iat <= now.saturating_add(300)
        && claims.exp > now
        && claims.exp >= claims.iat
        && claims.exp.saturating_sub(claims.iat) <= identity::BINDING_TTL_SECS
}

/// A badge is checked against a previously authenticated instance key, never
/// against a key supplied by the reporter.
pub(super) fn remote_badge(peer: &peers::Record, req: &ForwardRequest, now: i64) -> Option<String> {
    let (input, signature) = req.binding.rsplit_once('.')?;
    let (header, payload) = input.split_once('.')?;
    let head: Value = serde_json::from_slice(&B64.decode(header).ok()?).ok()?;
    let kid = head["kid"].as_str()?;
    if head["alg"] != identity::ALG
        || head["typ"] != "JWT"
        || !peer.current(kid)
        || !keys::verified(
            peer.keys().get(kid)?,
            input.as_bytes(),
            &B64.decode(signature).ok()?,
        )
    {
        return None;
    }
    let claims: BindingClaims = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
    valid_claims(&claims, &req.subject, now).then_some(claims.ik)
}

// Preserve the signed wire and device proof as submitted. Direct messages
// cannot pass the server event schema or its room-bound device certificate.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServerEvidence {
    wire: Value,
    proof: Value,
}

pub(super) fn server_event(raw: &[u8], ik: &str) -> Option<FedReportItem> {
    let ServerEvidence { wire, proof } = serde_json::from_slice(raw).ok()?;
    let ev = &wire["ev"];
    let server = ev["srv"].as_str()?;
    if server.is_empty() || ev["a"] != ik || ev["L"] != "c" {
        return None;
    }
    let checked = rchat_p2p_proto::event2::wire_checks(&wire, Some(server), None, true).ok()?;
    if !rchat_p2p_native::core::acl::wire::certified(&wire, server, Some(&proof)) {
        return None;
    }
    let text = wire["c"]["body"].as_str().unwrap_or_default().to_owned();
    Some(FedReportItem::new(
        &checked.id,
        "p2p_event",
        ItemState::Checked,
        Some(text),
    ))
}

pub(super) async fn check(
    state: &AppState,
    conn: &mut AnyConnection,
    caller: &str,
    req: &ForwardRequest,
    now: i64,
) -> sqlx::Result<Vec<FedReportItem>> {
    match req.kind() {
        ReportKind::Letter => letter_items(conn, caller, req, now).await,
        ReportKind::P2pBadge => {
            let claims = state
                .instance
                .keys
                .signed::<BindingClaims>(&req.binding)
                .filter(|c| valid_claims(c, &req.subject, now));
            Ok(req
                .p2p_events
                .iter()
                .map(|event| {
                    claims
                        .as_ref()
                        .and_then(|c| server_event(event, &c.ik))
                        .unwrap_or_else(|| {
                            FedReportItem::new("", "p2p_event", ItemState::NotFound, None)
                        })
                })
                .collect())
        }
        _ => Ok(Vec::new()),
    }
}
