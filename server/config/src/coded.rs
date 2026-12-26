//! `h7-errors` codes for this crate's errors. Each code is defined once,
//! next to its error; these impls hand it to the trait.

use h7_errors::{Code, Coded};

use crate::ConfigError;
use crate::isolation::IsolationError;

impl Coded for ConfigError {
    fn code(&self) -> Code {
        ConfigError::code(self)
    }

    fn next_step(&self) -> Option<String> {
        Some(ConfigError::next_step(self))
    }
}

impl Coded for IsolationError {
    fn code(&self) -> Code {
        IsolationError::code(self)
    }

    fn next_step(&self) -> Option<String> {
        Some(IsolationError::next_step(self))
    }
}
