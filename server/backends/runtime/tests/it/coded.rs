#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::Duration;

use h7_backend_runtime::codes;
use h7_backend_runtime::hot::SessionError;
use h7_backend_runtime::launch::{DetectError, SpawnError};
use h7_backend_runtime::rate::RateError;
use h7_backend_runtime::record::RecordError;
use h7_backend_runtime::warm::WarmError;
use h7_backend_runtime::{DriverError, EngineError};
use h7_errors::{Code, Coded, Registry};

fn busy() -> RecordError {
    RecordError::Busy {
        thread: "h7://a/b/thread/c".parse().unwrap(),
        waited: Duration::ZERO,
    }
}

#[test]
fn every_runtime_code_is_in_the_builtin_registry() {
    let registry = Registry::builtin();
    for code in codes::ALL {
        let spec = registry
            .by_text(code)
            .unwrap_or_else(|| panic!("{code} is not in h7_errors::BUILTIN"));
        assert!(!spec.title.is_empty() && !spec.next.is_empty(), "{code}");
    }
}

#[test]
fn runtime_errors_are_coded_with_their_text() {
    let cases: Vec<(Box<dyn Coded>, &str)> = vec![
        (
            Box::new(DriverError::Unsupported("x")),
            codes::INPUT_REFUSED,
        ),
        (Box::new(EngineError::Gone), codes::INPUT_REFUSED),
        (
            Box::new(SpawnError::NotFound {
                program: "fake-cli".into(),
                hint: None,
            }),
            codes::SPAWN_FAILED,
        ),
        (Box::new(busy()), codes::RECORD_FAILED),
        (Box::new(WarmError::Empty), codes::RECORD_FAILED),
        (Box::new(SessionError::Record(busy())), codes::RECORD_FAILED),
        (
            Box::new(RateError::Zero { key: "a/m".into() }),
            "h7/config_invalid",
        ),
    ];
    let registry = Registry::builtin();
    for (error, text) in cases {
        assert_eq!(error.code().as_str(), text, "{error}");
        assert!(registry.get(error.code()).is_some(), "{text} is registered");
    }
}

#[test]
fn a_missing_cli_names_its_install_hint_as_the_next_step() {
    let missing = SpawnError::NotFound {
        program: "fake-cli".into(),
        hint: Some("install fake-cli".into()),
    };
    assert_eq!(
        Coded::next_step(&missing).as_deref(),
        Some("install fake-cli")
    );
}

#[test]
fn a_too_old_cli_names_its_install_hint_as_the_next_step() {
    let old = DetectError::TooOld {
        program: "fake-cli".into(),
        found: "0.1.0".into(),
        min: "0.2.0".into(),
        hint: "install fake-cli".into(),
    };
    assert_eq!(Coded::code(&old).as_str(), codes::VERSION);
    assert_eq!(Coded::next_step(&old).as_deref(), Some("install fake-cli"));
}

#[test]
fn every_runtime_code_parses_so_none_falls_back_to_internal() {
    for code in codes::ALL {
        assert!(Code::parse(code).is_ok(), "{code}");
    }
}
