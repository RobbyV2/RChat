use rchat_placement::*;
use std::collections::BTreeSet;

const MIB: u64 = 1 << 20;

fn ask<'a>(class: Class, site: Option<&'a Site>, place: Option<&'a [(Class, Row)]>) -> Ask<'a> {
    Ask {
        class,
        site,
        place,
        p2p: false,
        level: Level::Plain,
        public_place: false,
        own_node: true,
        saved: None,
        this_upload: None,
        uploader: Uploader::Account,
        size: MIB,
    }
}

fn set(stores: &[Store]) -> BTreeSet<Store> {
    stores.iter().copied().collect()
}

fn site_with(class: Class, row: Row, ready: &[Store]) -> Site {
    let mut s = shipped_site(25 * MIB);
    for (c, r) in s.rows.iter_mut() {
        if *c == class {
            *r = row.clone();
        }
    }
    s.ready = set(ready);
    s
}

#[test]
fn shipped_rows_keep_attachments_local() {
    let site = shipped_site(25 * MIB);
    assert!(check_rows(&site.rows, None, false).is_ok());
    for (c, r) in &site.rows {
        assert_ne!(r.default, Store::Arweave, "{c:?}");
        assert!(r.forced.is_none());
        assert!(r.tiers.is_none());
    }
    let p = decide(&ask(Class::Attachment, Some(&site), None)).unwrap();
    assert_eq!(p.store(), Store::Instance);
    assert_eq!(p.exposure(), Exposure::Clear);
    assert_eq!(p.size_cap(), Some(25 * MIB));
    let b = decide(&ask(Class::ClientBuild, Some(&site), None)).unwrap();
    assert_eq!((b.store(), b.exposure()), (Store::Ipfs, Exposure::Clear));
}

#[test]
fn a_site_can_force_every_class_into_ipfs() {
    let mut site = shipped_site(25 * MIB);
    for (_, r) in site.rows.iter_mut() {
        r.allowed = set(&[Store::Ipfs]);
        r.default = Store::Ipfs;
        r.forced = Some(Store::Ipfs);
    }
    assert!(check_rows(&site.rows, None, false).is_ok());
    for c in CLASSES {
        let mut a = ask(c, Some(&site), None);
        a.saved = Some(Store::Instance);
        assert_eq!(decide(&a).unwrap().store(), Store::Ipfs, "{c:?}");
        a.this_upload = Some(Store::Own);
        assert_eq!(
            decide(&a),
            Err(Refusal::Unavailable {
                store: Store::Own,
                why: Off::Site
            })
        );
    }
}

#[test]
fn a_server_narrows_and_cannot_widen() {
    let site = shipped_site(25 * MIB);
    let place = vec![(
        Class::Attachment,
        Row {
            allowed: set(&[Store::Ipfs]),
            default: Store::Ipfs,
            forced: None,
            clear_when_public: false,
            tiers: None,
            also_pin_remote: false,
        },
    )];
    assert!(check_rows(&place, Some(&site.rows), false).is_ok());
    let p = decide(&ask(Class::Attachment, Some(&site), Some(&place))).unwrap();
    assert_eq!(p.store(), Store::Ipfs);
    let mut a = ask(Class::Attachment, Some(&site), Some(&place));
    a.this_upload = Some(Store::Instance);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Instance,
            why: Off::Place
        })
    );
    let wide = vec![(
        Class::Attachment,
        Row {
            allowed: set(&[Store::Ipfs, Store::Arweave]),
            default: Store::Ipfs,
            forced: None,
            clear_when_public: false,
            tiers: None,
            also_pin_remote: false,
        },
    )];
    assert!(check_rows(&wide, Some(&site.rows), false).is_err());
}

#[test]
fn a_saved_choice_outside_the_allowed_set_falls_back_and_a_per_upload_one_is_refused() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.saved = Some(Store::Arweave);
    assert_eq!(decide(&a).unwrap().store(), Store::Instance);
    a.this_upload = Some(Store::Arweave);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Arweave,
            why: Off::NotSetUp(Store::Arweave)
        })
    );
}

#[test]
fn private_files_reach_public_networks_only_as_ciphertext() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.this_upload = Some(Store::Ipfs);
    let p = decide(&a).unwrap();
    assert_eq!(p.exposure(), Exposure::Ciphertext(KeyHome::Instance));
    assert!(p.pad());
    a.level = Level::EndToEnd;
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Envelope)
    );
    a.level = Level::Sealed;
    a.this_upload = Some(Store::Instance);
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Instance)
    );
    a.public_place = true;
    a.level = Level::Plain;
    a.this_upload = Some(Store::Ipfs);
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Instance),
        "attachments are never clear on a public network"
    );
}

#[test]
fn public_pictures_go_clear_only_when_both_levels_chose_it() {
    let mut row = shipped_site(0).rows[5].1.clone();
    row.clear_when_public = true;
    let site = site_with(
        Class::ServerPicture,
        row.clone(),
        &[Store::Instance, Store::Ipfs],
    );
    let mut a = ask(Class::ServerPicture, Some(&site), None);
    a.public_place = true;
    a.this_upload = Some(Store::Ipfs);
    assert_eq!(decide(&a).unwrap().exposure(), Exposure::Clear);
    let mut no = row.clone();
    no.clear_when_public = false;
    let place = vec![(Class::ServerPicture, no)];
    a.place = Some(&place);
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Instance)
    );
    a.place = None;
    a.public_place = false;
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Instance)
    );
}

#[test]
fn files_the_uploader_pays_for_have_no_instance_size_cap() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.size = 4 << 30;
    assert_eq!(decide(&a), Err(Refusal::TooLarge { max: 25 * MIB }));
    a.this_upload = Some(Store::Own);
    let p = decide(&a).unwrap();
    assert_eq!((p.store(), p.size_cap()), (Store::Own, None));
}

#[test]
fn p2p_rooms_without_an_instance_offer_peers_and_own_nodes_only() {
    let mut a = ask(Class::Attachment, None, None);
    a.p2p = true;
    assert_eq!(decide(&a).unwrap().store(), Store::Peers);
    a.this_upload = Some(Store::Ipfs);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Ipfs,
            why: Off::NeedsInstance
        })
    );
    a.this_upload = Some(Store::Own);
    let p = decide(&a).unwrap();
    assert_eq!((p.store(), p.size_cap()), (Store::Own, None));
}

#[test]
fn a_p2p_member_with_an_instance_may_use_its_ipfs_under_its_limits() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.p2p = true;
    a.this_upload = Some(Store::Ipfs);
    let p = decide(&a).unwrap();
    assert_eq!(p.store(), Store::Ipfs);
    assert_eq!(p.size_cap(), Some(25 * MIB));
    assert_eq!(p.exposure(), Exposure::Ciphertext(KeyHome::Envelope));
    a.this_upload = None;
    assert_eq!(
        decide(&a).unwrap().store(),
        Store::Peers,
        "a P2P room never defaults to the site's store"
    );
    a.this_upload = Some(Store::Instance);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Instance,
            why: Off::InstanceInP2p
        })
    );
}

#[test]
fn guests_never_upload() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.uploader = Uploader::Guest;
    assert_eq!(decide(&a), Err(Refusal::Guest));
}

#[test]
fn filecoin_tiers_ride_the_ipfs_store_only() {
    let mut row = shipped_site(0).rows[0].1.clone();
    row.tiers = Some(Tiers {
        warm_after_days: 30,
        cold_after_days: Some(180),
    });
    let site = site_with(Class::Attachment, row, &[Store::Instance, Store::Ipfs]);
    let mut a = ask(Class::Attachment, Some(&site), None);
    assert_eq!(decide(&a).unwrap().tiers(), None);
    a.this_upload = Some(Store::Ipfs);
    assert_eq!(
        decide(&a).unwrap().tiers(),
        Some(Tiers {
            warm_after_days: 30,
            cold_after_days: Some(180)
        })
    );
}

#[test]
fn every_off_state_has_plain_text() {
    for s in [
        Store::Instance,
        Store::Ipfs,
        Store::Arweave,
        Store::Own,
        Store::Peers,
    ] {
        for why in [
            Off::Guest,
            Off::NotSetUp(s),
            Off::Site,
            Off::Place,
            Off::Forced(At::Site),
            Off::Forced(At::Place),
            Off::NotInP2p,
            Off::NeedsInstance,
            Off::NeedsApp,
            Off::InstanceInP2p,
        ] {
            let t = text(s, why);
            assert!(t.is_ascii() && !t.contains("--") && !t.contains('!'), "{t}");
        }
    }
}

#[test]
fn offer_and_decide_agree_on_shipped_rows() {
    let site = shipped_site(25 * MIB);
    for c in CLASSES {
        for p2p in [false, true] {
            for wanted in [
                Store::Instance,
                Store::Ipfs,
                Store::Arweave,
                Store::Own,
                Store::Peers,
            ] {
                let mut a = ask(c, Some(&site), None);
                a.p2p = p2p;
                a.this_upload = Some(wanted);
                let offered = offer(&a).into_iter().find(|(s, _)| *s == wanted).unwrap().1;
                match (offered, decide(&a)) {
                    (Ok(()), Ok(p)) => assert_eq!(p.store(), wanted),
                    (Err(why), Err(Refusal::Unavailable { store, why: w })) => {
                        assert_eq!((store, w), (wanted, why))
                    }
                    (o, d) => panic!("{c:?} {p2p} {wanted:?}: {o:?} vs {d:?}"),
                }
            }
        }
    }
}

#[test]
fn placement_cases_keep_keys_with_the_right_reader() {
    #[derive(serde::Deserialize)]
    struct Case {
        class: Class,
        p2p: bool,
        level: Level,
        wanted: Option<Store>,
        store: Store,
        key: Option<String>,
    }
    let site = shipped_site(25 * MIB);
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../../../assets/placement_cases.json")).unwrap();
    for c in cases {
        let mut a = ask(c.class, Some(&site), None);
        a.level = c.level;
        a.p2p = c.p2p;
        a.this_upload = c.wanted;
        let p = decide(&a).unwrap();
        let key = match p.exposure() {
            Exposure::Clear => None,
            Exposure::Ciphertext(KeyHome::Instance) => Some("instance"),
            Exposure::Ciphertext(KeyHome::Envelope) => Some("envelope"),
        };
        assert_eq!((p.store(), key), (c.store, c.key.as_deref()));
    }
}

#[test]
fn parsed_room_rows_cannot_create_extra_pins_or_apply_two_rules() {
    let row = r#"{"class":"attachment","allowed":["own","peers"],"default":"peers","extra":1}"#;
    let input = |rows: &str| format!(r#"{{"v":1,"rows":[{rows}]}}"#);
    assert!(parse_rows(input(row).as_bytes(), Scope::Room).is_ok());
    for invalid in [
        format!("{row},{row}"),
        row.replace("own", "instance"),
        row.replace("own", "peers"),
        row.replace("attachment", "client_build"),
        row.replace("own", "ipfs")
            .replace("\"extra\":1", "\"also_pin_remote\":true"),
        row.replace("\"extra\":1", "\"clear_when_public\":true"),
    ] {
        assert!(
            parse_rows(input(&invalid).as_bytes(), Scope::Room).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn archives_publish_only_after_the_delay() {
    let mut site = shipped_site(25 * MIB);
    let (_, rule) = site
        .rows
        .iter_mut()
        .find(|(c, _)| *c == Class::HistoryArchive)
        .unwrap();
    rule.clear_when_public = true;
    rule.also_pin_remote = true;
    let mut a = ask(Class::HistoryArchive, Some(&site), None);
    a.public_place = true;
    a.this_upload = Some(Store::Ipfs);
    let archive = decide(&a).unwrap();
    assert!(archive.pin_remote());
    assert!(!archive.publish_archive(100, 99, 30));
    assert!(!archive.publish_archive(100, 100 + 30 * 86400 - 1, 30));
    assert!(archive.publish_archive(100, 100 + 30 * 86400, 30));
    a.place = Some(&[]);
    let sealed = decide(&a).unwrap();
    assert!(!sealed.publish_archive(100, u64::MAX, 30));
    assert!(matches!(sealed.exposure(), Exposure::Ciphertext(_)));
}
