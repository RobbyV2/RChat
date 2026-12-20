use super::*;

const T: u64 = 1_800_000_000;
const A: &str = "AAECAwQFBgcICQoLDA0ODw";
const B: &str = "EBESExQVFhcYGRobHB0eHw";
const FIRST: &str = "h:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const OTHER: &str = "h:abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";

fn disabled() -> Settings {
    Settings {
        enabled: false,
        ..Settings::default()
    }
}

fn active() -> Settings {
    Settings {
        enabled: true,
        pages: true,
        page_bind_address: true,
        work_general: 1024,
        work_signin: 1024,
        work_max: 8192,
        k: 4,
        guest: Terms {
            life: 300,
            budget: 10,
        },
        ..Settings::default()
    }
}

fn service() -> Trust {
    Trust::new(active(), Keys::first(T).unwrap()).unwrap()
}

fn peer<'a>(
    address: u8,
    client: Option<&'a str>,
    ua: &'a str,
    session: Option<Session<'a>>,
) -> Request<'a> {
    Request::new(
        [192, 0, 2, address].into(),
        [192, 0, 2, 0].into(),
        client,
        ua,
        session,
    )
    .unwrap()
}

fn guest(client: &str) -> Request<'_> {
    peer(1, Some(client), "Browser", None)
}

fn user(address: u8, stored: &str) -> Request<'_> {
    peer(
        address,
        None,
        "Browser",
        Some(Session::resolved(stored, T - 8 * DAY, false).unwrap()),
    )
}

struct Finished {
    c: Challenge,
    wire: String,
}

impl Finished {
    fn solve(
        t: &mut Trust,
        req: &Request<'_>,
        purpose: Purpose,
        name: Option<&str>,
        now: u64,
    ) -> Self {
        let ask = Ask {
            purpose,
            username: name,
            ..Ask::default()
        };
        let c = t.challenge(req, ask, Signals::default(), now).unwrap();
        let (hits, _) = crate::solve(
            &crate::seed_of(&c.challenge),
            c.k,
            c.target.parse().unwrap(),
        );
        Self {
            c,
            wire: crate::encode_nonces(&hits),
        }
    }

    fn send(&self) -> Solution<'_> {
        Solution {
            challenge: &self.c.challenge,
            nonces: &self.wire,
            username: None,
        }
    }
}

fn issue(t: &mut Trust, req: &Request<'_>, now: u64) -> Issued {
    let finished = Finished::solve(t, req, Purpose::General, None, now);
    t.token(req, finished.send(), now).unwrap()
}

fn paid(decision: Decision) -> Payment {
    match decision {
        Decision::Paid(p) => p,
        Decision::NotNeeded => panic!("missing payment"),
    }
}

#[test]
fn the_gate_and_endpoints_are_independent_of_public_startup() {
    let mut t = Trust::new(disabled(), Keys::first(T).unwrap()).unwrap();
    let req = guest(A);
    assert!(matches!(
        t.gate(&req, None, Action::Read, 0, T),
        Ok(Decision::NotNeeded)
    ));
    assert_eq!(
        t.challenge(&req, Ask::default(), Signals::default(), T)
            .err(),
        Some(Error::Disabled)
    );
    assert_eq!(
        t.configure(Settings { k: 0, ..active() }),
        Err(Error::Settings)
    );
    t.configure(active()).unwrap();
    let err = t.gate(&req, None, Action::Read, 0, T).err().unwrap();
    assert_eq!(err.status(), 429);
    assert_eq!(err.retry_after(), Some(300));
    assert_eq!(err.required().as_deref(), Some("general"));
    assert_eq!(
        err.message(),
        "This instance needs a newer version of the app"
    );
    let bad = Ask {
        algorithms: &["unknown"],
        ..Ask::default()
    };
    assert_eq!(
        t.challenge(&req, bad, Signals::default(), T).err(),
        Some(Error::Algorithm)
    );
    assert!(Session::resolved("abcdef", 1000, false).is_none());
}

#[test]
fn no_bad_solution_spends_and_the_first_valid_redeemer_wins() {
    let mut t = service();
    let a = guest(A);
    let proof = Finished::solve(&mut t, &a, Purpose::General, None, T);
    assert_eq!(proof.c.expires_at, T + 301);
    for other in [guest(B), guest("bad client"), user(1, FIRST)] {
        assert_eq!(t.token(&other, proof.send(), T).err(), Some(Error::Invalid));
    }
    assert_eq!(t.pass(&a, proof.send(), T).err(), Some(Error::Invalid));
    assert_eq!(
        t.redeem(&a, proof.send(), 4096, T).err(),
        Some(Error::Invalid)
    );
    let bad = Solution {
        nonces: "not hex",
        ..proof.send()
    };
    assert_eq!(t.token(&a, bad, T).err(), Some(Error::Invalid));
    let proof_id = t.redeem(&a, proof.send(), 2048, T).unwrap();
    assert_eq!(proof_id.level(), 2048);
    assert!(client_id_ok(proof_id.nonce()));
    assert_eq!(t.token(&a, proof.send(), T).err(), Some(Error::Invalid));
    assert_eq!(t.redeem(&a, proof.send(), 0, T).err(), Some(Error::Invalid));
    let next = Finished::solve(&mut t, &a, Purpose::General, None, T);
    let token = t.token(&a, next.send(), T).unwrap();
    assert_eq!(t.redeem(&a, next.send(), 0, T).err(), Some(Error::Invalid));
    let wrong = t
        .gate(&guest(B), Some(&token.token), Action::Read, 0, T)
        .err();
    assert_eq!(wrong, Some(Error::Required(Purpose::General, None)));
    let stale = Finished::solve(&mut t, &a, Purpose::General, None, T);
    assert_eq!(
        t.token(&a, stale.send(), T + 331).err(),
        Some(Error::Invalid)
    );
}

#[test]
fn sessions_move_between_networks_but_not_between_devices() {
    let mut t = service();
    let a = user(1, FIRST);
    let issued = issue(&mut t, &a, T);
    assert_eq!(issued.level, 1024);
    let token = Some(issued.token.as_str());
    assert!(matches!(
        t.gate(&a, None, Action::Media, 0, T),
        Ok(Decision::NotNeeded)
    ));
    for other in [guest(A), user(1, OTHER)] {
        assert_eq!(
            t.gate(&other, token, Action::Read, 0, T).err(),
            Some(Error::Required(Purpose::General, None))
        );
    }
    let moved = user(123, FIRST);
    let charge = paid(t.gate(&moved, token, Action::Create, 0, T).unwrap());
    assert_eq!(charge.status().remaining, 29_980);
    let low = t.gate(&a, token, Action::Read, 1025, T).err().unwrap();
    assert_eq!(low.required().as_deref(), Some("general; level=1025"));
    let status = t.status(&a, &issued.token, T).unwrap().unwrap();
    assert_eq!(status.remaining, 29_980);
    let near = paid(t.gate(&a, token, Action::Read, 0, issued.renew_at).unwrap());
    assert!(near.renew());
    assert!(
        t.gate(&a, token, Action::Read, 0, issued.expires_at + 29)
            .is_ok()
    );
    assert!(
        t.gate(&a, token, Action::Read, 0, issued.expires_at + 30)
            .is_err()
    );
}

#[test]
fn charges_are_atomic_and_exhaustion_survives_a_settings_change() {
    let mut t = service();
    let a = guest(A);
    let issued = issue(&mut t, &a, T);
    let token = Some(issued.token.as_str());
    let paid_bulk = paid(
        t.gate(&a, token, Action::Bulk(crate::BulkAsk::MediaBatch), 0, T)
            .unwrap(),
    );
    assert_eq!(paid_bulk.status().remaining, 2);
    assert!(paid_bulk.renew());
    assert!(t.gate(&a, token, Action::Search, 0, T).is_err());
    assert_eq!(
        paid(t.gate(&a, token, Action::Media, 0, T).unwrap())
            .status()
            .remaining,
        0
    );
    t.configure(Settings {
        enabled: false,
        ..active()
    })
    .unwrap();
    t.configure(active()).unwrap();
    assert!(t.gate(&a, token, Action::Read, 0, T).is_err());
}

#[test]
fn signin_is_bound_to_the_exact_lowercased_username_and_the_client() {
    let mut t = service();
    let a = guest(A);
    let proof = Finished::solve(&mut t, &a, Purpose::Signin, Some("Alice"), T);
    assert_eq!(t.redeem(&a, proof.send(), 0, T).err(), Some(Error::Invalid));
    assert_eq!(
        t.token(&guest(B), proof.send(), T).err(),
        Some(Error::Invalid)
    );
    let issued = t.token(&a, proof.send(), T).unwrap();
    let token = Some(issued.token.as_str());
    for name in [None, Some("bob"), Some("alice ")] {
        assert_eq!(
            t.gate(&a, token, Action::Signin(name), 0, T).err(),
            Some(Error::Required(Purpose::Signin, None))
        );
    }
    let first = paid(
        t.gate(&a, token, Action::Signin(Some("alice")), 0, T)
            .unwrap(),
    );
    assert_eq!(first.status().remaining, 9);
    let all = paid(t.gate(&a, token, Action::Register("ALICE"), 0, T).unwrap());
    assert_eq!(all.status().remaining, 0);
    assert!(t.gate(&a, token, Action::Register("alice"), 0, T).is_err());
    let new = user(9, FIRST);
    let general = t.after_signin(&a, all, new.session.unwrap(), T).unwrap();
    assert!(
        t.gate(&new, Some(&general.token), Action::Write, 0, T)
            .is_ok()
    );
    let unnamed = Finished::solve(&mut t, &a, Purpose::Signin, None, T);
    let issued = t.token(&a, unnamed.send(), T).unwrap();
    assert!(
        t.gate(&a, Some(&issued.token), Action::Register("alice"), 0, T)
            .is_err()
    );
}

#[test]
fn page_passes_are_address_and_agent_bound_and_never_pay_for_api_calls() {
    let mut t = service();
    let a = guest(A);
    let proof = Finished::solve(&mut t, &a, Purpose::Page, None, T);
    assert!(t.token(&a, proof.send(), T).is_err());
    let pass = t.pass(&a, proof.send(), T).unwrap();
    assert!(t.pass(&a, proof.send(), T).is_err());
    assert!(t.page_ok(&a, &pass.cookie, T));
    assert!(!t.page_ok(&user(2, FIRST), &pass.cookie, T));
    let other = peer(1, Some(A), "Other", None);
    assert!(!t.page_ok(&other, &pass.cookie, T));
    assert!(t.gate(&a, Some(&pass.cookie), Action::Read, 0, T).is_err());
    let ask = Ask {
        page_cookie: Some(&pass.cookie),
        ..Ask::default()
    };
    assert!(t.challenge(&a, ask, Signals::default(), T).unwrap().work < 2048);
}

#[test]
fn a_change_of_sealing_key_rebinds_the_name_and_an_emergency_rotation_ends_all() {
    let mut t = service();
    let a = guest(A);
    let now = T + DAY;
    assert!(t.keys.rotate(now, 1, false).unwrap());
    let proof = Finished::solve(&mut t, &a, Purpose::Signin, Some("alice"), now + 119);
    assert_eq!(crate::kid_of("c1", &proof.c.challenge), Some("1"));
    assert!(t.token(&a, proof.send(), now + 120).is_err());
    let named = Solution {
        username: Some("Alice"),
        ..proof.send()
    };
    let issued = t.token(&a, named, now + 120).unwrap();
    assert_eq!(crate::kid_of("t1", &issued.token), Some("2"));
    let rows = t.keys.storage_rows().collect::<Vec<_>>();
    let restored = Keys::from_rows(
        rows.iter().map(|(k, v)| (k.as_str(), v.as_str())),
        now + 120,
    )
    .unwrap();
    t.reload(restored);
    let signin = Action::Signin(Some("alice"));
    assert!(
        t.gate(&a, Some(&issued.token), signin, 0, now + 121)
            .is_ok()
    );
    assert!(t.keys.rotate(now + 122, 1, true).unwrap());
    assert!(
        t.gate(&a, Some(&issued.token), signin, 0, now + 122)
            .is_err()
    );
    assert_eq!(
        t.keys.metadata(now + 122).collect::<Vec<_>>(),
        vec![("3", now + 2, true)]
    );
}

#[test]
fn load_alone_does_not_block_and_waits_are_private_to_each_requester() {
    let mut t = service();
    let high = Signals {
        in_flight: u32::MAX,
        policy_weight: 16,
        ..Signals::default()
    };
    assert_eq!(
        t.challenge(&guest(A), Ask::default(), high, T)
            .unwrap()
            .work,
        8192
    );
    let excess = Signals {
        policy_weight: 24,
        ..high
    };
    assert_eq!(
        t.challenge(&guest(A), Ask::default(), excess, T).err(),
        Some(Error::Wait(60))
    );
    assert_eq!(
        t.challenge(&guest(A), Ask::default(), excess, T + 60).err(),
        Some(Error::Wait(120))
    );
    assert_eq!(
        t.challenge(&guest(B), Ask::default(), excess, T + 60).err(),
        Some(Error::Wait(60))
    );
    for _ in 0..29 {
        assert!(t.challenge(&guest(A), Ask::default(), high, T + 60).is_ok());
    }
    assert_eq!(
        t.challenge(&guest(A), Ask::default(), high, T + 60).err(),
        Some(Error::Wait(60))
    );
    assert!(t.challenge(&guest(B), Ask::default(), high, T + 60).is_ok());
}

#[test]
fn realtime_bills_each_period_even_when_renewed_early() {
    let mut t = service();
    let mut settings = active();
    settings.guest.life = 3600;
    t.configure(settings).unwrap();
    let a = guest(A);
    let first = issue(&mut t, &a, T);
    let other = issue(&mut t, &guest(B), T);
    let mut socket = t.connect(&a, Some(&first.token), T).unwrap();
    assert!(socket.subscribe(&mut t, &a, 3, T));
    assert_eq!(socket.tick(&mut t, &a, T), Advice::TrustLow);
    assert_eq!(socket.tick(&mut t, &a, T + 1), Advice::None);
    assert!(!socket.renew(&mut t, &a, &other.token, T + 2));
    assert!(!socket.renew(&mut t, &a, &first.token, T + 3));
    let fresh = issue(&mut t, &a, T + 299);
    assert!(socket.renew(&mut t, &a, &fresh.token, T + 299));
    assert_eq!(socket.tick(&mut t, &a, T + 600), Advice::None);
    let status = t.status(&a, &fresh.token, T + 600).unwrap().unwrap();
    assert_eq!(status.remaining, 8);
    assert!(socket.subscribe(&mut t, &a, 8, T + 600));
    assert_eq!(socket.tick(&mut t, &a, T + 600), Advice::TrustLow);
    assert!(!socket.subscribe(&mut t, &a, 1, T + 601));
    assert_eq!(socket.tick(&mut t, &a, T + 1199), Advice::None);
    assert!(matches!(
        socket.tick(&mut t, &a, T + 1200),
        Advice::Reconnect {
            after_ms: 0..=30_000,
            close: 4029
        }
    ));
    assert!(!socket.subscribe(&mut t, &a, 0, T + 1201));
}

#[test]
fn viewing_bursts_deplete_even_on_unmetered_sockets() {
    let mut t = service();
    t.configure(disabled()).unwrap();
    let mut socket = t.connect(&guest(A), None, T).unwrap();
    let ms = T * 1000;
    for _ in 0..10 {
        assert!(socket.viewing(ms));
    }
    assert!(!socket.viewing(ms));
    assert!(!socket.viewing(ms + 499));
    assert!(socket.viewing(ms + 500));
    assert!(!socket.viewing(ms + 250));
}

#[test]
fn callers_without_an_account_pay_for_writes_like_accounts() {
    let mut t = service();
    let req = guest(A);
    for action in [Action::Write, Action::Create, Action::Upload] {
        assert_eq!(
            t.gate(&req, None, action, 0, T).err(),
            Some(Error::Required(Purpose::General, None))
        );
    }
    assert_eq!(
        t.gate(&req, None, Action::GatewayWrite, 0, T).err(),
        Some(Error::Required(Purpose::General, None))
    );
    let issued = issue(&mut t, &req, T);
    let upload = t
        .gate(&req, Some(&issued.token), Action::GatewayWrite, 0, T)
        .unwrap();
    assert_eq!(paid(upload).status().remaining, 8);
}

#[test]
fn class_rates_merge_over_the_defaults_and_refuse_what_they_do_not_know() {
    let d = Rates::default();
    assert_eq!(d.merged(""), Ok(d));
    assert_eq!(d.merged("{}"), Ok(d));
    let got = d
        .merged(r#"{"search":{"cost":8},"media":{"guests":false},"bulk":{"cost":0}}"#)
        .unwrap();
    assert_eq!(
        (got.search.cost, got.search.guests, got.search.accounts),
        (8, true, true)
    );
    assert!(!got.media.guests && got.media.accounts && got.media.cost == 2);
    assert_eq!(got.bulk.cost, 0);
    assert_eq!(got.read, d.read);
    assert_eq!(
        d.merged(r#"{"read":{"cost":10000}}"#).map(|r| r.read.cost),
        Ok(10_000)
    );
    for (bad, said) in [
        ("[]", "expected a JSON object of classes"),
        (r#"{"reads":{}}"#, "unknown class reads"),
        (r#"{"read":1}"#, "read: expected an object"),
        (
            r#"{"read":{"cost":10001}}"#,
            "read.cost: expected 0 to 10000",
        ),
        (r#"{"read":{"cost":-1}}"#, "read.cost: expected 0 to 10000"),
        (r#"{"read":{"cost":"1"}}"#, "read.cost: expected 0 to 10000"),
        (
            r#"{"read":{"guests":1}}"#,
            "read.guests: expected true or false",
        ),
        (r#"{"read":{"price":1}}"#, "read: unknown field price"),
    ] {
        assert_eq!(d.merged(bad), Err(said.to_string()), "{bad}");
    }
    assert_eq!(
        serde_json::to_value(d).unwrap()["create"],
        serde_json::json!({"accounts": true, "guests": true, "cost": 20})
    );
}

#[test]
fn who_solves_has_four_words() {
    for word in Who::WORDS {
        assert_eq!(Who::parse(word).map(Who::word), Some(word));
    }
    assert_eq!(Who::parse("everyone"), None);
}

#[test]
fn a_string_of_a_key_the_ring_lacks_is_told_apart_from_one_it_holds() {
    let t = service();
    let held = crate::seal(&[1; 32], "t1", "1", b"{}");
    let other = crate::seal(&[1; 32], "c1", "2", b"{}");
    assert!(!t.unknown_key(&held));
    assert!(t.unknown_key(&other));
    assert!(t.unknown_key(&crate::seal(&[1; 32], "g1", "99999999", b"{}")));
    for plain in ["", "t1.1", "x1.2.e30.AAAA"] {
        assert!(!t.unknown_key(plain), "{plain}");
    }
    assert_eq!(t.settings().k, 4);
    assert_eq!(t.keys().metadata(T).count(), 1);
}

/// Copies that flush to one shared count each second, as a Redis `INCRBY` would.
fn flush(copies: &mut [Trust], shared: &mut std::collections::HashMap<Id, u32>) {
    for copy in copies.iter_mut() {
        let spent = copy.meter_drain();
        for Spend {
            id,
            units,
            until: _,
        } in spent
        {
            let total = shared.entry(id).or_default();
            *total += units;
            let total = *total;
            copy.meter_settle(id, total);
        }
    }
}

#[test]
fn copies_that_share_their_counts_stay_within_one_flush_of_the_budget() {
    let rows: Vec<(String, String)> = Keys::first(T)
        .unwrap()
        .storage_rows()
        .map(|(name, value)| (name, value.to_string()))
        .collect();
    let keys = || Keys::from_rows(rows.iter().map(|(n, v)| (n.as_str(), v.as_str())), T).unwrap();
    let mut copies: Vec<Trust> = (0..4)
        .map(|_| {
            let mut t = Trust::new(active(), keys()).unwrap();
            t.share_meter(true);
            t
        })
        .collect();
    let req = guest(A);
    let token = issue(&mut copies[0], &req, T).token;
    let mut shared = std::collections::HashMap::new();
    let mut served = 0u32;
    let mut refused_after_flush = false;
    for second in 0..10 {
        let mut this_second = 0;
        for copy in copies.iter_mut() {
            if copy.gate(&req, Some(&token), Action::Read, 0, T).is_ok() {
                served += 1;
                this_second += 1;
            }
        }
        flush(&mut copies, &mut shared);
        if second > 0 && this_second == 0 {
            refused_after_flush = true;
        }
    }
    let budget = active().guest.budget;
    assert!(served >= budget, "{served}");
    assert!(
        served <= budget + 4,
        "at most one flush of every copy over: {served}"
    );
    assert!(refused_after_flush);
    assert_eq!(shared.values().sum::<u32>(), served);
}

#[test]
fn a_failed_flush_keeps_its_units_for_the_next_one_and_a_copy_alone_keeps_nothing() {
    let mut t = service();
    let req = guest(A);
    let token = issue(&mut t, &req, T).token;
    t.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    assert!(t.meter_drain().is_empty(), "nothing kept while not sharing");
    t.share_meter(true);
    t.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    t.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    let spent = t.meter_drain();
    assert_eq!(spent.iter().map(|s| s.units).collect::<Vec<_>>(), [2]);
    t.meter_restore(&spent);
    t.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    let again = t.meter_drain();
    assert_eq!(again.iter().map(|s| s.units).collect::<Vec<_>>(), [3]);
    t.meter_settle(again[0].id, 9);
    let status = t.status(&req, &token, T).unwrap().unwrap();
    assert_eq!(
        status.remaining, 1,
        "the shared count wins when it is higher"
    );
}

#[test]
fn a_used_solution_names_its_shared_key() {
    let mut t = service();
    let req = guest(A);
    let challenge = t
        .challenge(&req, Ask::default(), Signals::default(), T)
        .unwrap();
    let (r, until) = t.spent_key(&challenge.challenge).expect("key");
    assert_eq!(r.len(), 22);
    assert_eq!(until, challenge.expires_at + SKEW);
    assert_eq!(t.spent_key("c1.1.e30.AAAA"), None);
}

#[test]
fn one_sign_in_token_buys_one_general_token_of_at_least_the_general_work() {
    let mut t = service();
    let req = guest(A);
    let signin = |t: &mut Trust, name: &str| {
        let c = t
            .challenge(
                &req,
                Ask {
                    purpose: Purpose::Signin,
                    username: Some(name),
                    ..Ask::default()
                },
                Signals::default(),
                T,
            )
            .unwrap();
        let target = crate::target_for(c.k, c.work);
        let (nonces, _) = crate::solve(&crate::seed_of(&c.challenge), c.k, target);
        t.token(
            &req,
            Solution {
                challenge: &c.challenge,
                nonces: &crate::encode_nonces(&nonces),
                username: None,
            },
            T,
        )
        .unwrap()
        .token
    };
    let wire = signin(&mut t, "alice");
    let session = Session::resolved(FIRST, T, false).unwrap();
    let pay = |t: &mut Trust| match t.gate(&req, Some(&wire), Action::Signin(Some("alice")), 0, T) {
        Ok(Decision::Paid(p)) => Ok(p),
        Ok(Decision::NotNeeded) => panic!("not needed"),
        Err(e) => Err(e),
    };
    let first = pay(&mut t).unwrap();
    let second = pay(&mut t).unwrap();
    assert!(t.after_signin(&req, first, session, T).is_ok());
    assert_eq!(
        t.after_signin(&req, second, session, T).err(),
        Some(Error::Exhausted),
        "the first grant spent the rest of the token"
    );
    assert!(pay(&mut t).is_err());

    let mut raised = active();
    raised.work_general = 4096;
    raised.work_max = 8192;
    let wire = signin(&mut t, "bob");
    t.configure(raised).unwrap();
    let low = match t.gate(&req, Some(&wire), Action::Signin(Some("bob")), 0, T) {
        Ok(Decision::Paid(p)) => p,
        _ => panic!("paid"),
    };
    assert_eq!(
        t.after_signin(&req, low, session, T).err(),
        Some(Error::Invalid),
        "a sign-in that proved less than a general token asks buys none"
    );
}

#[test]
fn a_challenged_request_needs_a_token_whatever_the_settings_say() {
    let mut settings = active();
    settings.who = Who::Accounts;
    let mut t = Trust::new(settings, Keys::first(T).unwrap()).unwrap();
    let req = guest(A);
    assert!(matches!(
        t.gate(&req, None, Action::Read, 0, T),
        Ok(Decision::NotNeeded)
    ));
    assert_eq!(
        t.demand(&req, None, Action::Read, 0, T).err(),
        Some(Error::Required(Purpose::General, None))
    );
    let token = issue(&mut t, &req, T).token;
    let paid = paid(t.demand(&req, Some(&token), Action::Read, 0, T).unwrap());
    assert_eq!(paid.status().remaining, 9);
    let mut off = active();
    off.enabled = false;
    t.configure(off).unwrap();
    assert!(matches!(
        t.demand(&req, None, Action::Read, 0, T),
        Ok(Decision::NotNeeded)
    ));
}

#[test]
fn a_copy_that_never_charged_a_token_reads_its_shared_count() {
    let rows: Vec<(String, String)> = Keys::first(T)
        .unwrap()
        .storage_rows()
        .map(|(name, value)| (name, value.to_string()))
        .collect();
    let keys = || Keys::from_rows(rows.iter().map(|(n, v)| (n.as_str(), v.as_str())), T).unwrap();
    let mut busy = Trust::new(active(), keys()).unwrap();
    let mut idle = Trust::new(active(), keys()).unwrap();
    for t in [&mut busy, &mut idle] {
        t.share_meter(true);
    }
    let req = guest(A);
    let token = issue(&mut busy, &req, T).token;
    for _ in 0..7 {
        busy.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    }
    let budget = active().guest.budget;
    assert_eq!(
        idle.status(&req, &token, T).unwrap().unwrap().remaining,
        budget
    );
    assert!(idle.status(&guest(B), &token, T).unwrap().is_none());
    let mut read = idle.status(&req, &token, T).unwrap().unwrap();
    assert_eq!(read.meter_id(), &busy.meter_drain()[0].id);
    idle.meter_seen(&mut read, 7);
    assert_eq!(read.remaining, budget - 7);
    idle.meter_seen(&mut read, 3);
    assert_eq!(
        read.remaining,
        budget - 7,
        "a lower count never gives units back"
    );
    idle.gate(&req, Some(&token), Action::Read, 0, T).unwrap();
    idle.meter_seen(&mut read, 7);
    assert_eq!(read.remaining, budget - 8, "local spending stays on top");
    assert_eq!(
        idle.status(&req, &token, T).unwrap().unwrap().remaining,
        budget - 8
    );
}
