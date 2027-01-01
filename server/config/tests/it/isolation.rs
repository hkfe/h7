#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_config::isolation::IsolationError;
use h7_config::{Effective, Enforce, Isolation, Level};
use h7_errors::codes::{ISOLATION_ABOVE_MAX, ISOLATION_LOOSER, ISOLATION_UNAVAILABLE};

const V: Enforce = Enforce::V0_6;
const ALL: Enforce = Enforce {
    worktrees: true,
    os_sandbox: true,
    remote: true,
};

fn spec_defaults() -> Isolation {
    Isolation {
        default: Level::I0,
        swarm_workers: Level::I2,
        max: Level::I3,
    }
}

#[test]
fn own_threads_use_the_default() {
    assert_eq!(
        spec_defaults().own_thread(V),
        Ok(Effective {
            asked: Level::I0,
            runs_as: Level::I0
        })
    );
}

#[test]
fn swarm_workers_ask_for_i2_and_run_as_i1_for_now() {
    let e = spec_defaults().swarm_worker(Level::I0, V).unwrap();
    assert_eq!((e.asked, e.runs_as), (Level::I2, Level::I1));
    assert!(e.fell_back());
    let e = spec_defaults().swarm_worker(Level::I0, ALL).unwrap();
    assert_eq!((e.asked, e.runs_as), (Level::I2, Level::I2));
}

#[test]
fn only_a_fall_back_has_something_to_tell() {
    let i2 = Level::I2.enforce(V).unwrap();
    let text = i2.fell_back_text("this thread").unwrap();
    assert!(
        text.starts_with("this thread asked for isolation I2 (its own worktree) but runs as I1: "),
        "{text}"
    );
    assert!(text.contains("worktrees are not built yet"), "{text}");
    for level in [Level::I0, Level::I1] {
        let e = level.enforce(V).unwrap();
        assert!(!e.fell_back(), "{level}");
        assert_eq!(e.fell_back_text("this thread"), None, "{level}");
    }
    let built = Level::I2.enforce(ALL).unwrap();
    assert_eq!(built.fell_back_text("this thread"), None);
}

#[test]
fn a_swarm_worker_is_never_looser_than_its_parent() {
    let iso = spec_defaults();
    assert_eq!(
        iso.swarm_worker(Level::I3, V),
        Err(IsolationError::Unavailable { asked: Level::I3 })
    );
    assert_eq!(
        iso.swarm_worker(Level::I3, ALL).map(|e| e.runs_as),
        Ok(Level::I3)
    );
}

#[test]
fn a_child_inherits_its_parent_s_level() {
    let e = spec_defaults().child(Level::I1, None, V).unwrap();
    assert_eq!(
        e,
        Effective {
            asked: Level::I1,
            runs_as: Level::I1
        }
    );
}

#[test]
fn a_child_may_be_stricter() {
    let e = spec_defaults()
        .child(Level::I0, Some(Level::I1), V)
        .unwrap();
    assert_eq!(e.asked, Level::I1);
}

#[test]
fn a_looser_child_is_refused_not_tightened() {
    assert_eq!(
        spec_defaults().child(Level::I1, Some(Level::I0), V),
        Err(IsolationError::Looser {
            parent: Level::I1,
            asked: Level::I0
        })
    );
}

#[test]
fn within_is_the_one_never_looser_rule() {
    // All 25 pairs: only a looser child is refused.
    for parent in Level::ALL {
        for asked in Level::ALL {
            let want = if asked < parent {
                Err(IsolationError::Looser { parent, asked })
            } else {
                Ok(())
            };
            assert_eq!(asked.within(parent), want, "{asked} within {parent}");
        }
    }
}

#[test]
fn nothing_is_stricter_than_max() {
    let iso = Isolation {
        default: Level::I0,
        swarm_workers: Level::I1,
        max: Level::I1,
    };
    assert_eq!(
        iso.child(Level::I0, Some(Level::I2), ALL),
        Err(IsolationError::AboveMax {
            asked: Level::I2,
            max: Level::I1
        })
    );
}

#[test]
fn levels_0_6_cannot_enforce_are_refused() {
    assert_eq!(
        spec_defaults().child(Level::I0, Some(Level::I3), V),
        Err(IsolationError::Unavailable { asked: Level::I3 })
    );
}

#[test]
fn each_refusal_has_its_code_and_next_step() {
    let looser = IsolationError::Looser {
        parent: Level::I1,
        asked: Level::I0,
    };
    let above = IsolationError::AboveMax {
        asked: Level::I4,
        max: Level::I3,
    };
    let gone = IsolationError::Unavailable { asked: Level::I3 };
    assert_eq!(looser.code(), ISOLATION_LOOSER);
    assert_eq!(above.code(), ISOLATION_ABOVE_MAX);
    assert_eq!(gone.code(), ISOLATION_UNAVAILABLE);
    assert_eq!(
        looser.to_string(),
        "isolation I0 is looser than its parent's I1"
    );
    assert_eq!(
        above.to_string(),
        "isolation I4 is stricter than isolation.max = I3"
    );
    assert_eq!(gone.to_string(), "isolation I3 cannot be enforced yet");
    assert_eq!(looser.next_step(), "start the child at I1 or stricter");
    assert_eq!(
        above.next_step(),
        "ask for I3 or looser, or raise isolation.max in config.toml"
    );
    assert_eq!(
        gone.next_step(),
        "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)"
    );
}

#[test]
fn above_max_is_checked_before_unavailable() {
    assert_eq!(
        spec_defaults().child(Level::I0, Some(Level::I4), V),
        Err(IsolationError::AboveMax {
            asked: Level::I4,
            max: Level::I3
        })
    );
}

#[test]
fn looser_is_checked_before_above_max() {
    assert_eq!(
        spec_defaults().child(Level::I4, Some(Level::I0), V),
        Err(IsolationError::Looser {
            parent: Level::I4,
            asked: Level::I0
        })
    );
}

#[test]
fn a_swarm_parent_above_max_is_refused() {
    assert_eq!(
        spec_defaults().swarm_worker(Level::I4, V),
        Err(IsolationError::AboveMax {
            asked: Level::I4,
            max: Level::I3
        })
    );
}
