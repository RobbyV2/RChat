use super::*;
use serde_json::json;

fn worker(origin: u32, tags: &[&str], dedicated: bool) -> PlacementCopy {
    serde_json::from_value(json!({
        "id": format!("worker-{origin}"), "origin": origin, "roles":["sfu"],
        "tags":tags, "dedicated":dedicated, "draining":false, "started_at":1,
        "sockets":0, "pool":8, "version":"test", "api_version":"test",
        "schema_version":1, "placement":1, "older":false, "streams":[], "updated_at":10
    }))
    .unwrap()
}

#[test]
fn only_ready_media_workers_compete_for_the_servers_group() {
    let mut view = View::default();
    view.catalog.groups.insert(
        "hall".into(),
        serde_json::from_value(json!({
            "key":"hall", "name":"Town hall", "require":["pool=big"], "prefer":["zone=east"]
        }))
        .unwrap(),
    );
    view.catalog.servers.insert("club".into(), "hall".into());
    view.copies.insert(1, worker(1, &[], false));
    view.copies
        .insert(2, worker(2, &["pool=big", "zone=east"], true));
    view.copies
        .insert(3, worker(3, &["pool=big", "zone=west"], true));
    view.copies
        .insert(4, worker(4, &["pool=big", "zone=east"], true));
    view.copies.get_mut(&4).unwrap().roles = vec!["gateway".into()];
    let all = [1, 2, 3, 4];
    assert_eq!(choose(&view, Some("club"), "call", &all), Some(2));
    assert_eq!(choose(&view, None, "call", &all), Some(1));
    assert_eq!(choose(&view, Some("club"), "call", &[1, 3, 4]), Some(3));
    view.copies.get_mut(&2).unwrap().draining = true;
    view.copies.get_mut(&3).unwrap().older = true;
    assert_eq!(choose(&view, Some("club"), "call", &all), Some(1));
    assert_eq!(choose(&view, Some("club"), "call", &[2, 3, 4]), None);
}

#[test]
fn selection_agrees_across_frontends_and_rebalances_only_the_lost_workers_calls() {
    let mut view = View::default();
    for id in 1..=3 {
        view.copies.insert(id, worker(id, &[], false));
    }
    let mut owners = std::collections::HashSet::new();
    for channel_id in 1..100 {
        let call = unit(&SfuTarget::Voice { channel_id });
        assert_ne!(call, unit(&SfuTarget::Dm { dm_id: channel_id }));
        let owner = choose(&view, None, &call, &[1, 2, 3]).unwrap();
        assert_eq!(choose(&view, None, &call, &[3, 1, 2]), Some(owner));
        owners.insert(owner);
        if owner != 2 {
            assert_eq!(choose(&view, None, &call, &[1, 3]), Some(owner));
        }
    }
    assert_eq!(owners.len(), 3);
    let rid = [7; 32];
    assert_ne!(unit(&SfuTarget::P2p { rid }), hex::encode(rid));
}

// Opt in only on a disposable Redis. Uses two independent connections, an
// isolated call key and expiring entries. No service listener is needed.
#[tokio::test]
#[ignore = "needs a disposable Redis-protocol server at REDIS_URL"]
async fn redis_serializes_joins_and_fences_an_expired_seat() {
    let Some(url) = crate::config::test_env("REDIS_URL") else {
        return;
    };
    let client = redis::Client::open(url.as_str()).unwrap();
    let connect =
        || client.get_connection_manager_with_config(redis::aio::ConnectionManagerConfig::new());
    let (mut a, mut b) = tokio::try_join!(connect(), connect()).unwrap();
    let prefix = format!("sfu-test-{}", crate::identity::random_id());
    let seat = |worker| Lease::new(&prefix, "same-call", worker, crate::identity::random_id());
    let first = seat(10);
    let second = seat(20);
    let (x, y) = tokio::join!(
        first.update(&mut a, "join", Some(10)),
        second.update(&mut b, "join", Some(20))
    );
    let owner = x.unwrap();
    assert_eq!(y, Some(owner));
    let moved = if owner == 10 { 20 } else { 10 };
    assert_eq!(first.update(&mut a, "leave", Some(moved)).await, None);
    assert_eq!(
        first.update(&mut a, "leave", Some(owner)).await,
        Some(owner)
    );
    assert_eq!(
        second.update(&mut b, "renew", Some(owner)).await,
        Some(owner)
    );
    let third = seat(moved);
    assert_eq!(third.update(&mut a, "join", Some(moved)).await, Some(owner));
    assert_eq!(
        second.update(&mut b, "leave", Some(owner)).await,
        Some(owner)
    );
    // Simulate expiration without delaying the test or touching the Redis clock.
    redis::cmd("ZADD")
        .arg(format!("{}:seats", third.key))
        .arg(0)
        .arg(&third.seat)
        .query_async::<i64>(&mut b)
        .await
        .unwrap();
    let next = seat(moved);
    assert_eq!(next.update(&mut a, "join", Some(moved)).await, Some(moved));
    assert_eq!(third.update(&mut b, "renew", Some(owner)).await, None);
    assert_eq!(third.update(&mut b, "leave", Some(moved)).await, None);
    assert_eq!(next.update(&mut a, "leave", Some(moved)).await, Some(moved));
    assert_eq!(first.update(&mut a, "join", None).await, None);
}
