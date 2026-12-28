#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_config::rate::RateLimit;
use h7_config::{
    ConfigError, Effective, Enforce, Host, HotMemory, Isolation, Level, Limits, Origins, Partial,
    Source,
};

const HOST: Host = Host {
    total_ram_mb: 16_384,
};

const SPEC_TOML: &str = r#"
[limits]
hot_memory_mb      = "auto"   # 40% of RAM; hot set is kept under it
warm_threads       = 500      # beyond this, least recently active go cold
mailbox            = 1024     # default bound per actor
helper_queue       = 32       # helper calls waiting
helper_timeout_s   = 30
plugin_agents      = 3        # background agents per plugin
sync_window_ms     = 50       # log durability window
log_size_mb        = 10       # server.log rotation
log_files          = 5
process_pool       = 0        # CLI processes started ahead of a thread; 0 is off

[isolation]
default       = "I0"   # your own threads
swarm_workers = "I2"   # parked until worktrees ship; falls back to I1
max           = "I3"
"#;

fn layer(text: &str) -> Result<Partial, ConfigError> {
    let root: toml::Table = toml::from_str(text).unwrap();
    Partial::from_root(&root, &Source::Inline("test"))
}

fn resolve_with(text: &str, host: Host) -> Result<(Limits, Isolation), ConfigError> {
    let mut base = Partial::default();
    let mut origins = Origins::default();
    base.merge(layer(text)?, &Source::Inline("test"), &mut origins);
    base.resolve(&origins, host)
}

fn resolve(text: &str) -> Result<(Limits, Isolation), ConfigError> {
    resolve_with(text, HOST)
}

#[test]
fn defaults_match_the_spec() {
    let (l, i) = resolve("").unwrap();
    assert_eq!(l.hot_memory, HotMemory::Auto);
    assert_eq!(l.hot_memory_mb, 6_553); // 40% of 16 384
    assert_eq!(
        (
            l.warm_threads,
            l.mailbox,
            l.helper_queue,
            l.helper_timeout_s
        ),
        (500, 1024, 32, 30)
    );
    assert_eq!(
        (
            l.plugin_agents,
            l.sync_window_ms,
            l.log_size_mb,
            l.log_files
        ),
        (3, 50, 10, 5)
    );
    assert_eq!(l.process_pool, 0, "0.5 started no CLI ahead of a thread");
    assert_eq!(
        (i.default, i.swarm_workers, i.max),
        (Level::I0, Level::I2, Level::I3)
    );
}

#[test]
fn the_spec_block_is_the_defaults() {
    assert_eq!(resolve(SPEC_TOML).unwrap(), resolve("").unwrap());
}

#[test]
fn durations_and_bytes() {
    let (l, _) = resolve("").unwrap();
    assert_eq!(l.helper_timeout(), std::time::Duration::from_secs(30));
    assert_eq!(l.sync_window(), std::time::Duration::from_millis(50));
    assert_eq!(l.log_size_bytes(), 10 * 1024 * 1024);
    assert_eq!(l.hot_memory_bytes(), 6_553 * 1024 * 1024);
}

#[test]
fn hot_memory_on_a_host_below_the_minimum_still_allows_the_minimum() {
    let small = Host { total_ram_mb: 200 };
    let (l, _) = resolve_with("[limits]\nhot_memory_mb = 256", small).unwrap();
    assert_eq!(l.hot_memory_mb, 256);
    let e = resolve_with("[limits]\nhot_memory_mb = 300", small).unwrap_err();
    assert!(
        matches!(
            e,
            ConfigError::Range {
                key: "hot_memory_mb",
                min: 256,
                max: 256,
                ..
            }
        ),
        "{e}"
    );
}

#[test]
fn hot_memory_takes_a_number_of_mb() {
    let (l, _) = resolve("[limits]\nhot_memory_mb = 4096").unwrap();
    assert_eq!((l.hot_memory, l.hot_memory_mb), (HotMemory::Mb(4096), 4096));
}

/// `"auto"` is 40% of RAM rounded down, never below 256 MB, and 2048 MB
/// when RAM is unknown. On hosts no machine has, `ram * 40` saturates.
#[test]
fn auto_hot_memory_is_40_percent_of_ram_with_a_floor() {
    for (ram, auto) in [
        (0, 2048),
        (1, 256),
        (300, 256),
        (639, 256), // 255.6 rounds down, then the floor
        (640, 256),
        (641, 256),
        (643, 257),
        (16_384, 6_553),
        (u64::MAX / 40, u64::MAX / 40 * 40 / 100),
        (u64::MAX / 40 + 1, u64::MAX / 100),
        (u64::MAX, u64::MAX / 100),
    ] {
        let host = Host { total_ram_mb: ram };
        assert_eq!(host.auto_hot_memory_mb(), auto, "ram {ram}");
        let (l, _) = resolve_with("", host).unwrap();
        assert_eq!(
            (l.hot_memory, l.hot_memory_mb),
            (HotMemory::Auto, auto),
            "ram {ram}"
        );
    }
}

/// MB to bytes saturates at `u64::MAX` instead of wrapping.
#[test]
fn hot_memory_bytes_saturate_instead_of_wrapping() {
    let (l, _) = resolve_with(
        "",
        Host {
            total_ram_mb: u64::MAX,
        },
    )
    .unwrap();
    assert_eq!(l.hot_memory_bytes(), u64::MAX);
    let (l, _) = resolve_with(
        "[limits]\nhot_memory_mb = 9223372036854775807",
        Host { total_ram_mb: 0 },
    )
    .unwrap();
    assert_eq!(l.hot_memory_bytes(), u64::MAX);
}

#[test]
fn detected_ram_gives_a_usable_auto_budget() {
    // Depends on the machine, so only the floor is checked.
    assert!(Host::detect().auto_hot_memory_mb() >= 256);
}

#[test]
fn hot_memory_out_of_range_is_refused() {
    // 256 MB up to the host's RAM (16 384 here), both bounds included.
    for ok in [256, 16_384] {
        let (l, _) = resolve(&format!("[limits]\nhot_memory_mb = {ok}")).unwrap();
        assert_eq!(l.hot_memory_mb, ok);
    }
    for mb in [0, 100, 255, 16_385, 20_000, i64::MAX.unsigned_abs()] {
        let text = format!("[limits]\nhot_memory_mb = {mb}");
        let e = resolve(&text).unwrap_err();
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
            "{text}: {e}"
        );
    }
}

#[test]
fn hot_memory_text_other_than_auto_is_refused() {
    let e = resolve("[limits]\nhot_memory_mb = \"lots\"").unwrap_err();
    assert!(
        matches!(
            e,
            ConfigError::Shape {
                section: "limits",
                ..
            }
        ),
        "{e}"
    );
    let why = std::error::Error::source(&e).unwrap().to_string();
    assert!(why.contains("want \"auto\""), "{why}");
}

#[test]
fn a_number_out_of_range_names_key_value_and_bounds() {
    let e = resolve("[limits]\nmailbox = 0").unwrap_err();
    assert!(matches!(
        e,
        ConfigError::Range {
            key: "mailbox",
            value: 0,
            min: 1,
            ..
        }
    ));
    assert_eq!(
        e.to_string(),
        "test: limits.mailbox = 0 must be between 1 and 1048576"
    );
    assert_eq!(e.code(), "h7/config_invalid");
    assert_eq!(
        e.next_step(),
        "set limits.mailbox between 1 and 1048576, or remove it to use the default"
    );
}

#[test]
fn every_range_is_checked() {
    // Plan 11a Decision 4: each bound is accepted, one past it is refused
    // with the key, the value and both bounds.
    let ranges: [(&str, u64, u64); 9] = [
        ("warm_threads", 0, 1_000_000),
        ("mailbox", 1, 1_048_576),
        ("helper_queue", 1, 65_536),
        ("helper_timeout_s", 1, 3_600),
        ("plugin_agents", 0, 64),
        ("sync_window_ms", 1, 5_000),
        ("log_size_mb", 1, 1_024),
        ("log_files", 1, 100),
        ("process_pool", 0, 16),
    ];
    for (key, min, max) in ranges {
        for ok in [min, max] {
            let text = format!("[limits]\n{key} = {ok}");
            assert!(resolve(&text).is_ok(), "{text}");
        }
        let past = std::iter::once(max + 1).chain(min.checked_sub(1));
        for value in past {
            let text = format!("[limits]\n{key} = {value}");
            let e = resolve(&text).unwrap_err();
            assert!(
                matches!(
                    e,
                    ConfigError::Range { key: k, value: v, min: lo, max: hi, .. }
                        if (k, v, lo, hi) == (key, value, min, max)
                ),
                "{text}: {e}"
            );
        }
    }
}

#[test]
fn unknown_keys_and_wrong_types_are_refused() {
    const LIMITS: [&str; 9] = [
        "warm_threads",
        "mailbox",
        "helper_queue",
        "helper_timeout_s",
        "plugin_agents",
        "sync_window_ms",
        "log_size_mb",
        "log_files",
        "process_pool",
    ];
    const NOT_A_COUNT: [&str; 8] = [
        "\"10\"",
        "true",
        "1.5",
        "-1",
        "4294967296",
        "[1]",
        "{ n = 1 }",
        "1979-05-27",
    ];
    let mut cases: Vec<(String, &str)> = Vec::new();
    for key in LIMITS {
        for value in NOT_A_COUNT {
            cases.push((format!("[limits]\n{key} = {value}"), "limits"));
        }
    }
    for value in ["\"Auto\"", "\"40%\"", "\"\"", "true", "-1", "1.5", "[256]"] {
        cases.push((format!("[limits]\nhot_memory_mb = {value}"), "limits"));
    }
    for key in ["default", "swarm_workers", "max"] {
        for value in ["\"I9\"", "\"i1\"", "\"1\"", "1", "true", "\"\"", "[\"I1\"]"] {
            cases.push((format!("[isolation]\n{key} = {value}"), "isolation"));
        }
    }
    // Unknown keys, also in another case, and a table where none goes.
    for (text, section) in [
        ("[limits]\nmailbx = 3", "limits"),
        ("[limits]\nMAILBOX = 3", "limits"),
        ("[limits]\nrates = {}", "limits"),
        ("[limits]\nrate = 5", "limits"),
        ("[isolation]\nminimum = \"I0\"", "isolation"),
        ("[isolation]\nDefault = \"I0\"", "isolation"),
    ] {
        cases.push((text.to_string(), section));
    }
    for (text, section) in &cases {
        let e = resolve(text).unwrap_err();
        assert!(
            matches!(&e, ConfigError::Shape { section: s, .. } if s == section),
            "{text}: {e}"
        );
        assert_eq!(e.code(), "h7/config_invalid", "{text}");
        assert_eq!(
            e.next_step(),
            format!(
                "check the key names and types in [{section}]; remove a key to use its default"
            ),
            "{text}"
        );
    }
}

#[test]
fn a_section_that_is_not_a_table_is_refused() {
    for (text, section) in [
        ("limits = 3", "limits"),
        ("limits = \"x\"", "limits"),
        ("limits = []", "limits"),
        ("isolation = \"I1\"", "isolation"),
        ("isolation = 1", "isolation"),
    ] {
        let e = resolve(text).unwrap_err();
        assert!(
            matches!(&e, ConfigError::NotATable { section: s, .. } if *s == section),
            "{text}: {e}"
        );
        assert_eq!(e.to_string(), format!("test: {section} must be a table"));
        assert_eq!(e.next_step(), format!("write it as a [{section}] table"));
    }
}

#[test]
fn other_tables_are_left_alone() {
    assert!(resolve("[plugins.allowed]\nx = 1\n[model]\nname = \"opus\"").is_ok());
}

#[test]
fn rate_limits_are_typed_per_account_and_model() {
    let (l, _) = resolve(
        "[limits.rate]\n\"work/opus\" = 50\n\"home/sonnet\" = { per_minute = 100, burst = 10 }",
    )
    .unwrap();
    assert_eq!(
        l.rate().get("work", "opus"),
        Some(RateLimit {
            per_minute: 50,
            burst: 50
        })
    );
    assert_eq!(
        l.rate().get("home", "sonnet"),
        Some(RateLimit {
            per_minute: 100,
            burst: 10
        })
    );
    assert_eq!(l.rate().get("work", "sonnet"), None);
    assert_eq!(l.rate().len(), 2);
    // Both bounds; only the first `/` splits, so a model name may hold more.
    let (l, _) = resolve(
        "[limits.rate]\n\"a/b\" = 1\n\"a/c\" = 1000000\n\"a/v/m\" = { per_minute = 1, burst = 1000000 }",
    )
    .unwrap();
    let pair = |model| l.rate().get("a", model).map(|r| (r.per_minute, r.burst));
    assert_eq!(pair("b"), Some((1, 1)));
    assert_eq!(pair("c"), Some((1_000_000, 1_000_000)));
    assert_eq!(pair("v/m"), Some((1, 1_000_000)));
    assert!(resolve("").unwrap().0.rate().is_empty());
}

#[test]
fn bad_rate_limits_are_refused() {
    const BAD_KEY: &str = "the key must be";
    const BAD_VALUE: &str = "want a number of requests per minute";
    const BAD_RANGE: &str = "must be between 1 and 1000000";
    for (text, want_key, want) in [
        ("\"opus\" = 5", "opus", BAD_KEY),
        ("\"/opus\" = 5", "/opus", BAD_KEY),
        ("\"work/\" = 5", "work/", BAD_KEY),
        ("\"\" = 5", "", BAD_KEY),
        ("\"/\" = 5", "/", BAD_KEY),
        ("\"work/opus\" = 0", "work/opus", BAD_RANGE),
        ("\"work/opus\" = 1000001", "work/opus", BAD_RANGE),
        ("\"work/opus\" = -1", "work/opus", BAD_RANGE),
        ("\"work/opus\" = 4294967296", "work/opus", BAD_RANGE),
        ("\"work/opus\" = -4294967296", "work/opus", BAD_RANGE),
        (
            "\"work/opus\" = { per_minute = 1000001 }",
            "work/opus",
            BAD_RANGE,
        ),
        (
            "\"work/opus\" = { per_minute = 0, burst = 5 }",
            "work/opus",
            BAD_RANGE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = 1000001 }",
            "work/opus",
            BAD_RANGE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = -1 }",
            "work/opus",
            BAD_RANGE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = 4294967296 }",
            "work/opus",
            BAD_RANGE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = 0 }",
            "work/opus",
            BAD_RANGE,
        ),
        ("\"work/opus\" = \"fast\"", "work/opus", BAD_VALUE),
        ("\"work/opus\" = 1.5", "work/opus", BAD_VALUE),
        ("\"work/opus\" = true", "work/opus", BAD_VALUE),
        ("\"work/opus\" = [5]", "work/opus", BAD_VALUE),
        ("\"work/opus\" = {}", "work/opus", BAD_VALUE),
        (
            "\"work/opus\" = { per_minute = \"5\" }",
            "work/opus",
            BAD_VALUE,
        ),
        (
            "\"work/opus\" = { per_minute = 5.0 }",
            "work/opus",
            BAD_VALUE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = 1.0 }",
            "work/opus",
            BAD_VALUE,
        ),
        ("\"work/opus\" = { burst = 3 }", "work/opus", BAD_VALUE),
        (
            "\"work/opus\" = { per_minute = 5, speed = 1 }",
            "work/opus",
            BAD_VALUE,
        ),
        (
            "\"work/opus\" = { per_minute = 5, burst = \"x\" }",
            "work/opus",
            BAD_VALUE,
        ),
    ] {
        let e = resolve(&format!("[limits.rate]\n{text}")).unwrap_err();
        match &e {
            ConfigError::Rate { at, key, problem } => {
                // The layer that set the entry is named, not the default.
                assert_eq!(at, &Source::Inline("test"), "{text}: {e}");
                assert_eq!(key, want_key, "{text}: {e}");
                assert!(problem.contains(want), "{text}: {e}");
            }
            other => panic!("{text}: want a rate error, got {other}"),
        }
    }
}

#[test]
fn a_bad_rate_entry_names_the_layer_that_set_it() {
    let mut base = Partial::default();
    let mut origins = Origins::default();
    base.merge(
        layer("[limits.rate]\n\"work/opus\" = 5\n\"home/opus\" = 0").unwrap(),
        &Source::Inline("a"),
        &mut origins,
    );
    base.merge(
        layer("[limits.rate]\n\"work/opus\" = 7").unwrap(),
        &Source::Inline("b"),
        &mut origins,
    );
    let e = base.resolve(&origins, HOST).unwrap_err();
    assert_eq!(
        e.to_string(),
        "a: limits.rate.\"home/opus\": per_minute and burst must be between 1 and 1000000"
    );
}

#[test]
fn a_rate_key_with_a_quote_is_escaped_in_messages() {
    let e = resolve("[limits.rate]\n'a\"b' = 5").unwrap_err();
    assert_eq!(
        e.to_string(),
        "test: limits.rate.\"a\\\"b\": the key must be \"<account>/<model>\""
    );
    assert!(
        e.next_step().starts_with("write limits.rate.\"a\\\"b\" as"),
        "{}",
        e.next_step()
    );
}

#[test]
fn limits_serialize() {
    // Plan 9 sends live queue depths ("3 waiting"); this is the config side.
    let (l, _) = resolve("[limits.rate]\n\"work/opus\" = 1").unwrap();
    let json = serde_json::to_value(&l).unwrap();
    assert_eq!(json["hot_memory"], "auto");
    assert_eq!(json["mailbox"], 1024);
    assert!(json.get("rate").is_none());
}

#[test]
fn a_level_the_build_cannot_enforce_is_refused() {
    let e = resolve("[isolation]\ndefault = \"I3\"").unwrap_err();
    assert!(matches!(
        e,
        ConfigError::Unenforceable {
            at: Source::Inline("test"),
            key: "default",
            level: Level::I3,
        }
    ));
}

#[test]
fn a_level_above_max_is_refused() {
    let e = resolve("[isolation]\ndefault = \"I4\"").unwrap_err();
    assert!(matches!(
        e,
        ConfigError::AboveMax {
            at: Source::Inline("test"),
            key: "default",
            level: Level::I4,
            max: Level::I3,
            max_at: Source::Default,
        }
    ));
    let e = resolve("[isolation]\nmax = \"I1\"\nswarm_workers = \"I2\"").unwrap_err();
    assert!(matches!(
        e,
        ConfigError::AboveMax {
            key: "swarm_workers",
            ..
        }
    ));
}

#[test]
fn an_above_max_error_names_both_layers() {
    let mut base = Partial::default();
    let mut origins = Origins::default();
    base.merge(
        layer("[isolation]\nswarm_workers = \"I2\"").unwrap(),
        &Source::Inline("a"),
        &mut origins,
    );
    base.merge(
        layer("[isolation]\nmax = \"I1\"").unwrap(),
        &Source::Inline("b"),
        &mut origins,
    );
    let e = base.resolve(&origins, HOST).unwrap_err();
    assert_eq!(
        e.to_string(),
        "a: isolation.swarm_workers = I2 is stricter than isolation.max = I1 (set by b)"
    );
}

#[test]
fn the_default_swarm_level_follows_a_lower_max() {
    let (_, i) = resolve("[isolation]\nmax = \"I1\"").unwrap();
    assert_eq!(
        (i.default, i.swarm_workers, i.max),
        (Level::I0, Level::I1, Level::I1)
    );
}

#[test]
fn a_later_layer_wins_and_origins_say_who_set_what() {
    let mut base = Partial::default();
    let mut origins = Origins::default();
    base.merge(
        layer("[limits]\nmailbox = 10\nwarm_threads = 7").unwrap(),
        &Source::Inline("a"),
        &mut origins,
    );
    base.merge(
        layer("[limits]\nmailbox = 20").unwrap(),
        &Source::Inline("b"),
        &mut origins,
    );
    let (l, _) = base.resolve(&origins, HOST).unwrap();
    assert_eq!((l.mailbox, l.warm_threads), (20, 7));
    assert_eq!(origins.of("limits.mailbox"), Source::Inline("b"));
    assert_eq!(origins.of("limits.warm_threads"), Source::Inline("a"));
    assert!(origins.is_default("limits.helper_queue"));
}

#[test]
fn levels_order_by_strictness_and_parse() {
    assert!(Level::I0 < Level::I1 && Level::I1 < Level::I2 && Level::I3 < Level::I4);
    assert_eq!("I2".parse::<Level>().unwrap(), Level::I2);
    assert_eq!(Level::I3.to_string(), "I3");
    assert!("i2".parse::<Level>().is_err());
    for level in Level::ALL {
        assert_eq!(Level::from_level(level.level()), Some(level));
    }
    assert_eq!(Level::I3.level(), 3);
    assert_eq!(Level::from_level(5), None);
}

#[test]
fn what_0_6_enforces() {
    let v = Enforce::V0_6;
    assert_eq!(
        Level::I0.enforce(v),
        Some(Effective {
            asked: Level::I0,
            runs_as: Level::I0
        })
    );
    assert_eq!(
        Level::I1.enforce(v),
        Some(Effective {
            asked: Level::I1,
            runs_as: Level::I1
        })
    );
    let i2 = Level::I2.enforce(v).unwrap();
    assert_eq!(i2.runs_as, Level::I1);
    assert!(i2.fell_back());
    assert_eq!(Level::I3.enforce(v), None);
    assert_eq!(Level::I4.enforce(v), None);
    let all = Enforce {
        worktrees: true,
        os_sandbox: true,
        remote: true,
    };
    assert_eq!(Level::I4.enforce(all).map(|e| e.runs_as), Some(Level::I4));
}

#[test]
fn source_names_read_well() {
    assert_eq!(Source::Default.to_string(), "the built-in default");
    assert_eq!(
        Source::Env("H7_LIMITS_MAILBOX".into()).to_string(),
        "environment variable H7_LIMITS_MAILBOX"
    );
}
