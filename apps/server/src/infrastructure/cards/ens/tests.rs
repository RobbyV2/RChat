use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::*;
use crate::api::{
    reauth::Session,
    test_util::{done, mem_user, temp_state},
};
use crate::db;
use crate::infrastructure::cards::publish;
use crate::instance::Instance;

const NOW: i64 = 1_800_000_000;
const NAME: &str = "foo.eth";

fn encoded(record: Option<&str>) -> String {
    let mut data = vec![0u8; if record.is_some() { 256 } else { 160 }];
    data[31] = 64;
    data[63] = 3;
    data[95] = if record.is_some() { 160 } else { 64 };
    data[127] = 32;
    if let Some(record) = record {
        data[159] = 66;
        data[160..226].copy_from_slice(record.as_bytes());
    }
    format!("0x{}", hex::encode(data))
}

fn node(at: i64, text: String, alter: impl Fn(u64, &mut Value) + Send + Sync + 'static) -> Helios {
    // Respond only to the exact protocol we expect. In particular, the EVM
    // call must be for the selected height, proxy and text key.
    Helios {
        fixture: Some(Arc::new(move |request| {
            assert_eq!(request["jsonrpc"], "2.0");
            let id = request["id"].as_u64().unwrap();
            let (method, params, result) = match id {
                0 => ("web3_clientVersion", json!([]), json!("helios/0.12.1")),
                1 => ("eth_chainId", json!([]), json!("0x1")),
                2 => ("eth_syncing", json!([]), json!(false)),
                3 | 5 => (
                    "eth_getBlockByNumber",
                    json!([if id == 3 { "latest" } else { "0xabcdef" }, false]),
                    json!({"number":"0xabcdef", "hash":format!("0x{}", "11".repeat(32)),
                    "timestamp": format!("0x{at:x}"), "transactions":[]}),
                ),
                4 => (
                    "eth_call",
                    json!([{"to":"0xeeeeeeee14d718c2b47d9923deab1335e144eeee",
                    "input":format!("0x{}",hex::encode(card_query(NAME).unwrap()))}, "0xabcdef"]),
                    json!(text),
                ),
                _ => panic!("unexpected RPC"),
            };
            assert_eq!(
                request,
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            );
            let mut reply = json!({"jsonrpc":"2.0","id":id,"result":result});
            alter(id, &mut reply);
            serde_json::to_vec(&reply).unwrap()
        })),
    }
}

#[test]
fn only_explicit_literal_loopback_nodes_are_accepted() {
    let configured = |rpc| Config::default().with_helios(rpc);
    assert!(configured(None).unwrap().helios.is_none());
    for raw in ["http://127.0.0.1:8545", "http://[::1]:8545/"] {
        assert!(configured(Some(raw)).unwrap().helios.is_some());
    }
    for raw in [
        "",
        "https://node.example",
        "http://localhost:8545",
        "http://127.1:8545",
        "http://127.0.0.2:8545",
        "http://[::ffff:127.0.0.1]:8545",
        "http://127.0.0.1:0",
        "http://127.0.0.1:080",
        "http://127.0.0.1:8545/path",
        "http://user@127.0.0.1:8545",
        "http://127.0.0.1:8545?extra",
        "http://127.0.0.1:8545#fragment",
    ] {
        assert!(configured(Some(raw)).is_err(), "{raw}");
    }
}

#[tokio::test]
async fn only_a_current_operator_can_resolve_and_the_result_is_just_a_record() {
    let (mut state, path) = temp_state("ens_card").await;
    state.instance = Instance::ephemeral_at("https://chat.example");
    state.cards = Config::parse(true, 7, false, None)
        .unwrap()
        .with_client_cid(Some(&rchat_netcard::raw_cid(b"client")))
        .unwrap();
    let anchor = publish::get(&state, true, None).await.unwrap();
    let record = format!("ipfs://{}", anchor.info.cid);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let calls = Arc::clone(&seen);
    state.cards.helios = Some(node(
        state.clock.unix(),
        encoded(Some(&record)),
        move |id, _| {
            calls.lock().unwrap().push(id);
        },
    ));
    let request = |session| {
        admin_resolve_ens(
            State(state.clone()),
            AuthedSession(session),
            Path(NAME.into()),
        )
    };
    let member = Session {
        user: mem_user("member", false),
        token: String::new(),
        created_at: 0,
    };
    assert_eq!(
        request(member).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );

    db::NewUser::plain("owner").admin(true).add(&state.db).await;
    let owner = Session {
        user: db::get_user(&state.db, "owner").await.unwrap().unwrap(),
        token: "ens-test".into(),
        created_at: state.clock.unix(),
    };
    assert_eq!(
        request(owner.clone()).await.unwrap_err().status(),
        StatusCode::NOT_FOUND
    );
    assert!(seen.lock().unwrap().is_empty());
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'owner',$2)")
        .bind(db::secret_key(&owner.token))
        .bind(owner.created_at)
        .execute(&state.db)
        .await
        .unwrap();
    let Json(result) = request(owner).await.unwrap();
    assert_eq!(*seen.lock().unwrap(), [0, 1, 2, 3, 4, 5]);
    assert_eq!(
        serde_json::to_value(&result).unwrap(),
        json!({
            "name": NAME, "source":"operator_rpc", "block":0xabcdef, "card":record
        })
    );
    let cid = result.card.strip_prefix("ipfs://").unwrap();
    assert!(
        rchat_network_wasm::address_card::address_anchor(
            cid,
            &anchor.bytes,
            state.clock.unix() as f64
        )
        .is_some()
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_missing_or_invalid_name_and_an_unconfigured_node_never_send() {
    let no_send = node(NOW, String::new(), |_, _| panic!("unexpected RPC"));
    for name in [
        "../",
        "user@example",
        "a..eth",
        "xn--test.eth",
        "é.eth",
        "Foo.eth",
    ] {
        assert_eq!(
            lookup(Some(&no_send), name.into(), NOW)
                .await
                .unwrap_err()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        lookup(None, NAME.into(), NOW).await.unwrap_err().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let other_client = node(NOW, String::new(), |id, response| {
        assert_eq!(id, 0);
        response["result"] = json!("other-client/1.2.3");
    });
    assert_eq!(
        lookup(Some(&other_client), NAME.into(), NOW)
            .await
            .unwrap_err()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    let empty = node(NOW, encoded(None), |_, _| {});
    assert_eq!(
        lookup(Some(&empty), NAME.into(), NOW)
            .await
            .unwrap_err()
            .status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn reject_wrong_chain_syncing_stale_head_reorg_bad_envelopes_and_offchain_answers() {
    let valid = encoded(Some(&format!("ipfs://{}", rchat_netcard::raw_cid(b"card"))));
    for (step, key, wrong) in [
        (1, "result", json!("0xaa36a7")),
        (1, "result", json!("0x01")),
        (2, "result", json!(true)),
        (2, "result", json!({"currentBlock":"0xabc"})),
        (3, "result", json!(null)),
        (4, "jsonrpc", json!("1.0")),
        (4, "id", json!(5)),
        (4, "result", json!("0x123")),
        (4, "result", json!("0x00")),
        (4, "result", json!("0".repeat(2049))),
        (
            4,
            "error",
            json!({"code":3,"data":"0x556f1830","message":"https://bad.example"}),
        ),
        (
            5,
            "result",
            json!({"number":"0xabcdef","hash":format!("0x{}", "22".repeat(32)), "timestamp":format!("0x{NOW:x}")}),
        ),
    ] {
        let rpc = node(NOW, valid.clone(), move |id, reply| {
            if id == step {
                reply[key] = wrong.clone();
            }
        });
        let error = lookup(Some(&rpc), NAME.into(), NOW).await.unwrap_err();
        assert!(!error.error().contains("bad.example"));
    }
    for at in [NOW - 121, NOW + 16] {
        let rpc = node(at, valid.clone(), |id, _| assert!(id <= 3));
        assert_eq!(
            lookup(Some(&rpc), NAME.into(), NOW)
                .await
                .unwrap_err()
                .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    let duplicate = Helios {
        fixture: Some(Arc::new(|request| {
            assert_eq!(request["id"], 0);
            br#"{"jsonrpc":"2.0","id":7,"id":0,"result":"helios/0.12.1"}"#.to_vec()
        })),
    };
    assert_eq!(
        lookup(Some(&duplicate), NAME.into(), NOW)
            .await
            .unwrap_err()
            .status(),
        StatusCode::BAD_GATEWAY
    );
}
