#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The schema 3 `runs` key (spec 12): home by default, with-thread parsed
//! but parked with a warning, anything else refused.

use h7_plugins_host::manifest::{Runs, parse};

const HEAD: &str = "schema = 3\nname = \"manager\"\nversion = \"1.0.0\"\ndescription = \"d\"\n";

fn parked(m: &h7_plugins_host::manifest::Manifest) -> bool {
    m.warnings
        .iter()
        .any(|w| w.code.as_str() == "h7/plugin_runs_parked")
}

#[test]
fn runs_defaults_to_home() {
    let m = parse(HEAD, "plugin.toml").unwrap();
    assert_eq!(m.runs, Runs::Home);
    assert!(!parked(&m));
}

#[test]
fn runs_home_is_accepted_quietly() {
    let m = parse(&format!("runs = \"home\"\n{HEAD}"), "plugin.toml").unwrap();
    assert_eq!(m.runs, Runs::Home);
    assert!(!parked(&m));
}

#[test]
fn runs_with_thread_parses_and_warns_it_runs_at_home() {
    let m = parse(&format!("runs = \"with-thread\"\n{HEAD}"), "plugin.toml").unwrap();
    assert_eq!(m.runs, Runs::WithThread);
    assert_eq!(m.runs.as_str(), "with-thread");
    assert!(parked(&m));
    let w = m
        .warnings
        .iter()
        .find(|w| w.code.as_str() == "h7/plugin_runs_parked")
        .unwrap();
    assert!(w.message.contains("runs at home"), "{}", w.message);
}

#[test]
fn an_unknown_runs_value_is_an_error_naming_the_choices() {
    let problems = parse(&format!("runs = \"remote\"\n{HEAD}"), "plugin.toml").unwrap_err();
    assert!(
        problems[0].message.contains("\"home\" or \"with-thread\""),
        "{}",
        problems[0].message
    );
}

#[test]
fn runs_in_an_older_schema_is_an_unknown_key() {
    let old = "runs = \"home\"\nschema = 2\nname = \"x\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n";
    assert!(parse(old, "plugin.toml").is_err());
}
