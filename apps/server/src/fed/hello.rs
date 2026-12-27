//! Local capabilities and the authenticated handshake.

use prost::Message;
use rchat_fed::{
    call::{Origin, Signer},
    keys::{self, KeySet},
    limits::ranges::NAME_MAX,
    pb::{self, Hello},
};
use sha2::{Digest, Sha256};

use super::{budgets, peers::local_caps};
use crate::{db, instance::Instance, state::AppState};

/// Persist only public thumbprints. Each normal add-then-promote rollout has
/// at least one key in common with the previous configuration.
pub(crate) async fn check_own_keys(db: &db::Db, instance: &Instance) -> anyhow::Result<()> {
    if instance
        .public_url
        .as_ref()
        .is_none_or(|url| url.scheme() != "https")
    {
        return Ok(());
    }
    let configured = instance.keys.call_kids();
    if configured.len() > rchat_fed::limits::hello::CALL_KIDS_MAX {
        tracing::warn!(
            "Too many signing keys for federation. This instance cannot exchange calls."
        );
        return Ok(());
    }
    let mut tx = db::begin_write(db).await?;
    let previous = db::instance::setting(&mut *tx, "fed_call_kids")
        .await?
        .map(|value| serde_json::from_str::<Vec<String>>(&value))
        .transpose()?
        .unwrap_or_default();
    if previous != configured {
        let changed = keys::self_check(&previous, &configured).is_err();
        if changed {
            tracing::warn!("{}", keys::SELF_CHECK_NOTICE);
        }
        for (name, value) in [
            ("fed_call_kids", serde_json::to_string(&configured)?),
            ("fed_key_notice", if changed { "1" } else { "0" }.to_owned()),
        ] {
            sqlx::query(
                "INSERT INTO settings(key,value) VALUES($1,$2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            )
            .bind(name)
            .bind(value)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub(super) fn local(state: &AppState) -> Option<Hello> {
    let endpoint = super::api::discovery(&state.instance)?;
    let call_kids = state.instance.keys.call_kids();
    let public = state
        .instance
        .public_url
        .as_ref()?
        .origin()
        .ascii_serialization();
    let mut hello = Hello {
        software: "rchat".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        instance_id: state.instance.id.clone(),
        origin: public,
        name: state.instance.name.chars().take(NAME_MAX).collect(),
        majors: endpoint.majors,
        features: local_caps()
            .features
            .iter()
            .map(|f| pb::FeatureLevel {
                name: f.name.clone(),
                level: f.level,
                min: f.min,
            })
            .collect(),
        call_kids,
        limits: Some(pb::Limits {
            call_body_kib: state.limits.fed_body_kib as u32,
            file_mib: u32::try_from(state.limits.upload_max_mib).unwrap_or(u32::MAX),
            total_calls_per_minute: state.limits.fed_calls_per_host_minute,
        }),
        budgets: budgets::advertised(&state.limits)
            .into_iter()
            .map(|(service, calls_per_minute)| pb::ServiceBudget {
                service: service.name().to_string(),
                calls_per_minute,
            })
            .collect(),
        suites: vec![u32::from(keys::SUITE.id())],
        ..Default::default()
    };
    // A change of build, public origin, key or feature set invalidates cached capabilities
    // across all workers, without persisting a process-local sequence counter.
    let hash = Sha256::digest(hello.encode_to_vec());
    hello.rev = u64::from_be_bytes(hash[..8].try_into().expect("digest prefix")).max(1);
    // The startup timestamp in an endorsement changes across copies, while the
    // revision above describes the same build and the same ordered key set.
    hello.endorsements = state
        .instance
        .keys
        .endorsements(&hello.origin, state.clock.unix())
        .to_vec();
    Some(hello)
}

/// Grant a single peer the same relay budget the receiving gate enforces.
/// Changes in the number of connected members do not change the identity
/// revision or invalidate every other peer's cached capabilities.
pub(super) fn for_peer(state: &AppState, host: &str, mut hello: Hello) -> Hello {
    if let Some(grant) = hello
        .budgets
        .iter_mut()
        .find(|g| g.service == rchat_fed::levels::Service::Servers.name())
    {
        grant.calls_per_minute = budgets::server_grant(state, host);
    }
    hello
}

pub(super) fn signer(state: &AppState, hello: &Hello) -> Signer {
    let key = state.instance.keys.active();
    Signer {
        key: key.federation_signing_key(),
        kid: key.kid.clone(),
        origin: hello.origin.clone(),
        instance_id: hello.instance_id.clone(),
        hello_rev: hello.rev,
    }
}

pub(super) async fn caller_keys(state: &AppState, origin: &Origin) -> Option<KeySet> {
    let set = state
        .instance
        .verifier
        .federation_keys(origin.as_str())
        .await
        .ok()?;
    keys::key_set(
        &set.keys
            .into_iter()
            .filter(|k| k.kty == keys::KTY)
            .map(|key| keys::Jwk {
                kid: key.kid,
                public: key.public,
            })
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::peers::Record;
    use super::*;
    use crate::{
        api::test_util::{done, temp_state},
        identity::{Keyring, new_seed},
        instance::Instance,
    };
    use rchat_fed::{
        health::{Dir, Event, Op},
        hello::Peer,
        keys::{Jwk, key_set},
    };

    fn rotate(state: &mut AppState, keys: &str) {
        let mut instance = Instance::ephemeral_at("https://peer.example");
        Arc::get_mut(&mut instance).unwrap().keys = Keyring::parse(keys).unwrap();
        state.instance = instance;
    }

    fn signed_hello(state: &AppState) -> (Peer, KeySet) {
        let hello = local(state).unwrap();
        let me = signer(state, &hello);
        let origin = super::super::peers::origin("peer.example").unwrap();
        let jti = [7; 16];
        let answer = rchat_fed::hello::answer(
            &me,
            &jti,
            pb::HelloAnswer {
                callee: Some(hello),
                policy: vec![],
                now: state.clock.unix(),
            },
        );
        let keys = key_set(
            &state
                .instance
                .keys
                .jwks()
                .keys
                .into_iter()
                .map(|k| Jwk {
                    kid: k.kid,
                    public: k.public,
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        let peer = Peer::callee(&origin, &jti, &answer.encode_to_vec(), &keys).unwrap();
        (peer, keys)
    }

    #[tokio::test]
    async fn adding_then_promoting_a_key_keeps_the_link_and_a_replacement_needs_confirmation() {
        let (mut state, path) = temp_state("fed_rotate").await;
        let (old, new, unknown) = (new_seed(), new_seed(), new_seed());
        let now = state.clock.unix();
        rotate(&mut state, &old);
        check_own_keys(&state.db, &state.instance).await.unwrap();
        let mut row = Record::new("peer.example");
        let (peer, keys) = signed_hello(&state);
        let old_kid = peer.hello.signer.clone();
        row.hello(peer, &keys, Dir::Out, now);

        rotate(&mut state, &format!("{old},{new}"));
        check_own_keys(&state.db, &state.instance).await.unwrap();
        let (peer, keys) = signed_hello(&state);
        let new_kid = peer.hello.call_kids[1].clone();
        row.hello(peer, &keys, Dir::Out, now + 1);
        assert!(row.current(&new_kid) && row.current(&old_kid));

        rotate(&mut state, &format!("{new},{old}"));
        check_own_keys(&state.db, &state.instance).await.unwrap();
        assert_eq!(
            db::instance::setting(&state.db, "fed_key_notice")
                .await
                .unwrap()
                .as_deref(),
            Some("0")
        );
        let (peer, keys) = signed_hello(&state);
        assert_eq!(peer.hello.signer, new_kid);
        row.hello(peer, &keys, Dir::Out, now + 2);
        assert!(row.health.pending_keys.is_none());
        assert!(row.health.keys[&new_kid].proven);

        rotate(&mut state, &unknown);
        check_own_keys(&state.db, &state.instance).await.unwrap();
        assert_eq!(
            db::instance::setting(&state.db, "fed_key_notice")
                .await
                .unwrap()
                .as_deref(),
            Some("1")
        );
        let public = db::instance::setting(&state.db, "fed_call_kids")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Vec<String>>(&public).unwrap(),
            state.instance.keys.call_kids()
        );
        assert!(!public.contains(&unknown));
        let (peer, keys) = signed_hello(&state);
        let changed = peer.hello.signer.clone();
        row.hello(peer, &keys, Dir::Out, now + 3);
        assert!(row.pending(&changed));
        assert!(!row.current(&changed));

        let (answer, keys) = signed_hello(&state);
        let mut blocked = row.clone();
        blocked.apply(Event::Op(Op::Block), now + 4);
        assert!(!blocked.trust(answer, &keys, now + 5));
        let (answer, keys) = signed_hello(&state);
        assert!(row.trust(answer, &keys, now + 6));
        assert!(row.keys().contains_key(&changed));
        assert!(row.current(&changed));
        assert!(row.health.pending_keys.is_none());
        done(state, path).await;
    }

    #[tokio::test]
    async fn incoming_refresh_preserves_outbound_clock_holds_and_monotonic_activity() {
        let (mut state, path) = temp_state("fed_clock").await;
        state.clock = crate::clock::Clock::fixed(1_800_000_000);
        rotate(&mut state, &new_seed());
        let mut row = Record::new("peer.example");
        let now = state.clock.unix();
        let (peer, keys) = signed_hello(&state);
        row.hello(peer, &keys, Dir::Out, now - 95);
        row.apply(Event::OutBusy { until: now + 300 }, now);
        let (peer, keys) = signed_hello(&state);
        row.hello(peer, &keys, Dir::In, now);
        assert_eq!(row.health.skew, 95);
        assert_eq!(row.health.holds[&None], now + 300);
        row.contact(Dir::Out, now - 86_400);
        assert_eq!(row.last_contact, Some(now));
        assert_eq!(row.counts(now), (1, 2));
        done(state, path).await;
    }
}
