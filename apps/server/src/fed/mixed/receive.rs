//! Malformed caller objects reject the authenticated call before any recipient
//! changes. Recipient policy, missing copies and gaps never affect the answer.
use super::*;
use mixed::history::{self, Prefix};
use std::collections::{BTreeMap, BTreeSet};

fn badge_host(wire: &LetterObject) -> Option<String> {
    let payload = wire.binding.split('.').nth(1)?;
    let claims: BindingClaims = serde_json::from_slice(&B64.decode(payload).ok()?).ok()?;
    Some(account(&claims.sub).ok()?.1.to_owned())
}

fn caller_authored(core: &pb::LetterCore, wire: &LetterObject, origin: &Origin) -> bool {
    if core.author.starts_with("p2p:") {
        badge_host(wire).as_deref() == Some(origin.authority())
    } else {
        account(&core.author).is_ok_and(|(_, h)| h == origin.authority())
    }
}

pub(super) fn check_direct(
    state: &AppState,
    origin: &Origin,
    keys: &KeySet,
    msg: &Plain,
) -> sqlx::Result<String> {
    if msg.core.ts > state.clock.unix().saturating_add(300) {
        return Err(invalid());
    }
    if msg.core.author.starts_with("p2p:") {
        mixed_auth::verify_remote(state, origin.as_str(), keys, &msg.wire).map_err(|_| invalid())
    } else {
        check_seal(origin, keys, msg)?;
        Ok(msg.core.author.clone())
    }
}

pub(in crate::fed) async fn validate(
    state: &AppState,
    origin: &Origin,
    request: &DeliverRequest,
) -> sqlx::Result<()> {
    let mut seen = BTreeSet::new();
    let objects = request
        .objects
        .iter()
        .map(|w| (&w.id, w))
        .collect::<BTreeMap<_, _>>();
    if objects.len() != request.objects.len() {
        return Err(invalid());
    }
    let mut checked = BTreeMap::<&String, Plain>::new();
    let mut keys = None;
    for delivery in &request.rcpt {
        let wire = *objects.get(&delivery.object).ok_or_else(invalid)?;
        // The JSON compatibility lane and the sealed lane have their own decoders.
        if wire.seal.is_empty() && super::super::core_fields(&wire.core).is_some() {
            continue;
        }
        let core = pb::decode::<pb::LetterCore>(&wire.core, 128 * 1024).map_err(|_| invalid())?;
        if !core.sealed.is_empty() || !core.kc.is_empty() {
            continue;
        }
        if request.rcpt.len() > 50
            || !delivery.wraps.is_empty()
            || delivery.to.contains('@')
            || !seen.insert((&delivery.object, &delivery.to))
        {
            return Err(invalid());
        }
        if keys.is_none() {
            keys = Some(remembered(state, origin.authority()).await?);
        }
        let issuer = keys.as_ref().ok_or_else(invalid)?;
        let base = state.instance.public_url.as_ref().ok_or_else(invalid)?;
        let host = state.instance.host(&base.origin().ascii_serialization());
        let address = format!("{}@{host}", delivery.to);
        account(&address)?;
        if !checked.contains_key(&wire.id) {
            let msg = Plain::parse(wire.clone())?;
            check_direct(state, origin, issuer, &msg)?;
            crate::fed::forward::validate(origin, issuer, request, &msg)?;
            checked.insert(&wire.id, msg);
        }
        let direct = checked.get(&wire.id).ok_or_else(invalid)?;
        if direct.via(&address) != delivery.via() {
            return Err(invalid());
        }
        // These checks use only bytes in this call. Whether a named person
        // has the parent in their mailbox can never influence a refusal.
        for (i, id) in direct.ancestors().iter().enumerate() {
            let Some(prior) = objects.get(id) else {
                continue;
            };
            let Ok(c) = pb::decode::<pb::LetterCore>(&prior.core, 128 * 1024) else {
                continue;
            };
            if !caller_authored(&c, prior, origin) {
                continue;
            }
            let ancestor = Plain::parse((**prior).clone())?;
            check_direct(state, origin, issuer, &ancestor)?;
            crate::fed::forward::validate(origin, issuer, request, &ancestor)?;
            if ancestor.cid != direct.cid || ancestor.ancestors() != &direct.ancestors()[..i] {
                return Err(invalid());
            }
            if direct.core.parent == *id
                && direct.core.parent_proof
                    != mixed::proof(&prior.core, &direct.core.author, &direct.core.uid)
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

// Start at the named parent, never at whichever root happens to be stored.
// Stop at the first hole: a sibling inserted above it has no entitlement.
pub(super) async fn branch(
    state: &AppState,
    local: &str,
    name: &str,
    request: &DeliverRequest,
    msg: &Plain,
) -> sqlx::Result<(Prefix, Vec<Plain>)> {
    let mut path = Vec::new();
    let mut prefix = Prefix::default();
    for (i, id) in msg.ancestors().iter().enumerate().rev() {
        let supplied = request.objects.iter().find(|o| o.id == *id);
        if let Some(w) = supplied {
            match ancestor(state, local, w.clone()).await {
                Ok(m) => {
                    if m.cid != msg.cid || m.ancestors() != &msg.ancestors()[..i] {
                        return Err(invalid());
                    }
                    path.push(m);
                    continue;
                }
                Err(sqlx::Error::Protocol(_)) => {}
                Err(e) => return Err(e),
            }
        }
        // Reuse only a verified copy this recipient actually has. This is
        // also how a reply to a pre-protobuf parent keeps its original id.
        let mut conn = state.db.acquire().await?;
        match history::held(&mut conn, name, &msg.cid, id).await {
            Ok((old, mut earlier)) => {
                prefix = old;
                earlier.reverse();
                path.extend(earlier);
            }
            Err(sqlx::Error::Protocol(_)) if !path.is_empty() => {
                prefix.gaps = msg.ancestors()[..=i].to_vec();
                prefix.unchecked = supplied.is_some();
            }
            Err(e) => return Err(e),
        }
        break;
    }
    path.reverse();
    prefix.check_earlier(&path)?;
    prefix.check(msg, &path)?;
    Ok((prefix, path))
}
