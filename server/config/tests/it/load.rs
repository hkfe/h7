#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::ffi::OsString;

use h7_config::{Config, ConfigError, Host, HotMemory, Layer, Level, Source, config_path};

const HOST: Host = Host { total_ram_mb: 8192 };

fn vars(list: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    list.iter()
        .map(|(k, v)| (OsString::from(k), OsString::from(v)))
        .collect()
}

fn home_with(text: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(config_path(home.path()), text).unwrap();
    home
}

#[test]
fn the_config_file_is_in_the_home() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(config_path(home.path()), home.path().join("config.toml"));
}

#[test]
fn no_file_means_defaults() {
    let home = tempfile::tempdir().unwrap();
    let config = Config::load_with(home.path(), vars(&[]), HOST).unwrap();
    assert_eq!(config, Config::from_layers(&[], HOST).unwrap());
    assert_eq!(config.limits().mailbox, 1024);
    assert_eq!(config.isolation().default, Level::I0);
    assert_eq!(config.origin("limits.mailbox"), Source::Default);
}

#[test]
fn file_values_are_used_and_traced_to_the_file() {
    let home = home_with("[limits]\nmailbox = 64\n\n[isolation]\ndefault = \"I1\"\n");
    let config = Config::load_with(home.path(), vars(&[]), HOST).unwrap();
    assert_eq!(config.limits().mailbox, 64);
    assert_eq!(config.isolation().default, Level::I1);
    assert_eq!(
        config.origin("limits.mailbox"),
        Source::File(config_path(home.path()))
    );
}

#[test]
fn environment_variables_win_over_the_file() {
    let home = home_with("[limits]\nmailbox = 64\n");
    let config = Config::load_with(
        home.path(),
        vars(&[
            ("H7_LIMITS_MAILBOX", "2048"),
            ("H7_LIMITS_HOT_MEMORY_MB", "auto"),
            ("H7_ISOLATION_DEFAULT", "I1"),
        ]),
        HOST,
    )
    .unwrap();
    assert_eq!(config.limits().mailbox, 2048);
    assert_eq!(config.limits().hot_memory, HotMemory::Auto);
    assert_eq!(config.isolation().default, Level::I1);
    assert_eq!(
        config.origin("limits.mailbox"),
        Source::Env("H7_LIMITS_MAILBOX".into())
    );
}

#[test]
fn other_variables_are_ignored() {
    let home = tempfile::tempdir().unwrap();
    let config =
        Config::load_with(home.path(), vars(&[("PATH", "x"), ("H7_HOME", "/x")]), HOST).unwrap();
    assert_eq!(config, Config::from_layers(&[], HOST).unwrap());
}

#[test]
fn a_misspelt_variable_is_an_error_that_names_it() {
    let home = tempfile::tempdir().unwrap();
    let e = Config::load_with(home.path(), vars(&[("H7_LIMITS_MAILBX", "3")]), HOST).unwrap_err();
    assert!(matches!(&e, ConfigError::Shape { at: Source::Env(v), .. } if v == "H7_LIMITS_MAILBX"));
    assert!(
        e.to_string()
            .starts_with("environment variable H7_LIMITS_MAILBX"),
        "{e}"
    );
}

#[test]
fn bad_toml_names_the_file() {
    let home = home_with("[limits\nmailbox = 3\n");
    let e = Config::load_with(home.path(), vars(&[]), HOST).unwrap_err();
    assert!(
        matches!(
            &e,
            ConfigError::Toml {
                at: Source::File(_),
                ..
            }
        ),
        "{e}"
    );
}

#[test]
fn a_range_error_names_the_file() {
    let home = home_with("[limits]\nmailbox = 0\n");
    let e = Config::load_with(home.path(), vars(&[]), HOST).unwrap_err();
    let path = config_path(home.path());
    assert_eq!(
        e.to_string(),
        format!(
            "{}: limits.mailbox = 0 must be between 1 and 1048576",
            path.display()
        )
    );
}

#[test]
fn inline_layers_stack_in_order() {
    let a = Layer::inline("a", "[limits]\nmailbox = 10").unwrap();
    let b = Layer::inline("b", "[limits]\nmailbox = 20").unwrap();
    let config = Config::from_layers(&[a, b], HOST).unwrap();
    assert_eq!(config.limits().mailbox, 20);
    assert_eq!(config.origin("limits.mailbox"), Source::Inline("b"));
}

#[test]
fn env_layers_come_one_per_variable_in_name_order() {
    let layers = Layer::env(vars(&[
        ("H7_LIMITS_MAILBOX", "5"),
        ("H7_ISOLATION_MAX", "I2"),
    ]))
    .unwrap();
    let names: Vec<Source> = layers.iter().map(|l| l.at.clone()).collect();
    assert_eq!(
        names,
        [
            Source::Env("H7_ISOLATION_MAX".into()),
            Source::Env("H7_LIMITS_MAILBOX".into())
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_variable_that_is_not_text_is_an_error() {
    use std::os::unix::ffi::OsStringExt;

    let bad = vec![(
        OsString::from("H7_LIMITS_MAILBOX"),
        OsString::from_vec(vec![0xff, 0xfe]),
    )];
    let e = Layer::env(bad).unwrap_err();
    assert!(matches!(&e, ConfigError::EnvNotText { var } if var == "H7_LIMITS_MAILBOX"));
    assert_eq!(
        e.next_step(),
        "set H7_LIMITS_MAILBOX to plain text, or unset it"
    );
}

#[cfg(windows)]
#[test]
fn a_variable_that_is_not_text_is_an_error() {
    use std::os::windows::ffi::OsStringExt;

    let bad = vec![(
        OsString::from("H7_LIMITS_MAILBOX"),
        OsString::from_wide(&[0xD800]),
    )];
    let e = Layer::env(bad).unwrap_err();
    assert!(matches!(&e, ConfigError::EnvNotText { var } if var == "H7_LIMITS_MAILBOX"));
}

#[cfg(unix)]
#[test]
fn a_matching_name_that_is_not_text_is_an_error() {
    use std::os::unix::ffi::OsStringExt;

    let bad = vec![(
        OsString::from_vec(b"h7_limits_\xff".to_vec()),
        OsString::from("5"),
    )];
    let e = Layer::env(bad).unwrap_err();
    assert!(matches!(&e, ConfigError::EnvNotText { var } if var.starts_with("h7_limits_")));
    // Other names that are not text are none of H7's business.
    let other = vec![(OsString::from_vec(b"X\xff".to_vec()), OsString::from("5"))];
    assert_eq!(Layer::env(other).unwrap(), vec![]);
}

#[cfg(windows)]
#[test]
fn a_matching_name_that_is_not_text_is_an_error() {
    use std::os::windows::ffi::OsStringExt;

    let mut wide: Vec<u16> = "h7_limits_".encode_utf16().collect();
    wide.push(0xD800);
    let bad = vec![(OsString::from_wide(&wide), OsString::from("5"))];
    let e = Layer::env(bad).unwrap_err();
    assert!(matches!(&e, ConfigError::EnvNotText { var } if var.starts_with("h7_limits_")));
    let other = vec![(OsString::from_wide(&[0x58, 0xD800]), OsString::from("5"))];
    assert_eq!(Layer::env(other).unwrap(), vec![]);
}

#[test]
fn a_config_path_that_cannot_be_read_is_an_error_naming_it() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(config_path(home.path())).unwrap();
    let e = Layer::file(&config_path(home.path())).unwrap_err();
    assert!(
        matches!(&e, ConfigError::Read { at: Source::File(p), .. } if *p == config_path(home.path()))
    );
    assert!(Config::load_with(home.path(), vars(&[]), HOST).is_err());
}

/// A bad value, an empty one (not unset) and one that tries to set a
/// second key all name the variable.
#[test]
fn a_bad_variable_value_names_the_variable() {
    let home = tempfile::tempdir().unwrap();
    for (name, value) in [
        ("H7_LIMITS_MAILBOX", ""),
        ("H7_LIMITS_MAILBOX", "0"),
        ("H7_LIMITS_MAILBOX", "lots"),
        ("H7_LIMITS_MAILBOX", "1\nlog_files = 2"),
        ("H7_LIMITS_", "1"),
        ("H7_ISOLATION_DEFAULT", "I4"),
        ("H7_ISOLATION_MAX", "strict"),
    ] {
        let e = Config::load_with(home.path(), vars(&[(name, value)]), HOST).unwrap_err();
        assert!(
            e.to_string()
                .starts_with(&format!("environment variable {name}")),
            "{name}={value:?}: {e}"
        );
    }
}

// Windows variable names are case-insensitive, and `vars_os` keeps the
// case the user typed.
#[test]
fn the_prefix_matches_in_any_case() {
    let home = tempfile::tempdir().unwrap();
    let config =
        Config::load_with(home.path(), vars(&[("h7_limits_mailbox", "77")]), HOST).unwrap();
    assert_eq!(config.limits().mailbox, 77);
    assert_eq!(
        config.origin("limits.mailbox"),
        Source::Env("h7_limits_mailbox".into())
    );
}

#[test]
fn the_real_environment_and_ram_size_load() {
    // This process's variables, minus any H7_ ones the box may have set.
    let home = tempfile::tempdir().unwrap();
    let others = std::env::vars_os()
        .filter(|(k, _)| !k.to_string_lossy().to_ascii_uppercase().starts_with("H7_"));
    let config = Config::load_with(home.path(), others, Host::detect()).unwrap();
    assert!(config.limits().hot_memory_mb >= 256);
}

/// The error and every source under it, as text.
fn chain(e: &ConfigError) -> String {
    let mut out = e.to_string();
    let mut next = std::error::Error::source(e);
    while let Some(s) = next {
        out.push_str("\n<- ");
        out.push_str(&s.to_string());
        next = s.source();
    }
    out
}

fn mentions_line(text: &str, n: usize) -> bool {
    text.contains(&format!("line {n},")) || text.contains(&format!("line {n}\n"))
}

/// A bad key or type in `[limits]` or `[isolation]` names the line it is
/// on, in an inline layer and in a file.
#[test]
fn a_shape_error_names_its_line() {
    for (text, line) in [
        ("[limits]\nmailbox = 3\nmailboxes = 3\n", 3),
        ("# c\n[isolation]\n\ndefault = \"I9\"", 4),
        ("[ui]\nx = 1\n[limits]\nhot_memory_mb = \"lots\"", 4),
        ("[limits]\nrate = 5\n[isolation]\nmax = \"I1\"", 2),
    ] {
        let e = Layer::inline("t", text).unwrap_err();
        assert!(matches!(e, ConfigError::Shape { .. }), "{e:?}");
        assert!(mentions_line(&chain(&e), line), "{text:?}: {}", chain(&e));
    }
    let home = home_with("[limits]\n\n  warm_threads = -1\n");
    let path = config_path(home.path());
    let e = Layer::file(&path).unwrap_err();
    assert!(
        matches!(&e, ConfigError::Shape { at: Source::File(p), section: "limits", .. } if *p == path),
        "{e:?}"
    );
    assert!(mentions_line(&chain(&e), 3), "{}", chain(&e));
}
