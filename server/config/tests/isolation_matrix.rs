#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Every `[isolation]` setting, every split of it across `config.toml` and
//! the environment, and every parent and child level, checked against a
//! model of plan 11a Decision 5 and spec 8. No sampling: the space is
//! small enough to walk.

use std::ffi::OsString;

use h7_config::isolation::{
    ISOLATION_ABOVE_MAX, ISOLATION_LOOSER, ISOLATION_UNAVAILABLE, IsolationError,
};
use h7_config::{
    CONFIG_INVALID, Config, ConfigError, Effective, Enforce, Host, Isolation, Level, Source,
    config_path,
};

const HOST: Host = Host { total_ram_mb: 8192 };
const KEYS: [&str; 3] = ["default", "swarm_workers", "max"];
const VARS: [&str; 3] = [
    "H7_ISOLATION_DEFAULT",
    "H7_ISOLATION_SWARM_WORKERS",
    "H7_ISOLATION_MAX",
];
const L: [Level; 5] = [Level::I0, Level::I1, Level::I2, Level::I3, Level::I4];

/// `V0_6` and all eight flag combinations.
fn every_enforce() -> Vec<Enforce> {
    let mut out = vec![Enforce::V0_6];
    for bits in 0u8..8 {
        out.push(Enforce {
            worktrees: bits & 1 != 0,
            os_sandbox: bits & 2 != 0,
            remote: bits & 4 != 0,
        });
    }
    out
}

/// `None` (unset) and each level.
fn every_setting() -> Vec<Option<Level>> {
    std::iter::once(None)
        .chain(L.iter().copied().map(Some))
        .collect()
}

// ---------------------------------------------------------------------------
// The model

/// How a level runs where `can` holds (spec 8): I2 without worktrees runs
/// as I1; I3 needs the OS sandbox and I4 remote support, else refused.
fn model_runs_as(asked: Level, can: Enforce) -> Option<Level> {
    match asked {
        Level::I0 => Some(Level::I0),
        Level::I1 => Some(Level::I1),
        Level::I2 if can.worktrees => Some(Level::I2),
        Level::I2 => Some(Level::I1),
        Level::I3 => can.os_sandbox.then_some(Level::I3),
        Level::I4 => can.remote.then_some(Level::I4),
    }
}

/// Decision 5, in its documented order: looser than the parent, then above
/// `max`, then not enforceable.
fn model_start(
    iso: &Isolation,
    parent: Option<Level>,
    asked: Level,
    can: Enforce,
) -> Result<Effective, IsolationError> {
    if let Some(parent) = parent
        && asked < parent
    {
        return Err(IsolationError::Looser { parent, asked });
    }
    if asked > iso.max {
        return Err(IsolationError::AboveMax {
            asked,
            max: iso.max,
        });
    }
    match model_runs_as(asked, can) {
        Some(runs_as) => Ok(Effective { asked, runs_as }),
        None => Err(IsolationError::Unavailable { asked }),
    }
}

/// What loading must give for these settings and the layers that set them.
#[derive(Debug, PartialEq)]
enum WantLoad {
    Ok(Isolation),
    AboveMax {
        key: &'static str,
        level: Level,
        max: Level,
        at: Source,
        max_at: Source,
    },
    Unenforceable {
        key: &'static str,
        level: Level,
        at: Source,
    },
}

fn model_load(set: [Option<Level>; 3], at: &[Source; 3]) -> WantLoad {
    let max = set[2].unwrap_or(Level::I3);
    let default = set[0].unwrap_or(Level::I0);
    // The built-in swarm level is lowered to a lower max.
    let swarm = set[1].unwrap_or(if max < Level::I2 { max } else { Level::I2 });
    for (i, level) in [(0, default), (1, swarm)] {
        if level > max {
            return WantLoad::AboveMax {
                key: KEYS[i],
                level,
                max,
                at: at[i].clone(),
                max_at: at[2].clone(),
            };
        }
        // Config is checked against what 0.6.0 enforces.
        if model_runs_as(level, Enforce::V0_6).is_none() {
            return WantLoad::Unenforceable {
                key: KEYS[i],
                level,
                at: at[i].clone(),
            };
        }
    }
    WantLoad::Ok(Isolation {
        default,
        swarm_workers: swarm,
        max,
    })
}

// ---------------------------------------------------------------------------
// Checks shared by the matrices

/// The rules every start must keep, whatever the model says: the code
/// matches the variant, `asked` is what was asked for, and it runs as asked
/// except I2 as I1 (reported by `fell_back`). Never tighter, never clamped.
fn check_start(
    what: &str,
    got: Result<Effective, IsolationError>,
    want: Result<Effective, IsolationError>,
    asked: Level,
    can: Enforce,
) {
    assert_eq!(got, want, "{what}");
    match got {
        Ok(e) => {
            assert_eq!(e.asked, asked, "asked is what was asked for: {what}");
            assert!(
                e.runs_as <= e.asked,
                "never runs stricter than asked: {what}"
            );
            if e.runs_as != e.asked {
                assert_eq!(
                    (e.asked, e.runs_as, can.worktrees),
                    (Level::I2, Level::I1, false),
                    "only I2 may fall back, to I1, without worktrees: {what}"
                );
            }
            assert_eq!(e.fell_back(), e.runs_as != e.asked, "{what}");
        }
        Err(e) => {
            let code = match e {
                IsolationError::Looser { .. } => ISOLATION_LOOSER,
                IsolationError::AboveMax { .. } => ISOLATION_ABOVE_MAX,
                IsolationError::Unavailable { .. } => ISOLATION_UNAVAILABLE,
            };
            assert_eq!(e.code(), code, "{what}");
            assert!(!e.next_step().trim().is_empty(), "{what}");
            assert!(e.to_string().contains(&asked.to_string()), "{what}: {e}");
        }
    }
}

/// Every start an `Isolation` can be asked for, under every `Enforce`.
fn check_all_starts(iso: &Isolation) -> usize {
    let mut n = 0;
    for can in every_enforce() {
        let what = format!("{iso:?} {can:?} own_thread");
        check_start(
            &what,
            iso.own_thread(can),
            model_start(iso, None, iso.default, can),
            iso.default,
            can,
        );
        n += 1;
        if iso.default == Level::I2 && iso.max >= Level::I2 && !can.worktrees {
            let e = iso.own_thread(can).unwrap();
            assert!(e.fell_back() && e.runs_as == Level::I1, "{what}");
        }
        for parent in L {
            // A swarm worker asks for swarm_workers, or the parent's level
            // when that is stricter.
            let asked = iso.swarm_workers.max(parent);
            let what = format!("{iso:?} {can:?} swarm_worker(parent {parent})");
            check_start(
                &what,
                iso.swarm_worker(parent, can),
                model_start(iso, Some(parent), asked, can),
                asked,
                can,
            );
            n += 1;
            for ask in std::iter::once(None).chain(L.iter().copied().map(Some)) {
                let asked = ask.unwrap_or(parent);
                let what = format!("{iso:?} {can:?} child(parent {parent}, asked {ask:?})");
                check_start(
                    &what,
                    iso.child(parent, ask, can),
                    model_start(iso, Some(parent), asked, can),
                    asked,
                    can,
                );
                n += 1;
            }
        }
    }
    n
}

// ---------------------------------------------------------------------------
// Loading: file and environment, every split

#[derive(Clone, Copy, Debug)]
enum Put {
    File,
    Env,
    /// In both; the environment wins over a decoy in the file.
    Both,
}

/// Every way to place the set keys of `set`.
fn splits(set: &[Option<Level>; 3]) -> Vec<[Put; 3]> {
    let mut out = vec![[Put::File; 3]];
    for i in 0..3 {
        if set[i].is_none() {
            continue;
        }
        let mut next = Vec::new();
        for s in &out {
            for p in [Put::File, Put::Env, Put::Both] {
                let mut s = *s;
                s[i] = p;
                next.push(s);
            }
        }
        out = next;
    }
    out
}

/// A level other than `l`, for the file when the environment overrides it.
fn decoy(l: Level) -> Level {
    L[(usize::from(l.level()) + 3) % 5]
}

#[test]
fn every_setting_and_split_loads_as_the_model_says() {
    let home = tempfile::tempdir().unwrap();
    let path = config_path(home.path());
    let file = Source::File(path.clone());
    let (mut cases, mut ok, mut starts) = (0, 0, 0);
    for d in every_setting() {
        for s in every_setting() {
            for m in every_setting() {
                let set = [d, s, m];
                for split in splits(&set) {
                    cases += 1;
                    let mut text = String::from("# isolation matrix\n[isolation]\n");
                    let mut vars: Vec<(OsString, OsString)> = Vec::new();
                    let mut at = [Source::Default, Source::Default, Source::Default];
                    for i in 0..3 {
                        let Some(level) = set[i] else { continue };
                        let put_file = |text: &mut String, l: Level| {
                            text.push_str(&format!("{} = \"{l}\"\n", KEYS[i]));
                        };
                        let put_env = |vars: &mut Vec<_>, l: Level| {
                            vars.push((OsString::from(VARS[i]), OsString::from(l.to_string())));
                        };
                        match split[i] {
                            Put::File => {
                                put_file(&mut text, level);
                                at[i] = file.clone();
                            }
                            Put::Env => {
                                put_env(&mut vars, level);
                                at[i] = Source::Env(VARS[i].to_string());
                            }
                            Put::Both => {
                                put_file(&mut text, decoy(level));
                                put_env(&mut vars, level);
                                at[i] = Source::Env(VARS[i].to_string());
                            }
                        }
                    }
                    let any_file = split
                        .iter()
                        .zip(set)
                        .any(|(p, l)| l.is_some() && !matches!(p, Put::Env));
                    if any_file {
                        std::fs::write(&path, &text).unwrap();
                    } else {
                        // Some cases with no file at all, some with an empty
                        // [isolation].
                        if cases % 2 == 0 {
                            std::fs::write(&path, &text).unwrap();
                        } else {
                            let _ = std::fs::remove_file(&path);
                        }
                    }
                    let what = format!("set {set:?} split {split:?}\n{text}{vars:?}");
                    let got = Config::load_with(home.path(), vars, HOST);
                    match (model_load(set, &at), got) {
                        (WantLoad::Ok(want), Ok(c)) => {
                            ok += 1;
                            assert_eq!(*c.isolation(), want, "{what}");
                            for i in 0..3 {
                                assert_eq!(
                                    c.origin(&format!("isolation.{}", KEYS[i])),
                                    at[i],
                                    "{what}"
                                );
                            }
                            if s.is_none() {
                                assert_eq!(
                                    c.isolation().swarm_workers,
                                    Level::I2.min(c.isolation().max),
                                    "the built-in swarm level follows max: {what}"
                                );
                            }
                            starts += check_all_starts(c.isolation());
                        }
                        (
                            WantLoad::AboveMax {
                                key,
                                level,
                                max,
                                at: want_at,
                                max_at: want_max_at,
                            },
                            Err(e),
                        ) => {
                            let shown = e.to_string();
                            assert_eq!(e.code(), CONFIG_INVALID, "{what}");
                            assert!(!e.next_step().trim().is_empty(), "{what}");
                            let ConfigError::AboveMax {
                                at: got_at,
                                key: got_key,
                                level: got_level,
                                max: got_max,
                                max_at,
                            } = &e
                            else {
                                panic!("want AboveMax, got {e:?}: {what}");
                            };
                            assert_eq!(
                                (*got_key, *got_level, *got_max),
                                (key, level, max),
                                "{what}"
                            );
                            assert_eq!(*got_at, want_at, "{what}");
                            assert_eq!(*max_at, want_max_at, "{what}");
                            // Names both layers.
                            assert!(shown.contains(&want_at.to_string()), "{shown}: {what}");
                            assert!(shown.contains(&max_at.to_string()), "{shown}: {what}");
                        }
                        (
                            WantLoad::Unenforceable {
                                key,
                                level,
                                at: want_at,
                            },
                            Err(e),
                        ) => {
                            let shown = e.to_string();
                            assert_eq!(e.code(), CONFIG_INVALID, "{what}");
                            assert!(!e.next_step().trim().is_empty(), "{what}");
                            let ConfigError::Unenforceable {
                                at: got_at,
                                key: got_key,
                                level: got_level,
                            } = &e
                            else {
                                panic!("want Unenforceable, got {e:?}: {what}");
                            };
                            assert_eq!((*got_key, *got_level), (key, level), "{what}");
                            assert_eq!(*got_at, want_at, "{what}");
                            assert!(shown.contains(&want_at.to_string()), "{shown}: {what}");
                        }
                        (want, got) => panic!("model {want:?}, got {got:?}: {what}"),
                    }
                }
            }
        }
    }
    // (1 + 5 levels x 3 placements) per key.
    assert_eq!(cases, 16 * 16 * 16);
    assert!(ok > 0 && starts > 0);
}

// ---------------------------------------------------------------------------
// Starting threads: every Isolation, parent and child

#[test]
fn every_isolation_parent_and_child_starts_as_the_model_says() {
    let mut n = 0;
    for d in L {
        for s in L {
            for m in L {
                let iso = Isolation {
                    default: d,
                    swarm_workers: s,
                    max: m,
                };
                n += check_all_starts(&iso);
            }
        }
    }
    // 125 settings x 9 enforce x (1 + 5 x (1 + 6)).
    assert_eq!(n, 125 * 9 * 36);
}

#[test]
fn within_refuses_exactly_the_looser_pairs() {
    for parent in L {
        for child in L {
            let got = child.within(parent);
            if child < parent {
                let e = got.unwrap_err();
                assert_eq!(
                    e,
                    IsolationError::Looser {
                        parent,
                        asked: child
                    }
                );
                assert_eq!(e.code(), ISOLATION_LOOSER);
            } else {
                assert_eq!(got, Ok(()), "{child} within {parent}");
            }
        }
    }
}

#[test]
fn the_check_order_is_looser_then_above_max_then_unavailable() {
    let iso = Isolation {
        default: Level::I0,
        swarm_workers: Level::I0,
        max: Level::I1,
    };
    // Looser and above max: looser wins.
    let e = iso
        .child(Level::I4, Some(Level::I3), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(e.code(), ISOLATION_LOOSER);
    // Above max and unenforceable: above max wins.
    let e = iso
        .child(Level::I0, Some(Level::I3), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(e.code(), ISOLATION_ABOVE_MAX);
    // A parent above max asking for nothing: above max, not clamped.
    let e = iso.child(Level::I3, None, Enforce::V0_6).unwrap_err();
    assert_eq!(
        e,
        IsolationError::AboveMax {
            asked: Level::I3,
            max: Level::I1
        }
    );
    // Within max but unenforceable.
    let iso = Isolation {
        max: Level::I4,
        ..iso
    };
    let e = iso
        .child(Level::I0, Some(Level::I4), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(e.code(), ISOLATION_UNAVAILABLE);
}

#[test]
fn level_numbers_and_text_round_trip() {
    for l in L {
        assert_eq!(Level::from_level(l.level()), Some(l));
        assert_eq!(l.to_string().parse::<Level>(), Ok(l));
    }
    assert_eq!(Level::from_level(5), None);
    assert_eq!(Level::from_level(u8::MAX), None);
    for bad in ["i0", "I5", " I1", "I1 ", "", "0", "I"] {
        assert!(bad.parse::<Level>().is_err(), "{bad:?}");
    }
    assert!(L.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(Level::ALL, L);
}
