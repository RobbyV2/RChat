//! An account move carries the identity key, but the destination signs with
//! a fresh device key. Only records signed by that identity follow the move.
use crate::{
    node::contacts::{merge_certs, merge_revocations},
    proto::{
        bytes::bytes_of,
        canonical::int_at_least,
        keys::{self, KeyPair},
    },
    store::Table,
};
use serde_json::{Value, json};

pub fn transferable(name: &str) -> bool {
    use Table::*;
    matches!(
        Table::named(name),
        Some(Identity | Contacts | Rooms | Events | Children | Outbox | Idents | Codes | Dropped)
    )
}

/// Public key IDs are compared to their seeds here. Browser vaults pass the
/// two seeds separately so the host never serializes a secret as JSON.
pub fn valid(ik_seed: &[u8], dk_seed: &[u8], row: &Value) -> bool {
    let (Ok(ik), Ok(dk)) = (ik_seed.try_into(), dk_seed.try_into()) else {
        return false;
    };
    let ik = keys::key_id(&keys::public_of(ik));
    let dk = keys::key_id(&keys::public_of(dk));
    row["id"] == "me"
        && row["moved"].is_null()
        && row["ik"] == ik
        && row["dk"] == dk
        && row["cert"]["dk"] == dk
        && keys::verify_cert(&row["cert"], Some(&ik))
        && row["certs"].is_array()
        && row["revocations"].is_array()
        && keys::verify_profile(&row["profile"], Some(&ik))
        && int_at_least(&row["created"], 0).is_some()
}

/// Storage-native equivalent of the browser's binary reviver.
pub fn tagged_valid(row: &Value) -> bool {
    let tag = |key: &Value| {
        if key.as_object()?.len() != 1 {
            return None;
        }
        bytes_of::<32>(key["$b"].as_str()?)
    };
    let (Some(ik), Some(dk), Some(ik_pk), Some(dk_pk)) = (
        tag(&row["ik"]["sk"]),
        tag(&row["dk"]["sk"]),
        tag(&row["ik"]["pk"]),
        tag(&row["dk"]["pk"]),
    ) else {
        return false;
    };
    let facts = json!({"id":row["id"],"ik":keys::key_id(&ik_pk),"dk":keys::key_id(&dk_pk),
        "moved":row["moved"],"created":row["created"],"cert":row["cert"],
        "certs":row["certs"],"revocations":row["revocations"],"profile":row["profile"]});
    valid(&ik, &dk, &facts)
}

/// The caller holds the fresh device's secret. Return only the public
/// certificate and history to write with it in the import transaction.
pub fn rotate(
    ik_seed: &[u8],
    next: &[u8],
    history: &Value,
    at: i64,
    label: &str,
    kept: usize,
) -> Option<Value> {
    let ik = KeyPair::from_seed(ik_seed.try_into().ok()?);
    let id = ik.id();
    let old = history["dk"].as_str()?;
    let next: &[u8; 32] = next.try_into().ok()?;
    let successor = keys::key_id(next);
    if kept == 0
        || at < 0
        || history["ik"] != id
        || old == successor
        || keys::key_bytes(old).is_none()
    {
        return None;
    }
    let cert = keys::sign_cert(&ik, next, at, label)?;
    let outgoing = keys::sign_revocation(&ik, old, at, Some(&successor))?;
    let prior = history["revocations"].as_array()?;
    let start = prior.len().saturating_sub(kept.saturating_mul(2));
    let prior = merge_revocations(Vec::new(), prior[start..].to_vec(), &id, kept);
    let revocations = merge_revocations(prior, vec![outgoing], &id, kept);
    if !revocations
        .iter()
        .any(|r| r["dk"] == old && r["successor"] == successor)
    {
        return None;
    }
    let old_certs = history["certs"].as_array()?;
    let certs = merge_certs(
        vec![cert.clone()],
        old_certs[..old_certs.len().min(kept)].to_vec(),
        &id,
        &revocations,
        kept,
    );
    Some(json!({"cert": cert,"certs":certs,"revocations":revocations}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_carries_one_matching_pair_of_device_and_identity_keys() {
        let vector: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/move.json")).unwrap();
        for x in vector["excluded"].as_array().unwrap() {
            assert!(!transferable(x.as_str().unwrap()));
        }
        let mut me = vector["lines"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|line| {
                let x: Value = serde_json::from_str(line.as_str()?).ok()?;
                (x[0] == "self").then(|| x[1].clone())
            })
            .unwrap();
        assert!(tagged_valid(&me));
        me["dk"]["sk"] = me["ik"]["sk"].clone();
        assert!(!tagged_valid(&me));
    }

    #[test]
    fn only_signed_history_follows_the_new_certificate() {
        let ik = KeyPair::from_seed([1; 32]);
        let old = KeyPair::from_seed([2; 32]);
        let next = KeyPair::from_seed([3; 32]);
        let other = KeyPair::from_seed([4; 32]);
        let history = json!({"ik":ik.id(), "dk":old.id(),
            "certs":[keys::sign_cert(&ik,&old.pk,1,"before")],
            "revocations":[keys::sign_revocation(&other,&old.id(),1,None)]});
        let result = rotate(&ik.sk, &next.pk, &history, 2, "after", 8).unwrap();
        assert_eq!(result["certs"].as_array().unwrap().len(), 1);
        assert_eq!(result["cert"]["dk"], next.id());
        assert_eq!(result["revocations"].as_array().unwrap().len(), 1);
        let rev = &result["revocations"][0];
        assert!(keys::verify_revocation(rev, Some(&ik.id())));
        assert_eq!(rev["dk"], old.id());
        assert_eq!(rev["successor"], next.id());
        assert!(rotate(&ik.sk, &old.pk, &history, 2, "same", 8).is_none());
        assert!(rotate(&other.sk, &next.pk, &history, 2, "not mine", 8).is_none());
    }
}
