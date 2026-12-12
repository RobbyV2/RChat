//! Placement cases at the edges of the levels, and a randomized check that `offer` and `decide`
//! agree on any rows.
use rchat_placement::*;
use std::collections::BTreeSet;

const MIB: u64 = 1 << 20;

fn set(stores: &[Store]) -> BTreeSet<Store> {
    stores.iter().copied().collect()
}

fn row(allowed: &[Store], default: Store, forced: Option<Store>, clear: bool) -> Row {
    Row {
        allowed: set(allowed),
        default,
        forced,
        clear_when_public: clear,
        tiers: None,
        also_pin_remote: false,
    }
}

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

fn site_with(class: Class, r: Row, ready: &[Store]) -> Site {
    let mut s = shipped_site(25 * MIB);
    for (c, x) in s.rows.iter_mut() {
        if *c == class {
            *x = r.clone();
        }
    }
    s.ready = set(ready);
    s
}

#[test]
fn p2p_files_on_public_stores_keep_their_key_in_the_event() {
    let site = shipped_site(25 * MIB);
    for (site, store) in [
        (Some(&site), Store::Ipfs),
        (Some(&site), Store::Own),
        (None, Store::Own),
    ] {
        for level in [Level::Plain, Level::Sealed, Level::EndToEnd] {
            let mut a = ask(Class::Attachment, site, None);
            a.p2p = true;
            a.level = level;
            a.this_upload = Some(store);
            let p = decide(&a).unwrap();
            assert_eq!(
                p.exposure(),
                Exposure::Ciphertext(KeyHome::Envelope),
                "{store:?} {level:?}"
            );
        }
    }
}

#[test]
fn nobody_lands_on_arweave_without_picking_it() {
    let all = [Store::Instance, Store::Ipfs, Store::Arweave];
    let site = site_with(
        Class::Attachment,
        row(
            &[Store::Arweave, Store::Instance],
            Store::Instance,
            None,
            false,
        ),
        &all,
    );
    let place = vec![(
        Class::Attachment,
        row(&[Store::Ipfs, Store::Arweave], Store::Ipfs, None, false),
    )];
    let a = ask(Class::Attachment, Some(&site), Some(&place));
    let got = decide(&a);
    assert!(
        !matches!(&got, Ok(p) if p.store() == Store::Arweave),
        "nobody picked Arweave: {got:?}"
    );
    assert_eq!(got, Err(Refusal::NoStore));
    let mut picked = a.clone();
    picked.this_upload = Some(Store::Arweave);
    assert_eq!(decide(&picked).unwrap().store(), Store::Arweave);
}

#[test]
fn a_site_force_binds_only_the_stores_it_pays_for_in_a_p2p_room() {
    let site = site_with(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Ipfs, Store::Own, Store::Peers],
            Store::Ipfs,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs],
    );
    let place = vec![(
        Class::Attachment,
        row(
            &[Store::Peers, Store::Own, Store::Ipfs],
            Store::Peers,
            Some(Store::Peers),
            false,
        ),
    )];
    let mut member = ask(Class::Attachment, Some(&site), Some(&place));
    member.p2p = true;
    let mut standalone = ask(Class::Attachment, None, Some(&place));
    standalone.p2p = true;
    assert_eq!(decide(&member).unwrap().store(), Store::Peers);
    assert_eq!(decide(&standalone).unwrap().store(), Store::Peers);
    member.this_upload = Some(Store::Own);
    assert_eq!(
        decide(&member),
        Err(Refusal::Unavailable {
            store: Store::Own,
            why: Off::Forced(At::Place)
        })
    );
}

#[test]
fn a_forced_store_that_is_off_pauses_uploads() {
    let site = site_with(
        Class::Attachment,
        row(&[Store::Ipfs], Store::Ipfs, Some(Store::Ipfs), false),
        &[Store::Instance],
    );
    let r = decide(&ask(Class::Attachment, Some(&site), None));
    assert_eq!(
        r,
        Err(Refusal::Paused {
            store: Store::Ipfs,
            at: At::Site
        })
    );
    assert_eq!(
        refusal_text(&r.unwrap_err()),
        "Uploads are paused: this site keeps this kind of file on IPFS, which is off"
    );
}

#[test]
fn archives_are_never_clear_on_arweave() {
    let all = [Store::Instance, Store::Ipfs, Store::Arweave];
    let site = site_with(
        Class::HistoryArchive,
        row(&all, Store::Ipfs, None, true),
        &all,
    );
    let mut a = ask(Class::HistoryArchive, Some(&site), None);
    a.public_place = true;
    a.this_upload = Some(Store::Arweave);
    assert_eq!(
        decide(&a).unwrap().exposure(),
        Exposure::Ciphertext(KeyHome::Instance)
    );
    a.this_upload = Some(Store::Ipfs);
    assert_eq!(decide(&a).unwrap().exposure(), Exposure::Clear);
}

#[test]
fn a_browser_without_a_node_is_not_offered_one() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.own_node = false;
    a.this_upload = Some(Store::Own);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Own,
            why: Off::NeedsApp
        })
    );
    assert_eq!(
        text(Store::Own, Off::NeedsApp),
        "Needs the desktop or mobile app, or the extension"
    );
}

#[test]
fn a_room_force_never_bypasses_a_site_force_on_paid_stores() {
    let site = site_with(
        Class::Attachment,
        row(
            &[
                Store::Instance,
                Store::Ipfs,
                Store::Arweave,
                Store::Own,
                Store::Peers,
            ],
            Store::Ipfs,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs, Store::Arweave],
    );
    let place = vec![(
        Class::Attachment,
        row(
            &[Store::Arweave, Store::Peers],
            Store::Arweave,
            Some(Store::Arweave),
            false,
        ),
    )];
    assert!(check_rows(&place, None, true).is_ok());
    let mut a = ask(Class::Attachment, Some(&site), Some(&place));
    a.p2p = true;
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Arweave,
            why: Off::Forced(At::Site)
        })
    );
    let instance_force = vec![(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Peers],
            Store::Instance,
            Some(Store::Instance),
            false,
        ),
    )];
    assert!(
        check_rows(&instance_force, None, true).is_err(),
        "a room register can't use an instance store"
    );
    let mut b = ask(Class::Attachment, Some(&site), Some(&instance_force));
    b.p2p = true;
    assert_eq!(
        decide(&b),
        Err(Refusal::Unavailable {
            store: Store::Instance,
            why: Off::InstanceInP2p
        })
    );
}

#[test]
fn a_forced_store_is_also_the_default() {
    let site = site_with(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Ipfs],
            Store::Instance,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs],
    );
    assert!(check_rows(&site.rows, None, false).is_ok());
    assert_eq!(
        decide(&ask(Class::Attachment, Some(&site), None))
            .unwrap()
            .store(),
        Store::Ipfs
    );
}

#[test]
fn a_server_row_cannot_leave_out_a_site_forced_store() {
    let site = site_with(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Ipfs],
            Store::Ipfs,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs],
    );
    let place = vec![(
        Class::Attachment,
        row(&[Store::Instance], Store::Instance, None, false),
    )];
    assert!(check_rows(&place, Some(&site.rows), false).is_err());
    assert_eq!(
        decide(&ask(Class::Attachment, Some(&site), Some(&place)))
            .unwrap()
            .store(),
        Store::Ipfs,
        "a row stored anyway can't override the site"
    );
}

#[test]
fn a_site_force_saved_after_the_server_rows_forces() {
    let shipped = shipped_site(25 * MIB);
    let narrowed = vec![(
        Class::Attachment,
        row(&[Store::Instance], Store::Instance, None, false),
    )];
    assert!(
        check_rows(&narrowed, Some(&shipped.rows), false).is_ok(),
        "saved under the shipped rows"
    );
    let forced = site_with(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Ipfs],
            Store::Ipfs,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs],
    );
    let a = ask(Class::Attachment, Some(&forced), Some(&narrowed));
    assert_eq!(decide(&a).unwrap().store(), Store::Ipfs);
    assert_eq!(
        offer(&a)
            .iter()
            .find(|(s, _)| *s == Store::Instance)
            .unwrap()
            .1,
        Err(Off::Forced(At::Site))
    );
}

#[test]
fn a_stale_server_force_yields_to_a_later_site_force() {
    let server_forced = vec![(
        Class::Attachment,
        row(
            &[Store::Instance],
            Store::Instance,
            Some(Store::Instance),
            false,
        ),
    )];
    let forced = site_with(
        Class::Attachment,
        row(
            &[Store::Instance, Store::Ipfs],
            Store::Ipfs,
            Some(Store::Ipfs),
            false,
        ),
        &[Store::Instance, Store::Ipfs],
    );
    let mut a = ask(Class::Attachment, Some(&forced), Some(&server_forced));
    assert_eq!(decide(&a).unwrap().store(), Store::Ipfs);
    a.this_upload = Some(Store::Instance);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Instance,
            why: Off::Forced(At::Site)
        })
    );
}

#[test]
fn p2p_rooms_default_to_peers_and_never_use_the_instance_store() {
    let site = shipped_site(25 * MIB);
    let mut a = ask(Class::Attachment, Some(&site), None);
    a.p2p = true;
    let p = decide(&a).unwrap();
    assert_eq!(p.store(), Store::Peers);
    assert_eq!(p.size_cap(), None);
    a.this_upload = Some(Store::Instance);
    assert_eq!(
        decide(&a),
        Err(Refusal::Unavailable {
            store: Store::Instance,
            why: Off::InstanceInP2p
        })
    );
    assert_eq!(
        text(Store::Instance, Off::InstanceInP2p),
        "This instance's storage isn't used in P2P servers"
    );
}

/// xorshift64*, so failures reproduce.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[(self.next() % xs.len() as u64) as usize]
    }
    fn bit(&mut self) -> bool {
        self.next() & 1 == 1
    }
    fn subset(&mut self) -> Vec<Store> {
        let v: Vec<Store> = STORES.iter().copied().filter(|_| self.bit()).collect();
        if v.is_empty() {
            vec![self.pick(&STORES)]
        } else {
            v
        }
    }
    fn row(&mut self) -> Row {
        let allowed = self.subset();
        let default = self.pick(&allowed);
        let forced = if self.next().is_multiple_of(4) {
            Some(self.pick(&allowed))
        } else {
            None
        };
        row(&allowed, default, forced, self.bit())
    }
}

#[test]
fn offer_and_decide_agree_on_random_rows() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..20_000 {
        let class = rng.pick(&CLASSES);
        let site = Site {
            rows: vec![(class, rng.row())],
            ready: rng.subset().into_iter().collect(),
            upload_max: 25 * MIB,
        };
        let place = [(class, rng.row())];
        let with_site = !rng.next().is_multiple_of(5);
        let with_place = rng.bit();
        let mut a = ask(
            class,
            with_site.then_some(&site),
            with_place.then_some(&place[..]),
        );
        a.p2p = rng.bit();
        a.level = rng.pick(&[Level::Plain, Level::Sealed, Level::EndToEnd]);
        a.public_place = rng.bit();
        a.own_node = rng.bit();
        a.saved = if rng.bit() {
            Some(rng.pick(&STORES))
        } else {
            None
        };
        a.this_upload = if rng.bit() {
            Some(rng.pick(&STORES))
        } else {
            None
        };
        let offered = offer(&a);
        let got = decide(&a);
        if let Some(w) = a.this_upload {
            let state = offered.iter().find(|(s, _)| *s == w).unwrap().1;
            match (state, &got) {
                (Ok(()), Ok(p)) => assert_eq!(p.store(), w),
                (Ok(()), Err(Refusal::TooLarge { .. })) => {}
                (Err(why), Err(Refusal::Unavailable { store, why: w2 })) => {
                    assert_eq!((*store, *w2), (w, why))
                }
                (s, g) => panic!("{a:?}: {s:?} vs {g:?}"),
            }
        }
        if let Ok(p) = &got {
            let state = offered.iter().find(|(s, _)| *s == p.store()).unwrap().1;
            assert!(state.is_ok(), "decided an unoffered store: {a:?}");
            if p.store().permanent() {
                let defaults = [
                    a.place.and_then(|r| r.first()).map(|(_, r)| r.default),
                    a.site.and_then(|s| s.rows.first()).map(|(_, r)| r.default),
                    a.place.and_then(|r| r.first()).and_then(|(_, r)| r.forced),
                    a.site
                        .and_then(|s| s.rows.first())
                        .and_then(|(_, r)| r.forced),
                ];
                assert!(
                    a.this_upload == Some(p.store())
                        || a.saved == Some(p.store())
                        || defaults.contains(&Some(p.store())),
                    "a permanent store nobody picked: {a:?}"
                );
            }
            if a.p2p {
                assert_ne!(
                    p.exposure(),
                    Exposure::Ciphertext(KeyHome::Instance),
                    "{a:?}"
                );
                assert_ne!(p.store(), Store::Instance, "{a:?}");
            }
            let site_force = a
                .site
                .and_then(|s| s.rows.first())
                .and_then(|(_, r)| r.forced);
            if let Some(f) = site_force
                && p.store().paid_by_instance()
            {
                assert_eq!(
                    p.store(),
                    f,
                    "a site force on a paid store was bypassed: {a:?}"
                );
            }
            if !a.p2p
                && a.this_upload.is_none()
                && let Some(f) = site_force
                && offered.iter().find(|(s, _)| *s == f).unwrap().1.is_ok()
            {
                assert_eq!(
                    p.store(),
                    f,
                    "an open site force lost to a place row: {a:?}"
                );
            }
            if p.class() == Class::HistoryArchive && p.store() == Store::Arweave {
                assert_ne!(p.exposure(), Exposure::Clear);
            }
        }
        if !a.p2p
            && a.uploader == Uploader::Account
            && let Some(f) = a
                .site
                .and_then(|s| s.rows.first())
                .and_then(|(_, r)| r.forced)
        {
            let site_ok = a.site.is_some_and(|s| {
                (!f.paid_by_instance() || s.ready.contains(&f)) && s.rows[0].1.allowed.contains(&f)
            });
            let device_ok = f != Store::Own || a.own_node;
            if site_ok && device_ok && f != Store::Peers {
                let state = offered.iter().find(|(s, _)| *s == f).unwrap().1;
                assert!(
                    state.is_ok(),
                    "a site force was refused by a place row in a hosted ask: {a:?}"
                );
            }
        }
        if let Err(r) = &got {
            let t = refusal_text(r);
            assert!(t.is_ascii() && !t.is_empty());
            if *r == Refusal::NoStore && a.this_upload.is_none() {
                let forced = if a.p2p {
                    a.place.and_then(|p| p.first()).and_then(|(_, r)| r.forced)
                } else {
                    a.site
                        .and_then(|s| s.rows.first())
                        .and_then(|(_, r)| r.forced)
                        .or(a.place.and_then(|p| p.first()).and_then(|(_, r)| r.forced))
                };
                if let Some(f) = forced {
                    let open = offered.iter().find(|(s, _)| *s == f).unwrap().1.is_ok();
                    assert!(!open, "an open forced store was refused NoStore: {a:?}");
                }
            }
        }
    }
}
