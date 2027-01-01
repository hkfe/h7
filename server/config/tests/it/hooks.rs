#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `[hooks]`: how many times `turn.on_stop` may keep the agent going
//! after one message of the person's (plugin API v3 8.3).

use h7_config::{Config, ConfigError, Hooks, Host, Layer, Source};

const HOST: Host = Host { total_ram_mb: 8192 };

#[test]
fn max_continues_is_three_by_default() {
    let config = Config::from_layers(&[], HOST).unwrap();
    assert_eq!(config.hooks().max_continues, 3);
    assert_eq!(*config.hooks(), Hooks::default());
    assert_eq!(config.origin("hooks.max_continues"), Source::Default);
}

#[test]
fn a_layer_sets_it_and_a_later_one_wins() {
    let a = Layer::inline("a", "[hooks]\nmax_continues = 5").unwrap();
    let b = Layer::inline("b", "[hooks]\nmax_continues = 0").unwrap();
    let config = Config::from_layers(std::slice::from_ref(&a), HOST).unwrap();
    assert_eq!(config.hooks().max_continues, 5);
    assert_eq!(config.origin("hooks.max_continues"), Source::Inline("a"));
    // 0 turns continues off.
    let config = Config::from_layers(&[a.clone(), b], HOST).unwrap();
    assert_eq!(config.hooks().max_continues, 0);
    // A layer without the key keeps it.
    let c = Layer::inline("c", "[limits]\nmailbox = 10").unwrap();
    let config = Config::from_layers(&[a, c], HOST).unwrap();
    assert_eq!(config.hooks().max_continues, 5);
}

#[test]
fn too_many_names_the_layer_and_the_bounds() {
    let a = Layer::inline("a", "[hooks]\nmax_continues = 101").unwrap();
    let e = Config::from_layers(&[a], HOST).unwrap_err();
    let ConfigError::HooksRange {
        at,
        key,
        value,
        min,
        max,
    } = &e
    else {
        panic!("{e:?}")
    };
    assert_eq!(
        (at, *key, *value, *min, *max),
        (&Source::Inline("a"), "max_continues", 101, 0, 100)
    );
    assert_eq!(e.code(), "h7/config_invalid");
    assert!(e.next_step().contains("hooks.max_continues"));
}

#[test]
fn an_unknown_key_or_a_bad_type_names_the_table() {
    for text in [
        "[hooks]\nmax_continue = 3",
        "[hooks]\nmax_continues = \"3\"",
    ] {
        let e = Layer::inline("t", text).unwrap_err();
        assert!(
            matches!(
                &e,
                ConfigError::Shape {
                    section: "hooks",
                    ..
                }
            ),
            "{text}: {e:?}"
        );
    }
}
