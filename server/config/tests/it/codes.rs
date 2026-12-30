#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_config::isolation::{FELL_BACK_NEXT, IsolationError};
use h7_config::{Config, Host, Layer, Level};
use h7_errors::codes::{
    CONFIG_INVALID, ISOLATION_ABOVE_MAX, ISOLATION_FELL_BACK, ISOLATION_LOOSER,
    ISOLATION_UNAVAILABLE,
};
use h7_errors::{Code, Coded, H7Error, Registry};

const HOST: Host = Host { total_ram_mb: 8192 };

#[test]
fn every_code_config_uses_is_registered() {
    let reg = Registry::builtin();
    let codes: [Code; 5] = [
        CONFIG_INVALID,
        ISOLATION_LOOSER,
        ISOLATION_ABOVE_MAX,
        ISOLATION_UNAVAILABLE,
        ISOLATION_FELL_BACK,
    ];
    for code in codes {
        assert!(reg.get(code).is_some(), "{code}");
    }
}

#[test]
fn the_fall_back_notice_shows_the_registered_next_step() {
    let reg = Registry::builtin();
    let spec = reg.get(ISOLATION_FELL_BACK).unwrap();
    assert_eq!(spec.next, FELL_BACK_NEXT);
    let gone = reg.get(ISOLATION_UNAVAILABLE).unwrap();
    assert!(gone.doc.contains("I2 is not refused"), "{}", gone.doc);
}

#[test]
fn the_trait_and_the_inherent_code_agree() {
    let e = IsolationError::AboveMax {
        asked: Level::I4,
        max: Level::I3,
    };
    assert_eq!(Coded::code(&e), e.code());
    assert_eq!(Coded::next_step(&e), Some(e.next_step()));
    let layer = Layer::inline("config.toml", "[limits]\nmailbox = 0").unwrap();
    let c = Config::from_layers(&[layer], HOST).unwrap_err();
    assert_eq!(Coded::code(&c), c.code());
    assert_eq!(Coded::next_step(&c), Some(c.next_step()));
    assert_eq!(c.code(), "h7/config_invalid");
}

#[test]
fn a_config_error_renders_in_the_h7_form() {
    let layer = Layer::inline("config.toml", "[limits]\nmailbox = 0").unwrap();
    let err = Config::from_layers(&[layer], HOST).unwrap_err();
    let h7: H7Error = err.into();
    assert_eq!(
        h7.render(),
        "config.toml: limits.mailbox = 0 must be between 1 and 1048576: h7/config_invalid\n  next:   set limits.mailbox between 1 and 1048576, or remove it to use the default"
    );
}

#[test]
fn a_toml_error_keeps_its_cause() {
    let err = Layer::inline("config.toml", "[limits\n").unwrap_err();
    let h7: H7Error = err.into();
    assert!(h7.cause_text().is_some_and(|c| !c.is_empty()));
    assert!(
        h7.render()
            .starts_with("config.toml is not valid TOML: h7/config_invalid\n  cause:  "),
        "{}",
        h7.render()
    );
}

#[test]
fn an_isolation_error_converts_with_its_own_code() {
    let e = IsolationError::AboveMax {
        asked: Level::I4,
        max: Level::I3,
    };
    let h7: H7Error = e.into();
    assert_eq!(h7.code(), ISOLATION_ABOVE_MAX);
    assert!(h7.next_step().is_some_and(|n| !n.is_empty()));
}
