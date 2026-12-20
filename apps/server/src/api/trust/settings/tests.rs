use crate::api::PublicSettingsExt as _;
use crate::api::SettingsExt as _;
use rchat_pow::service::{Rates, Who};
use rchat_settings::{Kind, Scope};

use super::{Cross, KEYS, PowSettings, Wrong, check_start};
use crate::api::controls::{Control, ControlSeeds};
use crate::limits::Limits;

fn stored<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
    move |key| {
        pairs
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, v)| v.to_string())
    }
}

fn said(key: &'static str, said: &str) -> Wrong {
    Wrong {
        key,
        said: said.to_string(),
    }
}

#[test]
fn the_defaults_are_the_registry_rows() {
    let s = PowSettings::defaults(&Limits::default());
    assert!(s.core.enabled && !s.core.pages && s.core.signin);
    assert_eq!(s.core.who, Who::Both);
    assert_eq!(
        (s.core.work_general, s.core.work_signin, s.core.work_max),
        (1 << 20, 1 << 22, 1 << 25)
    );
    assert_eq!(
        (s.core.ceiling, s.core.k, s.core.slow_rate),
        (1 << 30, 16, 500_000)
    );
    assert_eq!((s.core.guest.life, s.core.guest.budget), (3600, 3000));
    assert_eq!(
        (s.core.account.life, s.core.account.budget),
        (43_200, 30_000)
    );
    assert_eq!((s.core.attempts.life, s.core.attempts.budget), (900, 10));
    assert_eq!((s.core.load_high, s.core.meter_limit), (512, 200_000));
    assert_eq!(s.core.rates, Rates::default());
    assert_eq!((s.core.page_days, s.core.page_bind_address), (7, false));
    assert!(s.exempt_ranges.is_empty() && s.suspect_ranges.is_empty());
    assert_eq!(
        (
            s.exempt_account_days,
            s.exempt_sso,
            s.exempt_loopback,
            s.key_days
        ),
        (0, false, false, 7)
    );
    assert_eq!(s.core, rchat_pow::service::Settings::default());
}

#[test]
fn every_control_is_a_registry_row_and_only_four_are_public() {
    let mut public = Vec::new();
    for key in KEYS {
        let c = Control::find(key).unwrap_or_else(|| panic!("{key} is a control"));
        assert_eq!(c.setting.scope, Scope::Live, "{key}");
        if c.public {
            public.push(key);
        }
    }
    assert_eq!(public, ["pow", "pow_who", "pow_signin", "pow_pages"]);
    let pow: Vec<&str> = Control::all()
        .iter()
        .map(|c| c.key)
        .filter(|k| k.starts_with("pow"))
        .collect();
    assert_eq!(pow, KEYS);
    for env in [
        "POW_MAX_WORK_CEILING",
        "POW_SLOW_RATE",
        "POW_KEY_DAYS",
        "POW_LOAD_HIGH",
        "POW_METER_MAX_TOKENS",
        "POW_EXEMPT_LOOPBACK",
    ] {
        assert!(Control::by_env(env).is_none(), "{env} is set only at start");
        let row = rchat_settings::by_env(env).unwrap_or_else(|| panic!("{env}"));
        assert_eq!((row.scope, row.key), (Scope::Start, None), "{env}");
    }
}

#[test]
fn every_number_takes_its_range_and_nothing_outside_it() {
    let mut numbers = 0;
    for key in KEYS {
        let c = Control::find(key).expect("control");
        let Kind::Number { min, max } = c.setting.kind else {
            continue;
        };
        numbers += 1;
        for (value, fits) in [(min - 1, false), (min, true), (max, true), (max + 1, false)] {
            let text = value.to_string();
            assert_eq!(c.parse(&text).is_ok(), fits, "{key} = {value}");
            assert_eq!(
                ControlSeeds::of(&[(c.env, &text)]).is_ok(),
                fits,
                "{} = {value}",
                c.env
            );
            let read = PowSettings::read(
                &stored(&[(key, &text), ("pow_work_max", "1099511627776")]),
                &Limits {
                    pow_max_work_ceiling: 1 << 40,
                    ..Limits::default()
                },
                Cross::Refuse,
            );
            match key {
                "pow_work_max" => {}
                _ => assert_eq!(read.is_ok(), fits, "{key} = {value} stored"),
            }
        }
    }
    assert_eq!(numbers, 12);
    let limits = |name: &str, value: i64| {
        let text = value.to_string();
        Limits::load(&|env| (env == name).then(|| text.clone())).is_ok()
    };
    for (env, min, max) in [
        ("POW_MAX_WORK_CEILING", 4096, 1 << 40),
        ("POW_SLOW_RATE", 10_000, 100_000_000),
        ("POW_KEY_DAYS", 1, 90),
        ("POW_LOAD_HIGH", 16, 1_000_000),
        ("POW_METER_MAX_TOKENS", 1000, 10_000_000),
    ] {
        assert!(limits(env, min) && limits(env, max), "{env}");
        assert!(!limits(env, min - 1) && !limits(env, max + 1), "{env}");
    }
    let loopback = |word: &str| {
        Limits::load(&|env| (env == "POW_EXEMPT_LOOPBACK").then(|| word.to_string()))
            .map(|l| l.pow_exempt_loopback)
            .ok()
    };
    assert_eq!(
        (loopback("on"), loopback("off"), loopback("maybe")),
        (Some(true), Some(false), None)
    );
}

#[test]
fn the_work_values_are_checked_against_each_other() {
    let limits = Limits::default();
    let refused = |pairs: &[(&str, &str)]| {
        PowSettings::read(&stored(pairs), &limits, Cross::Refuse).expect_err("refused")
    };
    assert_eq!(
        refused(&[("pow_work_max", "1073741825")]),
        said("pow_work_max", "expected 4096 to 1073741824")
    );
    assert_eq!(
        refused(&[("pow_work_max", "8192"), ("pow_work_signin", "8192")]),
        said("pow_work_general", "expected 1024 to 8192")
    );
    assert_eq!(
        refused(&[("pow_work_max", "8192"), ("pow_work_general", "8192")]),
        said("pow_work_signin", "expected 1024 to 8192")
    );
    let fits = PowSettings::read(
        &stored(&[
            ("pow_work_max", "1073741824"),
            ("pow_work_general", "1073741824"),
            ("pow_work_signin", "1024"),
        ]),
        &limits,
        Cross::Refuse,
    )
    .expect("at the edges");
    assert_eq!(
        (
            fits.core.work_general,
            fits.core.work_signin,
            fits.core.work_max
        ),
        (1 << 30, 1024, 1 << 30)
    );
}

#[test]
fn a_server_config_that_breaks_a_rule_stops_the_start_with_the_variable() {
    let start = |pairs: &[(&str, &str)]| {
        let seeds = ControlSeeds::of(pairs).expect("each value fits its own range");
        check_start(&seeds, &Limits::default()).map_err(|e| e.to_string())
    };
    assert_eq!(start(&[]), Ok(()));
    assert_eq!(
        start(&[("POW_WORK", "2097152"), ("POW_WHO", "none")]),
        Ok(())
    );
    assert_eq!(
        start(&[("POW_WORK_MAX", "8192")]),
        Err("POW_WORK: expected 1024 to 8192".to_string())
    );
    assert_eq!(
        start(&[("POW_WORK_MAX", "2147483648")]),
        Err("POW_WORK_MAX: expected 4096 to 1073741824".to_string())
    );
    assert_eq!(
        start(&[("POW_WORK_SIGNIN", "67108864")]),
        Err("POW_WORK_SIGNIN: expected 1024 to 33554432".to_string())
    );
    let raised = Limits {
        pow_max_work_ceiling: 1 << 31,
        ..Limits::default()
    };
    let seeds = ControlSeeds::of(&[("POW_WORK_MAX", "2147483648")]).expect("seeds");
    assert!(check_start(&seeds, &raised).is_ok());
}

#[test]
fn stored_values_follow_a_cap_that_was_lowered_under_them() {
    let pairs = [
        ("pow_work_max", "1073741824"),
        ("pow_work_general", "536870912"),
        ("pow_work_signin", "2048"),
    ];
    let lowered = Limits {
        pow_max_work_ceiling: 1 << 26,
        ..Limits::default()
    };
    let s = PowSettings::read(&stored(&pairs), &lowered, Cross::Lower).expect("read");
    assert_eq!(
        (s.core.work_max, s.core.work_general, s.core.work_signin),
        (1 << 26, 1 << 26, 2048)
    );
    assert!(PowSettings::read(&stored(&pairs), &lowered, Cross::Refuse).is_err());
    assert_eq!(
        PowSettings::read(&stored(&[("pow_k", "65")]), &lowered, Cross::Lower),
        Err(said("pow_k", "expected 1 to 64"))
    );
}

#[test]
fn switches_words_classes_and_ranges_read_as_stored() {
    let limits = Limits {
        pow_exempt_loopback: true,
        pow_key_days: 30,
        ..Limits::default()
    };
    let s = PowSettings::read(
        &stored(&[
            ("pow", "1"),
            ("pow_who", "guests"),
            ("pow_signin", "0"),
            ("pow_pages", "1"),
            ("pow_page_bind_address", "1"),
            ("pow_exempt_sso", "1"),
            ("pow_exempt_account_days", "30"),
            ("pow_classes", r#"{"search":{"cost":8,"guests":false}}"#),
            ("pow_exempt_ranges", "10.0.0.0/8,2001:db8::/32"),
            ("pow_suspect_ranges", "198.51.100.7"),
        ]),
        &limits,
        Cross::Refuse,
    )
    .expect("read");
    assert!(s.core.enabled && s.core.pages && !s.core.signin && s.core.page_bind_address);
    assert_eq!(s.core.who, Who::Guests);
    assert_eq!(
        (s.core.rates.search.cost, s.core.rates.search.guests),
        (8, false)
    );
    assert_eq!(s.core.rates.read, Rates::default().read);
    assert!(s.exempt_sso && s.exempt_loopback);
    assert_eq!((s.exempt_account_days, s.key_days), (30, 30));
    let ip = |text: &str| text.parse::<std::net::IpAddr>().expect("ip");
    assert!(s.exempt_ranges.iter().any(|r| r.contains(ip("10.9.8.7"))));
    assert!(
        s.exempt_ranges
            .iter()
            .any(|r| r.contains(ip("2001:db8::1")))
    );
    assert!(!s.exempt_ranges.iter().any(|r| r.contains(ip("192.0.2.1"))));
    assert!(
        s.suspect_ranges
            .iter()
            .any(|r| r.contains(ip("198.51.100.7")))
    );
    assert_eq!(
        PowSettings::read(&stored(&[("pow_who", "everyone")]), &limits, Cross::Lower),
        Err(said("pow_who", "expected both, guests, accounts or none"))
    );
}

#[test]
fn the_text_controls_store_only_what_reads() {
    let control = |key: &str| Control::find(key).expect("control");
    assert_eq!(
        control("pow_classes").parse(r#" {"read":{"cost":2}} "#),
        Ok(r#"{"read":{"cost":2}}"#.to_string())
    );
    assert_eq!(control("pow_classes").parse(""), Ok(String::new()));
    assert_eq!(
        control("pow_classes").parse(r#"{"reads":{}}"#),
        Err("unknown class reads".to_string())
    );
    assert_eq!(
        control("pow_exempt_ranges").parse(" 10.0.0.0/8 , 192.0.2.10,, "),
        Ok("10.0.0.0/8,192.0.2.10".to_string())
    );
    assert_eq!(
        control("pow_exempt_ranges").parse("10.0.0.0/33"),
        Err("expected up to 256 addresses or CIDR ranges".to_string())
    );
    let list = |n: usize| {
        (0..n)
            .map(|i| format!("10.{}.{}.0/24", i / 256, i % 256))
            .collect::<Vec<_>>()
            .join(",")
    };
    assert!(control("pow_exempt_ranges").parse(&list(256)).is_ok());
    assert!(control("pow_exempt_ranges").parse(&list(257)).is_err());
    assert!(control("pow_suspect_ranges").parse(&list(4096)).is_ok());
    assert_eq!(
        control("pow_suspect_ranges").parse(&list(4097)),
        Err("expected up to 4096 addresses or CIDR ranges".to_string())
    );
    assert_eq!(
        ControlSeeds::of(&[("POW_EXEMPT_RANGES", "localhost")])
            .expect_err("refused")
            .to_string(),
        "POW_EXEMPT_RANGES: expected up to 256 addresses or CIDR ranges, got localhost"
    );
}

#[tokio::test]
async fn the_public_settings_carry_the_four_switches_and_nothing_else_of_it() {
    use crate::api::test_util::{done, temp_state};
    let (state, path) = temp_state("pow_public").await;
    let public =
        serde_json::to_value(crate::api::PublicSettings::load(&state.db).await).expect("settings");
    assert_eq!(
        (
            &public["pow"],
            &public["pow_who"],
            &public["pow_signin"],
            &public["pow_pages"]
        ),
        (
            &serde_json::json!(false),
            &serde_json::json!("both"),
            &serde_json::json!(true),
            &serde_json::json!(false)
        )
    );
    let shown: Vec<&String> = public
        .as_object()
        .expect("object")
        .keys()
        .filter(|k| k.starts_with("pow"))
        .collect();
    assert_eq!(shown, ["pow", "pow_pages", "pow_signin", "pow_who"]);
    for (key, value) in [
        ("pow", "1"),
        ("pow_who", "accounts"),
        ("pow_signin", "0"),
        ("pow_pages", "1"),
        ("pow_work_general", "4096"),
    ] {
        sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
            .bind(value)
            .bind(key)
            .execute(&state.db)
            .await
            .expect("stored");
    }
    let s = crate::api::Settings::load(&state.db).await;
    assert!(s.pow && s.pow_pages && !s.pow_signin);
    assert_eq!(s.pow_who, crate::api::policy::PowWho::Accounts);
    let pow = PowSettings::load(&state.db, &state.limits).await;
    assert!(pow.core.enabled && pow.core.pages && !pow.core.signin);
    assert_eq!((pow.core.who, pow.core.work_general), (Who::Accounts, 4096));
    sqlx::query("UPDATE settings SET value = 'x' WHERE key = 'pow_k'")
        .execute(&state.db)
        .await
        .expect("garbled");
    assert_eq!(
        PowSettings::cached(&state.db, &state.limits).await,
        pow,
        "the last read is kept for 5 seconds"
    );
    assert_eq!(
        PowSettings::load(&state.db, &state.limits).await,
        pow,
        "a value that can't be read keeps the last settings"
    );
    PowSettings::forget(&state.db);
    done(state, path).await;
}
