#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::within_3_sigma;
use h7_wire_chaos::{Fault, Faults, IoFaults, Rng, parse_seed, seed_from_env};

const DRAWS: u64 = 100_000;

#[test]
fn splitmix64_matches_the_reference_sequence() {
    // Reference values of SplitMix64 for seed 1234567 (Vigna's splitmix64.c).
    let mut rng = Rng::new(1_234_567);
    let got: Vec<u64> = (0..5).map(|_| rng.next_u64()).collect();
    assert_eq!(
        got,
        vec![
            6_457_827_717_110_365_317,
            3_203_168_211_198_807_973,
            9_817_491_932_198_370_423,
            4_593_380_528_125_082_431,
            16_408_922_859_458_223_821,
        ]
    );
}

#[test]
fn the_same_seed_gives_the_same_sequence_and_another_seed_does_not() {
    let take = |seed| {
        let mut rng = Rng::new(seed);
        (0..1000).map(|_| rng.next_u64()).collect::<Vec<_>>()
    };
    assert_eq!(take(7), take(7));
    assert_ne!(take(7), take(8));
}

#[test]
#[ignore = "nightly"]
fn below_and_range_stay_in_bounds() {
    let mut rng = Rng::new(3);
    assert_eq!(rng.below(0), 0);
    for n in [1u64, 2, 3, 7, 1000, u64::MAX] {
        for _ in 0..1000 {
            assert!(rng.below(n) < n);
        }
    }
    for _ in 0..1000 {
        let v = rng.range(5, 9);
        assert!((5..=9).contains(&v));
    }
    assert_eq!(rng.range(9, 5), 9);
    // The full range must not overflow.
    rng.range(0, u64::MAX);
}

#[test]
#[ignore = "nightly"]
fn below_is_uniform_enough() {
    let mut rng = Rng::new(11);
    let mut counts = [0u64; 10];
    for _ in 0..DRAWS {
        counts[rng.below(10) as usize] += 1;
    }
    for c in counts {
        assert!(within_3_sigma(c, DRAWS, 0.1), "{counts:?}");
    }
}

#[test]
#[ignore = "nightly"]
fn chance_handles_the_edges() {
    let mut rng = Rng::new(5);
    for _ in 0..1000 {
        assert!(!rng.chance(0.0));
        assert!(!rng.chance(-1.0));
        assert!(!rng.chance(f64::NAN));
        assert!(rng.chance(1.0));
        assert!(rng.chance(2.0));
    }
}

#[test]
fn bounds_and_rates_never_change_how_many_values_a_draw_takes() {
    // So one seed replays the same sequence after a test tweaks a rate.
    let mut a = Rng::new(99);
    let mut b = Rng::new(99);
    Faults::none().draw(&mut a);
    Faults::raw().draw(&mut b);
    assert_eq!(a, b);
    let mut c = Rng::new(99);
    let mut d = Rng::new(99);
    IoFaults::none().draw(&mut c);
    IoFaults::realistic().draw(&mut d);
    assert_eq!(c, d);
    let mut e = Rng::new(1);
    let mut f = Rng::new(1);
    e.range(4, 4);
    f.range(0, 100);
    assert_eq!(e, f);
}

#[test]
fn seeds_parse_as_decimal_or_hex() {
    assert_eq!(parse_seed("42"), Some(42));
    assert_eq!(parse_seed(" 42\n"), Some(42));
    assert_eq!(parse_seed("0x2a"), Some(42));
    assert_eq!(parse_seed("0X2A"), Some(42));
    assert_eq!(parse_seed("18446744073709551615"), Some(u64::MAX));
    assert_eq!(parse_seed("nope"), None);
    assert_eq!(parse_seed(""), None);
}

#[test]
#[ignore = "nightly"]
fn seed_from_env_gives_a_seed() {
    // Whether or not H7_CHAOS_SEED is set, it returns and prints a seed;
    // with the variable set it must return that value.
    let seed = seed_from_env();
    if let Some(want) = std::env::var("H7_CHAOS_SEED")
        .ok()
        .and_then(|v| parse_seed(&v))
    {
        assert_eq!(seed, want);
    }
}

fn rates() -> Faults {
    Faults {
        drop: 0.03,
        dup: 0.05,
        reorder: 0.02,
        reorder_depth: 4,
        delay: 0.1,
        max_delay: Duration::from_millis(10),
        truncate: 0.01,
        kill: 0.004,
        kill_after_violation: false,
    }
}

#[test]
#[ignore = "nightly"]
fn each_fault_draw_fires_at_its_rate() {
    let faults = rates();
    let mut rng = Rng::new(2024);
    let (mut kill, mut drop, mut truncate, mut reorder, mut dup, mut delay) = (0, 0, 0, 0, 0, 0);
    let mut depth_seen = [false; 5];
    for _ in 0..DRAWS {
        let d = faults.draw(&mut rng);
        kill += u64::from(d.kill);
        drop += u64::from(d.drop);
        truncate += u64::from(d.truncate);
        dup += u64::from(d.dup);
        if let Some(behind) = d.reorder {
            reorder += 1;
            assert!((1..=4).contains(&behind), "{behind}");
            depth_seen[behind] = true;
        }
        if let Some(wait) = d.delay {
            delay += 1;
            assert!(wait <= faults.max_delay);
        }
    }
    for (name, count, p) in [
        ("kill", kill, faults.kill),
        ("drop", drop, faults.drop),
        ("truncate", truncate, faults.truncate),
        ("reorder", reorder, faults.reorder),
        ("dup", dup, faults.dup),
        ("delay", delay, faults.delay),
    ] {
        assert!(
            within_3_sigma(count, DRAWS, p),
            "{name}: {count} of {DRAWS}, wanted about {}",
            DRAWS as f64 * p
        );
    }
    assert_eq!(depth_seen, [false, true, true, true, true]);
}

#[test]
#[ignore = "nightly"]
fn the_applied_fault_follows_the_precedence() {
    let faults = rates();
    let mut rng = Rng::new(77);
    let mut seen = std::collections::HashMap::new();
    for _ in 0..DRAWS {
        let d = faults.draw(&mut rng);
        let fault = d.fault();
        let want = if d.kill {
            Some(Fault::Kill)
        } else if d.drop {
            Some(Fault::Drop)
        } else if d.truncate {
            Some(Fault::Truncate)
        } else if d.reorder.is_some() {
            Some(Fault::Reorder)
        } else if d.dup {
            Some(Fault::Dup)
        } else {
            d.delay.map(Fault::Delay)
        };
        assert_eq!(fault, want);
        let key = fault.map(|f| std::mem::discriminant(&f));
        *seen.entry(key).or_insert(0u64) += 1;
    }
    // None plus six kinds.
    assert_eq!(seen.len(), 7);
}

#[test]
#[ignore = "nightly"]
fn none_never_fires_and_presets_are_sane() {
    let none = Faults::none();
    assert!(none.is_none());
    let mut rng = Rng::new(1);
    for _ in 0..DRAWS {
        assert_eq!(none.draw(&mut rng).fault(), None);
    }
    assert!(Faults::realistic().kill_after_violation);
    assert!(!Faults::raw().kill_after_violation);
    assert!(!Faults::realistic().is_none());
    assert!(!Faults::raw().is_none());
    assert_eq!(Faults::default(), Faults::none());
}

#[test]
#[ignore = "nightly"]
fn a_reorder_or_delay_without_room_never_fires() {
    let faults = Faults {
        reorder: 1.0,
        reorder_depth: 0,
        delay: 1.0,
        max_delay: Duration::ZERO,
        ..Faults::none()
    };
    assert!(faults.is_none());
    let mut rng = Rng::new(1);
    for _ in 0..1000 {
        assert_eq!(faults.draw(&mut rng).fault(), None);
    }
}

#[test]
#[ignore = "nightly"]
fn each_io_fault_draw_fires_at_its_rate() {
    let faults = IoFaults {
        split: 0.2,
        stall: 0.05,
        max_stall: Duration::from_millis(5),
        truncate: 0.01,
        kill: 0.002,
    };
    let mut rng = Rng::new(31);
    let (mut split, mut stall, mut truncate, mut kill) = (0, 0, 0, 0);
    for _ in 0..DRAWS {
        let d = faults.draw(&mut rng);
        split += u64::from(d.split);
        truncate += u64::from(d.truncate);
        kill += u64::from(d.kill);
        if let Some(wait) = d.stall {
            stall += 1;
            assert!(wait <= faults.max_stall);
        }
    }
    for (name, count, p) in [
        ("split", split, faults.split),
        ("stall", stall, faults.stall),
        ("truncate", truncate, faults.truncate),
        ("kill", kill, faults.kill),
    ] {
        assert!(within_3_sigma(count, DRAWS, p), "{name}: {count}");
    }
}
