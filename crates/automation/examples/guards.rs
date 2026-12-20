//! Measure the save-time budget and the full send-time scan on the same guard sets.
use std::hint::black_box;
use std::time::Instant;

use rchat_automation::timing::{BUDGET_US, ROUNDS, Reference, corpus, p99, time_set};
use rchat_automation::validate::{Caps, GuardSet, Source};

fn main() {
    let reference = Reference::build();
    let caps = Caps::default();
    let mut passed = 0;
    for (name, prefix) in [
        ("literal", "free"),
        ("alternation", "(free|boxes|nitro)"),
        ("bounded", "(free|trade).{0,12}"),
        ("word", r"\b[a-z]{2,8}"),
        ("repeated", "[a-z ]+"),
    ] {
        let sources = (0..25)
            .map(|i| Source {
                automation: (i64::from(i) + 1).into(),
                keywords: (0..200).map(|j| format!("word{i:02}x{j:03}")).collect(),
                patterns: vec![format!("{prefix}a{i}"), format!("{prefix}b{i}")],
                ..Source::default()
            })
            .collect();
        let Ok(set) = GuardSet::build(sources, &caps) else {
            println!("{name} rejected at compilation");
            continue;
        };
        let timed = time_set(&set, &reference, BUDGET_US);
        let mut samples = Vec::new();
        for _ in 0..ROUNDS {
            for (_, text) in corpus() {
                let start = Instant::now();
                black_box(set.scan(black_box(text)));
                samples.push(start.elapsed().as_secs_f64() * 1e6);
            }
        }
        passed += usize::from(timed.ok);
        println!(
            "{name} allowed={} calibrated_us={:.1} full_scan_p99_us={:.1} n={}",
            timed.ok,
            timed.calibrated,
            p99(&samples),
            samples.len()
        );
    }
    assert!(passed > 0, "no set passed the save-time budget");
}
