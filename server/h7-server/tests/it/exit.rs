#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `h7-server`'s exit status (error codes spec 16): the status of the
//! failing code's class, 2 for a usage error, 130 for an interrupt.

use h7_errors::{Class, H7Error, codes};
use h7_server::error::ServerError;
use h7_server::{INTERRUPTED, class_status, exit_status};

/// The status each class exits with (error codes spec 6.2).
const STATUS: &[(Class, u8)] = &[
    (Class::H7, 1),
    (Class::Input, 2),
    (Class::Config, 3),
    (Class::Grant, 4),
    (Class::Setup, 5),
    (Class::Network, 6),
    (Class::Backend, 7),
    (Class::Plugin, 8),
    (Class::State, 9),
    (Class::Limit, 10),
    (Class::Transient, 11),
    (Class::Info, 0),
];

#[test]
fn every_class_has_its_status() {
    assert_eq!(STATUS.len(), Class::ALL.len());
    for (class, status) in STATUS {
        assert_eq!(class_status(*class), *status, "{class}");
    }
}

/// One code of each failing class exits with that class's status.
#[test]
fn a_code_of_each_class_exits_with_its_status() {
    for (class, status) in STATUS.iter().filter(|(c, _)| *c != Class::Info) {
        let spec = h7_errors::global()
            .iter()
            .find(|s| s.class == *class && s.code != codes::CANCELLED)
            .unwrap_or_else(|| panic!("no code of class {class}"));
        let e = H7Error::new(spec.code, "it failed");
        assert_eq!(exit_status(&e), *status, "{}", spec.code);
    }
}

/// A usage error is an input error: 2, where it was 1 before.
#[test]
fn a_usage_error_exits_2() {
    let usage = H7Error::from(ServerError::Usage("bad".into()));
    assert_eq!(usage.code(), codes::SERVER_USAGE);
    assert_eq!(exit_status(&usage), 2);
}

/// A run that ends in `h7/cancelled` exits 130, as Ctrl+C does.
#[test]
fn an_interrupt_exits_130() {
    assert_eq!(INTERRUPTED, 130);
    let e = H7Error::new(codes::CANCELLED, "the person stopped it");
    assert_eq!(exit_status(&e), 130);
}

/// No failed run exits 0: an `info` code that ends one exits 1, and so
/// does a code the registry does not know.
#[test]
fn no_failed_run_exits_0() {
    let partial = H7Error::new(codes::IMPORT05_PARTIAL, "2 items were not imported");
    assert_eq!(partial.spec().unwrap().class, Class::Info);
    assert_eq!(exit_status(&partial), 1);
    let unknown = H7Error::new(h7_errors::Code::new("h7/no_such_code_anywhere"), "x");
    assert_eq!(exit_status(&unknown), 1);
}
