use super::admin::*;
use super::*;
use crate::api::admin::SiteAdmin;
use crate::api::reauth::Session;
use crate::api::test_util::{each_db, mem_user};
use crate::db::{self, NewUser};
use crate::hub::Op;
use crate::ws::At;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde_json::json;

fn group(key: &str) -> PlacementGroup {
    serde_json::from_value(json!({"key":key,"name":"Town hall","realtime":"own","require":["pool=big"],"prefer":["zone=east"]})).unwrap()
}

fn copy(id: &str, tags: &[&str], dedicated: bool) -> PlacementCopy {
    serde_json::from_value(json!({
        "id":id, "origin":1, "roles":["jobs","gateway","embeds"], "tags":tags, "dedicated":dedicated,
        "draining":false,"started_at":100,"sockets":0,"pool":8,"version":"test","api_version":"test",
        "schema_version":1,"placement":1,"older":false,"streams":[],"updated_at":100
    })).unwrap()
}

fn typing(server: Option<&str>) -> WsEvent {
    WsEvent::Typing {
        at: At {
            server: server.map(str::to_owned),
            ..Default::default()
        },
        scope: "c1".into(),
        username: "pat".into(),
        display_name: "Pat".into(),
        until: 1,
    }
}

#[test]
fn copy_and_group_settings_are_checked_before_use() {
    for invalid in ["Pool=x", "k=", "=eu", "key=v,v", "k=v,k=x", "x=x/y", "x=x,"] {
        assert!(
            Config::parse(invalid, false, None)
                .unwrap_err()
                .to_string()
                .contains("RCHAT_TAGS")
        );
    }
    assert!(
        Config::parse("", false, Some("a/b".into()))
            .unwrap_err()
            .to_string()
            .contains("RCHAT_COPY_ID")
    );
    let tags = (0..17).map(|n| format!("k{n}=v")).collect::<Vec<_>>();
    assert!(Config::parse(&tags.join(","), false, None).is_err());
    assert!(Config::parse(&tags[..16].join(","), true, Some("jobs-1".into())).is_ok());
    for key in ["", "default", "ABC", "big/2", &"x".repeat(33)] {
        assert!(group(key).validate().is_err());
    }
    let mut invalid = group("ok");
    assert!(invalid.validate().is_ok());
    invalid.require = tags[..9].to_vec();
    assert!(invalid.validate().is_err());
    invalid.require.clear();
    invalid.store = Some("not valid".into());
    assert!(invalid.validate().is_err());
    assert!(serde_json::from_value::<PlacementMove>(json!({})).is_err());
    assert!(serde_json::from_value::<PlacementMove>(json!({"group":null})).is_ok());
}

#[test]
fn require_prefer_dedicated_draining_and_shared_fallback() {
    let mut v = View {
        bus: true,
        me: 1,
        ..View::default()
    };
    v.catalog.groups.insert("hall".into(), group("hall"));
    v.copies.insert(1, copy("shared", &[], false));
    v.copies
        .insert(2, copy("east", &["pool=big", "zone=east"], true));
    v.copies.insert(3, copy("west", &["pool=big"], true));
    v.recalculate(500);
    assert!(v.works(DEFAULT, "jobs", None));
    assert!(!v.works("hall", "jobs", None));
    assert_eq!(v.pools["hall"].workers[1].eligible, ["east"]);
    v.copies.get_mut(&2).unwrap().draining = true;
    v.recalculate(501);
    assert_eq!(v.pools["hall"].workers[1].eligible, ["west"]);
    v.copies.remove(&3);
    v.recalculate(502);
    assert!(v.pools["hall"].workers[1].fallback);
    v.recalculate(531);
    assert!(!v.works("hall", "jobs", None));
    v.recalculate(532);
    assert!(v.works("hall", "jobs", None));
    assert!(v.works("hall", "embeds", None));
}

#[test]
fn rendezvous_moves_only_the_removed_workers_units() {
    let mut work = PlacementWorkers {
        role: "jobs".into(),
        fallback: false,
        eligible: vec!["a".into(), "b".into(), "c".into()],
    };
    let units: Vec<_> = (0..100).map(|n| n.to_string()).collect();
    let before: Vec<String> = units
        .iter()
        .map(|n| work.choose("hall", n).unwrap().into())
        .collect();
    work.eligible.remove(1);
    assert!(before.iter().any(|id| id == "b"));
    for (unit, old) in units.iter().zip(before) {
        if old != "b" {
            assert_eq!(work.choose("hall", unit).unwrap(), old);
        }
    }
    assert_eq!(queue("embeds", DEFAULT), "embeds");
    assert_eq!(queue("embeds", "hall"), "embeds:hall");
}

#[test]
fn an_older_origin_closes_the_gate_and_a_pool_must_recover() {
    let mut v = PlacementStreamView::default();
    assert!(!v.advance(400, true, true, Some(100)));
    assert!(v.advance(460, true, true, Some(100)));
    assert!(!v.advance(461, false, true, None));
    assert!(!v.advance(462, true, true, None));
    assert!(!v.advance(521, true, true, None));
    assert!(v.advance(522, true, true, None));
    assert!(v.advance(551, true, false, None));
    assert!(!v.advance(552, true, false, None));
    assert!(!v.advance(553, true, true, Some(553)));
    assert!(!v.advance(852, true, true, Some(553)));
    assert!(v.advance(853, true, true, Some(553)));
}

#[tokio::test]
async fn allow_listed_group_events_bypass_replica_dedupe_and_confirm_independently() {
    let (hub, mut out) = Hub::replicated();
    let runtime = hub.placement();
    {
        let mut v = runtime.view.write().unwrap();
        v.me = hub.instance();
        v.bus = true;
        v.config = Some(Config::parse("", false, None).unwrap());
        v.catalog.groups.insert("hall".into(), group("hall"));
        v.catalog.servers.insert("club".into(), "hall".into());
        v.copies
            .insert(hub.instance(), copy("east", &["pool=big"], true));
        v.recalculate(400);
        v.recalculate(460);
    }
    let mut inbox = hub.subscribe();
    let confirmed = tokio::spawn({
        let hub = hub.clone();
        async move { hub.broadcast_confirmed(typing(Some("club"))).await }
    });
    let placed = out.recv().await.unwrap();
    assert!(matches!(&placed.op, Op::GroupBroadcast { group, maxlen:20_000, .. } if group=="hall"));
    hub.broadcast(typing(None));
    let main = out.recv().await.unwrap();
    assert_eq!((main.seq, placed.seq), (1, 1));
    assert!(matches!(&main.op, Op::Broadcast { .. }));
    hub.ingest("460000-0", main, true);
    assert!(!confirmed.is_finished());
    let raw = streams::encode(&placed, true).unwrap();
    assert!(rchat_fed::pb::api::check_wire(&raw));
    runtime.streams.deliver(&hub, "hall", &raw).unwrap();
    let legacy = streams::encode(&placed, false).unwrap();
    runtime.streams.deliver(&hub, "hall", &legacy).unwrap();
    assert!(confirmed.await.unwrap());
    assert!(inbox.try_recv().is_ok());
    assert!(inbox.try_recv().is_ok());
    assert!(inbox.try_recv().is_err());
    assert!(
        runtime
            .streams
            .deliver(
                &hub,
                "hall",
                br#"{"origin":1,"gseq":2,"event":{"type":"resync"}}"#
            )
            .is_err()
    );
    assert!(
        runtime
            .publish_to(&WsEvent::RolesChanged {
                server: "club".into()
            })
            .is_none()
    );
    runtime.note_origin(hub.instance().wrapping_add(1), &Op::Heartbeat, 461);
    assert!(runtime.publish_to(&typing(Some("club"))).is_none());
}

#[test]
fn a_gap_on_a_group_stream_resyncs_only_that_group() {
    use crate::fanout::Topic;
    let hub = Hub::new();
    let c1 = hub.next_conn();
    let c2 = hub.next_conn();
    let mut first = hub.open(c1, &[Topic::Server("club".into())].into());
    let mut other = hub.open(c2, &[Topic::Server("elsewhere".into())].into());
    hub.placement()
        .view
        .write()
        .unwrap()
        .catalog
        .servers
        .insert("club".into(), "hall".into());
    hub.group_gap("hall");
    assert!(first.lagged());
    assert!(first.rx.try_recv().is_ok());
    assert!(!other.lagged());
    assert!(other.rx.try_recv().is_err());
}

#[test]
fn a_move_op_records_both_streams_without_rolling_back_a_newer_catalog() {
    let runtime = Runtime::default();
    let notice = crate::hub::PlacementChange {
        revision: 2,
        at: 200,
        server: Some("club".into()),
        group: Some("new".into()),
        realtime: None,
        pos: [
            ("old".into(), "99-1".into()),
            ("new".into(), "100-0".into()),
        ]
        .into(),
    };
    runtime.notice(&notice, 201);
    assert_eq!(runtime.streams.followed(), ["new", "old"]);
    assert_eq!(runtime.affected_servers("old"), ["club"]);
    let stale = Runtime::default();
    stale.view.write().unwrap().catalog.revision = 3;
    stale.notice(&notice, 201);
    assert!(stale.streams.followed().is_empty());
    assert!(stale.affected_servers("old").is_empty());
}

#[tokio::test]
async fn a_move_is_gated_audited_and_survives_a_cache_reload() {
    for (state, temp) in each_db("placement_move").await {
        NewUser::plain("root").admin(true).add(&state.db).await;
        let token = "placement-test-root".to_owned();
        let created_at = state.clock.unix();
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1,'root',$2)")
            .bind(db::secret_key(&token))
            .bind(created_at)
            .execute(&state.db)
            .await
            .unwrap();
        let session = Session {
            user: db::get_user(&state.db, "root").await.unwrap().unwrap(),
            token,
            created_at,
        };
        let admin = || Operator {
            admin: SiteAdmin::of(session.user.clone()).unwrap(),
            session: session.clone(),
        };
        let cfg = Config::parse("", false, Some("only".into())).unwrap();
        initialize(&state, &cfg, Roles::ALL).await.unwrap();
        let state_arg = || State(state.clone());
        sqlx::query("INSERT INTO servers(name, display_name, created_at) VALUES('club','Club',1)")
            .execute(&state.db)
            .await
            .unwrap();
        crate::api::test_util::add_member(&state.db, "club", "root", 1, 0, created_at).await;
        assert!(
            matches!(SiteAdmin::of(mem_user("pat",false)),Err(e) if e.status()==StatusCode::NOT_FOUND)
        );
        let Json(created) = create_placement_group(state_arg(), admin(), Json(group("hall")))
            .await
            .unwrap();
        assert_eq!(
            created.effective_realtime,
            groups::PlacementRealtime::Shared
        );
        assert!(
            matches!(create_placement_group(state_arg(),admin(),Json(group("hall"))).await,Err(e) if e.status()==StatusCode::CONFLICT)
        );
        let set = |key: &str| {
            Json(PlacementMove {
                group: Some(key.into()),
            })
        };
        assert!(
            matches!(place_server(state_arg(),admin(),Path("missing".into()),set("hall")).await,Err(e) if e.status()==StatusCode::NOT_FOUND)
        );
        assert!(
            matches!(place_server(state_arg(),admin(),Path("club".into()),set("missing")).await,Err(e) if e.status()==StatusCode::NOT_FOUND)
        );
        let _ = place_server(state_arg(), admin(), Path("club".into()), set("hall"))
            .await
            .unwrap();
        let Json(page) = placement_servers(
            state_arg(),
            admin(),
            Path("hall".into()),
            Query(PlacementCursor::default()),
        )
        .await
        .unwrap();
        assert_eq!(page.servers, ["club"]);
        assert!(page.cursor.is_none());
        let runtime = state.hub.placement();
        assert_eq!(runtime.embeds(Some("club")), ("embeds:hall".into(), true));
        assert!(runtime.publish_to(&typing(Some("club"))).is_none());
        let moves:i64 = sqlx::query_scalar("SELECT COUNT(*) FROM instance_audit WHERE action='placement.move' AND actor='root' AND target='club'").fetch_one(&state.db).await.unwrap();
        assert_eq!(moves, 1);
        sqlx::query("UPDATE servers SET name='new' WHERE name='club'")
            .execute(&state.db)
            .await
            .unwrap();
        groups::reload(&state, true).await.unwrap();
        assert_eq!(runtime.embeds(Some("new")).0, "embeds:hall");
        let _ = delete_placement_group(state_arg(), admin(), Path("hall".into()))
            .await
            .unwrap();
        assert_eq!(runtime.embeds(Some("new")).0, "embeds");
        assert!(runtime.embed_queues().contains(&"embeds:hall".into()));
        let remaining: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM placement_servers")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(remaining, 0);
        temp.done(state).await;
    }
}

#[test]
fn store_selection_needs_a_matching_announcement_on_every_copy() {
    let rt = Runtime::default();
    rt.view.write().unwrap().config = Some(
        Config::parse("", false, None)
            .unwrap()
            .with_stores(vec!["asia".into(), "west".into()]),
    );
    let mut other = copy("other", &[], false);
    other.stores.push("west".into());
    other.app_labels.push("primary".into());
    rt.view.write().unwrap().copies.insert(2, other);
    assert_eq!(
        rt.shared_destinations(),
        (vec!["west".to_owned()], vec!["primary".to_owned()])
    );
    rt.view
        .write()
        .unwrap()
        .copies
        .insert(3, copy("legacy", &[], false));
    assert_eq!(rt.shared_destinations(), Default::default());
    {
        let mut v = rt.view.write().unwrap();
        v.copies.remove(&3);
        v.origins.insert(4, Origin::default());
    }
    assert_eq!(rt.shared_destinations(), Default::default());
    let mut available: live::File =
        toml::from_str("[groups.town]\nname='City'\nstore='asia'").unwrap();
    assert!(available.validate().is_err());
    available.stores.push("asia".into());
    available.validate().unwrap();
}
