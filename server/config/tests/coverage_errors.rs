//! Coverage of h7-config's refusals: `h7/config_invalid` for a bad type
//! in every field, unknown keys, the edges of every range and of
//! `[limits.rate]`, and the isolation refusals that come from layering
//! (`isolation.max` lowered by a later layer, a looser child).
//!
//! Codes are compared as text so the file holds whether `code()` returns
//! `&str` or an `h7_errors::Code` (#1119).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::ffi::OsString;

use h7_config::isolation::{
    ISOLATION_ABOVE_MAX, ISOLATION_LOOSER, ISOLATION_UNAVAILABLE, IsolationError,
};
use h7_config::limits::{self, Range};
use h7_config::{CONFIG_INVALID, Config, ConfigError, Enforce, Host, Layer, Level, Source};

const HOST: Host = Host {
    total_ram_mb: 16_384,
};

fn config(layers: &[(&'static str, &str)]) -> Result<Config, ConfigError> {
    let layers: Vec<Layer> = layers
        .iter()
        .map(|&(name, text)| Layer::inline(name, text))
        .collect::<Result<_, _>>()?;
    Config::from_layers(&layers, HOST)
}

fn one(text: &str) -> Result<Config, ConfigError> {
    config(&[("test", text)])
}

fn invalid(text: &str) -> ConfigError {
    let e = one(text).expect_err(text);
    assert_eq!(e.code(), "h7/config_invalid", "{text}: {e}");
    assert_eq!(e.code(), CONFIG_INVALID);
    assert!(!e.next_step().is_empty());
    e
}

const LIMIT_FIELDS: [&str; 8] = [
    "warm_threads",
    "mailbox",
    "helper_queue",
    "helper_timeout_s",
    "plugin_agents",
    "sync_window_ms",
    "log_size_mb",
    "log_files",
];

#[test]
fn a_bad_type_in_any_limits_field_is_config_invalid() {
    let bad_values = [
        "\"10\"",
        "true",
        "1.5",
        "-1",
        "4294967296",
        "[1]",
        "{ n = 1 }",
        "1979-05-27",
    ];
    for field in LIMIT_FIELDS {
        for value in bad_values {
            let text = format!("[limits]\n{field} = {value}");
            let e = invalid(&text);
            match &e {
                ConfigError::Shape { at, section, .. } => {
                    assert_eq!(*section, "limits", "{text}");
                    assert_eq!(at, &Source::Inline("test"), "{text}");
                }
                other => panic!("{text}: want a shape error, got {other:?}"),
            }
            assert_eq!(
                e.next_step(),
                "check the key names and types in [limits]; remove a key to use its default"
            );
            assert_eq!(e.to_string(), "test: [limits] is not valid");
        }
    }
}

#[test]
fn a_bad_hot_memory_value_is_config_invalid() {
    for value in ["\"Auto\"", "\"40%\"", "\"\"", "true", "-1", "1.5", "[256]"] {
        let e = invalid(&format!("[limits]\nhot_memory_mb = {value}"));
        assert!(
            matches!(
                e,
                ConfigError::Shape {
                    section: "limits",
                    ..
                }
            ),
            "{value}: {e:?}"
        );
    }
}

#[test]
fn a_bad_type_in_any_isolation_field_is_config_invalid() {
    for field in ["default", "swarm_workers", "max"] {
        for value in ["\"i1\"", "\"I5\"", "\"1\"", "1", "true", "\"\"", "[\"I1\"]"] {
            let text = format!("[isolation]\n{field} = {value}");
            let e = invalid(&text);
            assert!(
                matches!(
                    e,
                    ConfigError::Shape {
                        section: "isolation",
                        ..
                    }
                ),
                "{text}: {e:?}"
            );
            assert_eq!(
                e.next_step(),
                "check the key names and types in [isolation]; remove a key to use its default"
            );
        }
    }
}

#[test]
fn an_unknown_key_is_config_invalid_in_either_section() {
    for text in [
        "[limits]\nmailboxes = 3",
        "[limits]\nMAILBOX = 3",
        "[limits]\nrates = {}",
        "[isolation]\nminimum = \"I0\"",
        "[isolation]\nDefault = \"I0\"",
    ] {
        let e = invalid(text);
        assert!(matches!(e, ConfigError::Shape { .. }), "{text}: {e:?}");
        // The cause names the key toml refused.
        let cause = std::error::Error::source(&e).unwrap().to_string();
        assert!(cause.contains("unknown field"), "{text}: {cause}");
    }
}

#[test]
fn sections_and_rate_that_are_not_tables_are_config_invalid() {
    for (text, section) in [
        ("limits = 3", "limits"),
        ("limits = \"x\"", "limits"),
        ("limits = []", "limits"),
        ("isolation = \"I1\"", "isolation"),
        ("isolation = 1", "isolation"),
    ] {
        let e = invalid(text);
        assert!(
            matches!(&e, ConfigError::NotATable { section: s, .. } if *s == section),
            "{text}: {e:?}"
        );
        assert_eq!(e.next_step(), format!("write it as a [{section}] table"));
        assert_eq!(e.to_string(), format!("test: {section} must be a table"));
    }
    // `rate` is typed as a table inside [limits], so a number is a shape error.
    let e = invalid("[limits]\nrate = 5");
    assert!(matches!(e, ConfigError::Shape { .. }), "{e:?}");
}

#[test]
fn bad_toml_is_config_invalid_naming_the_layer() {
    let e = Layer::inline("over", "[limits\nmailbox = 3").unwrap_err();
    assert!(matches!(
        &e,
        ConfigError::Toml {
            at: Source::Inline("over"),
            ..
        }
    ));
    assert_eq!(e.code(), "h7/config_invalid");
    assert_eq!(
        e.next_step(),
        "fix the TOML at the line shown; nothing was loaded from it"
    );
    assert_eq!(e.to_string(), "over is not valid TOML");
    assert!(std::error::Error::source(&e).is_some());
    // A key set twice is bad TOML too, not a later-wins merge.
    let e = Layer::inline("twice", "[limits]\nmailbox = 3\nmailbox = 4").unwrap_err();
    assert!(matches!(e, ConfigError::Toml { .. }));
}

const RANGES: [Range; 8] = [
    limits::WARM_THREADS,
    limits::MAILBOX,
    limits::HELPER_QUEUE,
    limits::HELPER_TIMEOUT_S,
    limits::PLUGIN_AGENTS,
    limits::SYNC_WINDOW_MS,
    limits::LOG_SIZE_MB,
    limits::LOG_FILES,
];

#[test]
fn every_range_takes_its_bounds_and_refuses_one_past_each() {
    for range in RANGES {
        let key = range.key;
        for ok in [range.min, range.max] {
            let c = one(&format!("[limits]\n{key} = {ok}"))
                .unwrap_or_else(|e| panic!("{key} = {ok}: {e}"));
            assert_eq!(c.origin(&format!("limits.{key}")), Source::Inline("test"));
        }
        let mut bad = vec![range.max + 1];
        if range.min > 0 {
            bad.push(range.min - 1);
        }
        for value in bad {
            let e = invalid(&format!("[limits]\n{key} = {value}"));
            match &e {
                ConfigError::Range {
                    at,
                    key: k,
                    value: v,
                    min,
                    max,
                } => {
                    assert_eq!(at, &Source::Inline("test"));
                    assert_eq!((*k, *v, *min, *max), (key, value, range.min, range.max));
                }
                other => panic!("{key} = {value}: want a range error, got {other:?}"),
            }
            assert_eq!(
                e.to_string(),
                format!(
                    "test: limits.{key} = {value} must be between {} and {}",
                    range.min, range.max
                )
            );
            assert_eq!(
                e.next_step(),
                format!(
                    "set limits.{key} between {} and {}, or remove it to use the default",
                    range.min, range.max
                )
            );
        }
    }
}

#[test]
fn hot_memory_takes_its_bounds_and_refuses_one_past_each() {
    let ok = |mb: u64| one(&format!("[limits]\nhot_memory_mb = {mb}"));
    assert_eq!(ok(256).unwrap().limits().hot_memory_mb, 256);
    assert_eq!(ok(16_384).unwrap().limits().hot_memory_mb, 16_384);
    for mb in [0, 255, 16_385, i64::MAX.unsigned_abs()] {
        let e = ok(mb).unwrap_err();
        assert!(
            matches!(
                e,
                ConfigError::Range {
                    key: "hot_memory_mb",
                    min: 256,
                    max: 16_384,
                    ..
                }
            ),
            "{mb}: {e:?}"
        );
    }
    // With the RAM size unknown there is no top, and bytes saturate.
    let huge = Layer::inline("t", &format!("[limits]\nhot_memory_mb = {}", i64::MAX)).unwrap();
    let c = Config::from_layers(&[huge], Host { total_ram_mb: 0 }).unwrap();
    assert_eq!(c.limits().hot_memory_bytes(), u64::MAX);
}

#[test]
fn rate_edges() {
    let rate = |entry: &str| one(&format!("[limits.rate]\n{entry}"));
    // Bounds on both numbers, the table form and the burst default.
    let c = rate("\"a/b\" = 1\n\"a/c\" = 1000000\n\"a/d\" = { per_minute = 7 }\n\"a/e\" = { per_minute = 1, burst = 1000000 }").unwrap();
    let r = c.limits().rate();
    assert_eq!(
        r.get("a", "b").map(|l| (l.per_minute, l.burst)),
        Some((1, 1))
    );
    assert_eq!(
        r.get("a", "c").map(|l| (l.per_minute, l.burst)),
        Some((1_000_000, 1_000_000))
    );
    assert_eq!(
        r.get("a", "d").map(|l| (l.per_minute, l.burst)),
        Some((7, 7))
    );
    assert_eq!(
        r.get("a", "e").map(|l| (l.per_minute, l.burst)),
        Some((1, 1_000_000))
    );
    assert_eq!(r.iter().count(), 4);
    // Only the first `/` splits: a model name may hold more.
    let c = rate("\"work/vendor/model\" = 3").unwrap();
    assert!(c.limits().rate().get("work", "vendor/model").is_some());
    // An empty table is no limits.
    assert!(one("[limits.rate]").unwrap().limits().rate().is_empty());

    let refused = [
        ("\"/\" = 5", "the key must be"),
        ("\"\" = 5", "the key must be"),
        ("\"ab\" = 5", "the key must be"),
        ("\"a/b\" = 4294967296", "must be between"),
        ("\"a/b\" = 4294967297", "must be between"),
        ("\"a/b\" = -4294967296", "must be between"),
        ("\"a/b\" = { per_minute = 1000001 }", "must be between"),
        ("\"a/b\" = { per_minute = 0, burst = 5 }", "must be between"),
        (
            "\"a/b\" = { per_minute = 5, burst = 1000001 }",
            "must be between",
        ),
        (
            "\"a/b\" = { per_minute = 5, burst = -1 }",
            "must be between",
        ),
        (
            "\"a/b\" = { per_minute = 5, burst = 4294967296 }",
            "must be between",
        ),
        ("\"a/b\" = 1.5", "want a number"),
        ("\"a/b\" = true", "want a number"),
        ("\"a/b\" = [5]", "want a number"),
        ("\"a/b\" = {}", "want a number"),
        ("\"a/b\" = { per_minute = \"5\" }", "want a number"),
        ("\"a/b\" = { per_minute = 5.0 }", "want a number"),
        ("\"a/b\" = { per_minute = 5, burst = 1.0 }", "want a number"),
    ];
    for (entry, want) in refused {
        let e = rate(entry).unwrap_err();
        assert_eq!(e.code(), "h7/config_invalid");
        match &e {
            ConfigError::Rate { at, problem, .. } => {
                assert_eq!(at, &Source::Inline("test"), "{entry}");
                assert!(problem.contains(want), "{entry}: {problem}");
            }
            other => panic!("{entry}: want a rate error, got {other:?}"),
        }
        assert!(
            e.next_step().starts_with("write limits.rate."),
            "{entry}: {}",
            e.next_step()
        );
    }
}

#[test]
fn a_lowered_max_in_a_later_layer_refuses_an_earlier_default() {
    let e = config(&[
        ("file", "[isolation]\ndefault = \"I2\""),
        ("env", "[isolation]\nmax = \"I1\""),
    ])
    .unwrap_err();
    assert_eq!(e.code(), "h7/config_invalid");
    match &e {
        ConfigError::AboveMax {
            at,
            key,
            level,
            max,
            max_at,
        } => {
            assert_eq!(
                (at, *key, *level, *max, max_at),
                (
                    &Source::Inline("file"),
                    "default",
                    Level::I2,
                    Level::I1,
                    &Source::Inline("env")
                )
            );
        }
        other => panic!("want above max, got {other:?}"),
    }
    assert_eq!(
        e.to_string(),
        "file: isolation.default = I2 is stricter than isolation.max = I1 (set by env)"
    );
    assert_eq!(
        e.next_step(),
        "lower isolation.default or raise isolation.max"
    );
    // A swarm level the user set is checked too, not lowered to the max.
    let e = config(&[
        ("file", "[isolation]\nswarm_workers = \"I2\""),
        ("env", "[isolation]\nmax = \"I0\""),
    ])
    .unwrap_err();
    assert!(
        matches!(
            e,
            ConfigError::AboveMax {
                key: "swarm_workers",
                level: Level::I2,
                max: Level::I0,
                ..
            }
        ),
        "{e:?}"
    );
    // Raising the max back in a third layer makes it load again.
    assert!(
        config(&[
            ("file", "[isolation]\ndefault = \"I2\""),
            ("env", "[isolation]\nmax = \"I1\""),
            ("later", "[isolation]\nmax = \"I2\""),
        ])
        .is_ok()
    );
}

#[test]
fn a_built_in_default_above_a_lowered_max_names_the_default() {
    // A default set in one layer, a max in another: the error names both.
    let e = config(&[
        ("a", "[isolation]\ndefault = \"I1\""),
        ("b", "[isolation]\nmax = \"I0\""),
    ])
    .unwrap_err();
    assert!(
        matches!(
            &e,
            ConfigError::AboveMax {
                max_at: Source::Inline("b"),
                ..
            }
        ),
        "{e:?}"
    );
    // A level above the built-in max (I3) names the built-in default.
    let e = one("[isolation]\ndefault = \"I4\"").unwrap_err();
    assert!(
        matches!(
            &e,
            ConfigError::AboveMax {
                max_at: Source::Default,
                max: Level::I3,
                ..
            }
        ),
        "{e:?}"
    );
    assert!(
        e.to_string().ends_with("(set by the built-in default)"),
        "{e}"
    );
}

#[test]
fn a_level_this_build_cannot_enforce_is_config_invalid_in_any_layer() {
    for (key, layers) in [
        (
            "default",
            vec![
                ("a", "[isolation]\nmax = \"I4\""),
                ("b", "[isolation]\ndefault = \"I3\""),
            ],
        ),
        (
            "swarm_workers",
            vec![("a", "[isolation]\nswarm_workers = \"I4\"\nmax = \"I4\"")],
        ),
    ] {
        let e = config(&layers).unwrap_err();
        assert_eq!(e.code(), "h7/config_invalid");
        assert!(
            matches!(&e, ConfigError::Unenforceable { key: k, .. } if *k == key),
            "{key}: {e:?}"
        );
        assert_eq!(
            e.next_step(),
            format!("set isolation.{key} to I0, I1 or I2 (I2 runs as I1 until worktrees ship)")
        );
        assert!(e.to_string().contains("cannot be enforced yet"), "{e}");
    }
}

#[test]
fn a_child_of_a_layered_config_is_never_looser_than_its_parent() {
    let c = config(&[
        ("file", "[isolation]\ndefault = \"I1\"\nmax = \"I2\""),
        ("env", "[isolation]\nswarm_workers = \"I1\""),
    ])
    .unwrap();
    let iso = c.isolation();
    assert_eq!(c.origin("isolation.default"), Source::Inline("file"));
    assert_eq!(c.origin("isolation.swarm_workers"), Source::Inline("env"));
    let own = iso.own_thread(Enforce::V0_6).unwrap();
    assert_eq!((own.asked, own.runs_as), (Level::I1, Level::I1));

    let looser = iso
        .child(Level::I1, Some(Level::I0), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(
        looser,
        IsolationError::Looser {
            parent: Level::I1,
            asked: Level::I0
        }
    );
    assert_eq!(looser.code(), "h7/isolation_looser");
    assert_eq!(looser.code(), ISOLATION_LOOSER);
    assert_eq!(looser.next_step(), "start the child at I1 or stricter");
    assert_eq!(
        looser.to_string(),
        "isolation I0 is looser than its parent's I1"
    );

    let above = iso
        .child(Level::I1, Some(Level::I3), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(
        above,
        IsolationError::AboveMax {
            asked: Level::I3,
            max: Level::I2
        }
    );
    assert_eq!(above.code(), "h7/isolation_above_max");
    assert_eq!(above.code(), ISOLATION_ABOVE_MAX);
    assert_eq!(
        above.next_step(),
        "ask for I2 or looser, or raise isolation.max in config.toml"
    );
    // A swarm under a parent above max is refused at the parent's level.
    assert!(matches!(
        iso.swarm_worker(Level::I3, Enforce::V0_6),
        Err(IsolationError::AboveMax {
            asked: Level::I3,
            ..
        })
    ));
    // I2 runs as I1 now; with worktrees it runs as asked.
    let child = iso
        .child(Level::I1, Some(Level::I2), Enforce::V0_6)
        .unwrap();
    assert!(child.fell_back());
    let can = Enforce {
        worktrees: true,
        ..Enforce::V0_6
    };
    assert!(
        !iso.child(Level::I1, Some(Level::I2), can)
            .unwrap()
            .fell_back()
    );
}

#[test]
fn an_unavailable_level_is_its_own_code() {
    let c = one("[isolation]\nmax = \"I4\"").unwrap();
    let e = c
        .isolation()
        .child(Level::I0, Some(Level::I3), Enforce::V0_6)
        .unwrap_err();
    assert_eq!(e, IsolationError::Unavailable { asked: Level::I3 });
    assert_eq!(e.code(), "h7/isolation_unavailable");
    assert_eq!(e.code(), ISOLATION_UNAVAILABLE);
    assert_eq!(
        e.next_step(),
        "use I0, I1 or I2 (I2 runs as I1 until worktrees ship)"
    );
    // With the support, I3 and I4 run as asked.
    let all = Enforce {
        worktrees: true,
        os_sandbox: true,
        remote: true,
    };
    for level in [Level::I3, Level::I4] {
        let ran = c.isolation().child(Level::I0, Some(level), all).unwrap();
        assert_eq!(ran.runs_as, level);
    }
}

#[test]
fn levels_parse_and_number_both_ways() {
    for level in Level::ALL {
        assert_eq!(level.to_string().parse::<Level>(), Ok(level));
        assert_eq!(Level::from_level(level.level()), Some(level));
    }
    assert_eq!(Level::from_level(5), None);
    let e = "i1".parse::<Level>().unwrap_err();
    assert_eq!(e.text, "i1");
    assert_eq!(e.to_string(), "\"i1\" is not an isolation level (I0 to I4)");
}

#[test]
fn an_environment_layer_with_a_bad_value_names_the_variable() {
    let vars = |list: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
        list.iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect()
    };
    let home = tempfile::tempdir().unwrap();
    for (name, value) in [
        ("H7_LIMITS_MAILBOX", "0"),
        ("H7_LIMITS_MAILBOX", "lots"),
        ("H7_LIMITS_MAILBOX", "1\nlog_files = 2"),
        ("H7_LIMITS_NOPE", "1"),
        ("H7_LIMITS_", "1"),
        ("H7_ISOLATION_DEFAULT", "I4"),
        ("H7_ISOLATION_MAX", "strict"),
    ] {
        let e = Config::load_with(home.path(), vars(&[(name, value)]), HOST).unwrap_err();
        assert_eq!(e.code(), "h7/config_invalid", "{name}={value}");
        assert!(
            e.to_string()
                .starts_with(&format!("environment variable {name}")),
            "{name}={value}: {e}"
        );
    }
    // A rate table in one variable is read as a TOML value too.
    let e = Config::load_with(
        home.path(),
        vars(&[("H7_LIMITS_RATE", "{ \"a/b\" = 0 }")]),
        HOST,
    )
    .unwrap_err();
    assert!(
        matches!(&e, ConfigError::Rate { at: Source::Env(v), .. } if v == "H7_LIMITS_RATE"),
        "{e:?}"
    );
}

#[test]
fn a_config_file_with_a_bad_value_names_the_file() {
    let home = tempfile::tempdir().unwrap();
    let path = h7_config::config_path(home.path());
    std::fs::write(&path, "[limits]\nlog_files = 0\n").unwrap();
    let e = Config::load_with(home.path(), Vec::new(), HOST).unwrap_err();
    assert!(
        matches!(&e, ConfigError::Range { at: Source::File(p), .. } if *p == path),
        "{e:?}"
    );
    std::fs::write(&path, "[limits\n").unwrap();
    let e = Config::load_with(home.path(), Vec::new(), HOST).unwrap_err();
    assert!(matches!(&e, ConfigError::Toml { at: Source::File(p), .. } if *p == path));
    // A directory where the file should be cannot be read.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let e = Config::load_with(home.path(), Vec::new(), HOST).unwrap_err();
    assert!(matches!(e, ConfigError::Read { .. }), "{e:?}");
    assert_eq!(
        e.next_step(),
        "check that the file exists and H7 may read it"
    );
    assert!(e.to_string().ends_with("could not be read"), "{e}");
}
