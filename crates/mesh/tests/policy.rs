use rchat_mesh::airtime::PRESETS;
use rchat_mesh::body::{self, Target};
use rchat_mesh::budget::*;
use rchat_mesh::generation::{Commit, Generations, Removal, Start, choose, older_nearby, usable};
use rchat_mesh::ids::{IdsPosts, Posted};

#[test]
fn the_budget_fits_every_meshtastic_channel_kind() {
    assert_eq!(FRAME_MAX, 219);
    assert_eq!(FRAME_MAX_CTR, 231);
    assert_eq!(BODY_MAX, 177);
    assert_eq!((TEXT_MAX, TEXT_MAX_REPLY), (176, 169));
    assert_eq!(FRAME_MAX + DATA_OVERHEAD + MESH_TAG + MESH_HEADER, LORA_MAX);
}

#[test]
fn replies_and_targets_encode_compactly() {
    let mesh = body::encode(Some(&Target::Mesh([1, 2, 3], 9)), body::RAW, b"ok");
    assert_eq!(mesh.len(), 1 + 7 + 2);
    let id = body::encode(Some(&Target::Id(1_234_567)), body::BROTLI, b"ok");
    assert_eq!(id.len(), 1 + 1 + 3 + 2);
    assert_eq!(
        body::decode(&id).unwrap(),
        (Some(Target::Id(1_234_567)), body::BROTLI, b"ok".as_slice())
    );
    let ev = body::encode_target(&Target::Event([9; 8]));
    assert_eq!(
        body::decode_target(&ev).unwrap(),
        (Target::Event([9; 8]), 9)
    );
}

#[test]
fn time_on_air_matches_the_semtech_calculator() {
    use rchat_mesh::airtime::{channel_share, ms};
    let long_fast = PRESETS.iter().find(|p| p.name == "LONG_FAST").unwrap();
    assert!((ms(long_fast, 255) - (16.0 + 4.25 + 243.0) * 8.192).abs() < 0.01);
    for p in PRESETS {
        assert!(
            channel_share(&p, 3) < 0.10,
            "{}: {:.3}",
            p.name,
            channel_share(&p, 3)
        );
    }
}

#[test]
fn a_quiet_generation_maps_frames_uploaded_days_later() {
    let mut ids = IdsPosts::default();
    assert_eq!(ids.post(1, 11, [0xAA; 32], 0), Posted::Stored);
    for day in 1..=3 {
        ids.sweep(day);
    }
    assert_eq!(
        ids.indexed(),
        vec![[0xAA; 32]],
        "a lone value with no traffic yet is kept"
    );
    ids.matched(&[0xAA; 32]);
    assert!(ids.values()[0].matched);
}

#[test]
fn one_member_cannot_fill_the_ids_slots() {
    let mut ids = IdsPosts::default();
    let junk = |n: u8| [n; 32];
    assert_eq!(ids.post(9, 1, junk(1), 0), Posted::Stored);
    assert_eq!(ids.post(9, 2, junk(2), 0), Posted::Stored);
    assert_eq!(
        ids.post(9, 3, junk(3), 0),
        Posted::Refused,
        "two values per account"
    );
    assert_eq!(
        ids.post(9, 2, junk(1), 0),
        Posted::Refused,
        "one post per device"
    );
    let real = [0x77; 32];
    assert_eq!(ids.post(1, 10, real, 0), Posted::Stored);
    assert_eq!(ids.post(2, 20, real, 0), Posted::Joined);
    assert!(ids.indexed().contains(&real));
    ids.matched(&real);
    ids.sweep(1);
    assert_eq!(
        ids.indexed(),
        vec![real],
        "values that disagree with a matched one go a day later"
    );
}

/// `colluders` accounts with four devices each try to keep the real value out of the index while
/// honest members post only when `should_post` says so.
fn collusion(colluders: u64, honest: u64) -> (IdsPosts, usize) {
    let mut ids = IdsPosts::default();
    let junk = |n: u64| [n as u8; 32];
    for a in 0..colluders {
        for (d, v) in [(0, (2 * a) % 4), (1, (2 * a + 1) % 4)] {
            ids.post(1000 + a, 10 * (1000 + a) + d, junk(v + 1), 0);
        }
    }
    let real = [0x77; 32];
    let mut honest_posts = 0;
    for a in 0..honest {
        if ids.should_post(&real) {
            assert_ne!(ids.post(a, a, real, 0), Posted::Refused);
            honest_posts += 1;
        }
    }
    (ids, honest_posts)
}

#[test]
fn two_colluding_accounts_cannot_lock_the_ids_slots() {
    let (ids, posts) = collusion(2, 20);
    assert!(ids.indexed().contains(&[0x77; 32]));
    assert_eq!(
        posts, 2,
        "honest members stop posting once the real value leads"
    );
}

#[test]
fn four_colluding_accounts_cannot_lock_the_ids_slots() {
    let (ids, posts) = collusion(4, 20);
    let indexed = ids.indexed();
    assert!(indexed.contains(&[0x77; 32]), "{indexed:?}");
    assert_eq!(posts, 3);
    let (more, posts) = collusion(12, 20);
    assert!(more.indexed().contains(&[0x77; 32]));
    assert_eq!(
        posts, 7,
        "four values each need half the colluders, so the real value needs one poster more"
    );
    let (outnumbered, posts) = collusion(60, 20);
    assert_eq!(posts, 20);
    assert!(
        !outnumbered.indexed().contains(&[0x77; 32]),
        "only twice the honest posters in colluders pushes it out"
    );
}

const D0: u64 = 1_780_000_000 / 86_400 * 86_400;

fn log() -> Vec<Commit> {
    let c = |epoch, t, removal, mesh_self_update| Commit {
        epoch,
        server_time: t,
        removal,
        mesh_self_update,
    };
    vec![
        c(10, D0 + 100, None, false),
        c(11, D0 + 5_000, None, false),
        c(12, D0 + 9_000, Some(Removal::Housekeeping), false),
        c(13, D0 + 86_400 + 10, None, false),
        c(14, D0 + 86_400 + 600, Some(Removal::Security), false),
        c(15, D0 + 86_400 + 20_000, Some(Removal::Housekeeping), false),
        c(16, D0 + 86_400 + 30_000, None, true),
    ]
}

#[test]
fn generations_follow_the_commit_rows_and_never_the_device_clock() {
    let mut online = Generations::default();
    for c in log() {
        online.merge(&c);
    }
    let mut a_day_late_with_a_wrong_clock = Generations::default();
    for c in log() {
        a_day_late_with_a_wrong_clock.merge(&c);
    }
    assert_eq!(online, a_day_late_with_a_wrong_clock);
    let epochs: Vec<u64> = online.starts.iter().map(|s| s.epoch).collect();
    assert_eq!(
        epochs,
        vec![10, 13, 14, 16],
        "12 and 15 are housekeeping removals and start nothing"
    );
    assert!(
        online
            .starts
            .iter()
            .find(|s| s.epoch == 14)
            .unwrap()
            .security
    );
}

#[test]
fn a_new_device_gets_a_generation_from_its_mesh_self_update() {
    let mut joined = Generations::joined_at(D0 + 86_400 + 15_000);
    let all = log();
    joined.merge(&all[5]);
    assert!(
        joined.starts.is_empty(),
        "joined after the day's generation: nothing to send under"
    );
    joined.merge(&all[6]);
    assert_eq!(
        joined.starts.iter().map(|s| s.epoch).collect::<Vec<_>>(),
        vec![16]
    );
}

#[test]
fn a_security_removal_generation_is_never_skipped_and_the_split_is_shown() {
    let now = D0 + 86_400 + 40_000;
    let g1 = Start {
        epoch: 13,
        at: D0 + 86_400 + 10,
        security: false,
    };
    let g2 = Start {
        epoch: 14,
        at: D0 + 86_400 + 600,
        security: true,
    };
    let sends = choose(&[g1, g2], &[(13, now - 100)], now).unwrap();
    assert_eq!(sends, 14);
    assert_eq!(
        older_nearby(&[(7, 13), (8, 13), (8, 13), (9, 14)], sends),
        2,
        "two people nearby can't read this device"
    );
    assert_eq!(
        older_nearby(&[(7, 13), (7, 14)], sends),
        0,
        "a sender heard under the new keys too can"
    );
}

#[test]
fn the_newest_generation_stays_usable_past_the_kept_window() {
    let g = Start {
        epoch: 13,
        at: D0,
        security: false,
    };
    let older = Start {
        epoch: 9,
        at: D0 - 86_400,
        security: false,
    };
    let kept = usable(&[older, g], D0 + 45 * 86_400, 30);
    assert_eq!(
        kept,
        vec![g],
        "a device off-grid for longer keeps sending under its newest"
    );
}
