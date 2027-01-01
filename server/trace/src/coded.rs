//! `h7-errors` code for tracing setup errors.

use h7_errors::{Code, Coded};

use crate::setup::TraceError;

impl Coded for TraceError {
    fn code(&self) -> Code {
        TraceError::code(self)
    }

    fn next_step(&self) -> Option<String> {
        Some(TraceError::next_step(self))
    }
}
