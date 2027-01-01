//! The integration tests of h7-svc-backends, linked as one test binary: each
//! module is a file of this folder. Add a new test file here as a module,
//! never as a new tests/*.rs (devtools/test-rules/check.py fails on one).

mod backends;
mod login;
