//! The integration tests of h7-accounts, linked as one test binary: each
//! module is a file of this folder. Add a new test file here as a module,
//! never as a new tests/*.rs (devtools/test-rules/check.py fails on one).

#[path = "../support/mod.rs"]
mod support;

mod breaks;
mod codes;
mod file;
mod folders;
mod names;
mod rules;
mod shield;
