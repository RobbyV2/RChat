// All hosts read the same download grants. Only the instance issues them.
pub use rchat_p2p_proto::hosted::{Grant, TOKEN_TTL, host_key, issue, valid_peer_id, verify};
pub use rchat_p2p_proto::signal::relay_hosts;
#[cfg(test)]
pub use rchat_p2p_proto::signal::{RELAY_HOSTS_MAX, relay_host};

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};

    // The same cases as the client's cleanHost (relays.test.ts).
    const HOSTS: &str = "../web/app/lib/__tests__/fixtures/relay_hosts.json";

    #[test]
    fn relay_hosts_are_plain_hosts_only() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(HOSTS);
        let doc: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
        let good = doc["good"].as_array().expect("good");
        let bad = doc["bad"].as_array().expect("bad");
        assert!(good.len() > 10 && bad.len() > 20);
        for case in good {
            let (raw, clean) = (case[0].as_str().expect("raw"), case[1].as_str());
            assert_eq!(relay_host(raw).as_deref(), clean, "{raw}");
        }
        for raw in bad {
            let raw = raw.as_str().expect("bad host");
            assert!(relay_host(raw).is_none(), "{raw}");
        }
        assert_eq!(
            relay_hosts(vec!["a.example".into(), "A.example".into()]).unwrap(),
            vec!["a.example".to_string()]
        );
        assert!(
            relay_hosts(vec![
                "a".into(),
                "b".into(),
                "c".into(),
                "d".into(),
                "e".into()
            ])
            .is_err()
        );
        assert!(relay_hosts(vec!["ok.example".into(), "bad host".into()]).is_err());
        assert!(relay_hosts(Vec::new()).unwrap().is_empty());
    }

    fn grant() -> Grant {
        Grant {
            v: 1,
            message_id: 7,
            p2p_id: "f".repeat(32),
            requester: "bob".to_string(),
            hoster: "alice".to_string(),
            hoster_peer: "peer-a".to_string(),
            requester_peer: "peer-b".to_string(),
            exp: 1_000,
        }
    }

    #[test]
    fn tokens_are_checked_with_the_hosters_key_until_they_expire() {
        let token = issue("secret", &grant());
        let key = host_key("secret", "alice", "peer-a");
        assert_eq!(verify(&key, &token, 999), Some(grant()));
        assert_eq!(verify(&key, &token, 1_000), None, "expired");
        for other in [
            host_key("other", "alice", "peer-a"),
            host_key("secret", "mallory", "peer-a"),
            host_key("secret", "alice", "peer-x"),
        ] {
            assert_eq!(verify(&other, &token, 0), None, "another key");
        }
        let (payload, sig) = token.split_once('.').expect("two parts");
        let mut forged = grant();
        forged.requester = "mallory".to_string();
        let forged_payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&forged).expect("json"));
        assert_eq!(verify(&key, &format!("{forged_payload}.{sig}"), 0), None);
        assert_eq!(verify(&key, payload, 0), None);
        assert_eq!(verify(&key, "", 0), None);
        let mut old = grant();
        old.v = 2;
        assert_eq!(verify(&key, &issue("secret", &old), 0), None);
        assert_ne!(
            host_key("secret", "alice", "peer-a"),
            host_key("secret", "alice\0peer", "-a"),
            "fields are kept apart"
        );
    }

    // The same vector is checked by the app in apps/web/app/lib/__tests__/p2p_serve.test.ts.
    #[test]
    fn tokens_match_the_vector_the_app_checks() {
        let grant = Grant {
            exp: 4_102_444_800,
            ..grant()
        };
        assert_eq!(
            hex::encode(host_key("secret", "alice", "peer-a")),
            "41c3150761935a54207ccffc105ef1bf167f5fbabe7a3a57e54d0a2aaeeb9d04"
        );
        assert_eq!(issue("secret", &grant), VECTOR);
    }

    const VECTOR: &str = "eyJ2IjoxLCJtIjo3LCJmIjoiZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmZmYiLCJyIjoiYm9iIiwiaCI6ImFsaWNlIiwiaHAiOiJwZWVyLWEiLCJycCI6InBlZXItYiIsImV4cCI6NDEwMjQ0NDgwMH0.L7mKruWXwN9UL2xjXyqzUCW88A_LJAfvWoJzRpWiLfo";

    #[test]
    fn peer_ids_are_short_plain_names() {
        assert!(valid_peer_id(&"a".repeat(32)));
        assert!(valid_peer_id("peer-a_1"));
        for bad in ["", "a b", "a\0b", "ä", &"a".repeat(65)] {
            assert!(!valid_peer_id(bad), "{bad:?}");
        }
    }
}
