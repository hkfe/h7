//! The integration tests of h7-identity, linked as one test binary: each
//! module is a former `tests/<name>.rs` file (one link per crate, not
//! one per file). nextest still runs every test in its own process.
//! Add a new test file here as a module, never as a new tests/*.rs
//! (devtools/test-rules/check.py fails on one).

#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "../support/mod.rs"]
mod support;

mod codes;
mod errors;
mod grant;
mod grant_nightly;
mod grant_props;
mod keyring;
mod keys;
mod keystore;
mod limits;
mod limits_nightly;
mod secrets_nightly;
