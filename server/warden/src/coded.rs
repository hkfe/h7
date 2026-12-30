//! The Warden errors as `h7_errors::Coded` (spec 10.2). Each code is
//! defined once, in its enum's `code()`; these impls hand it to the trait.

use h7_errors::{Code, Coded, INTERNAL, codes};

use crate::{JailError, Refusal, VaultError};

/// A code the enums return, or `h7/internal` if one were ever malformed
/// (the codes test makes that unreachable).
fn code_of(text: &'static str) -> Code {
    Code::parse(text).unwrap_or(INTERNAL)
}

macro_rules! coded {
    ($($ty:ty),*) => {$(
        impl Coded for $ty {
            fn code(&self) -> Code {
                code_of(<$ty>::code(self))
            }

            fn next_step(&self) -> Option<String> {
                Some(<$ty>::next_step(self).to_owned())
            }
        }
    )*};
}

coded!(Refusal, JailError, VaultError);

/// Every code `Refusal`, `JailError` and `VaultError` return, for the error
/// registry: `Refusal::CODES` (in its order), then the jail and vault codes.
/// `h7/path_outside_workspace` is shared by `Refusal::PathOutsideWorkspace`
/// and `JailError::Outside`, so it is listed once.
pub const CODES: &[&str] = &[
    codes::GRANT_MISSING.as_str(),
    codes::GRANT_INVALID.as_str(),
    codes::GRANT_UNTRUSTED.as_str(),
    codes::GRANT_EXPIRED.as_str(),
    codes::GRANT_UNKNOWN_REF.as_str(),
    codes::GRANT_SENDER_MISMATCH.as_str(),
    codes::GRANT_OWNER_MISMATCH.as_str(),
    codes::ISOLATION_UNAVAILABLE.as_str(),
    codes::TOOL_NOT_GRANTED.as_str(),
    codes::TOOL_PATHS_UNKNOWN.as_str(),
    codes::NO_WORKSPACE.as_str(),
    codes::WORKSPACE_UNKNOWN.as_str(),
    codes::PATH_OUTSIDE_WORKSPACE.as_str(),
    codes::READ_ONLY.as_str(),
    codes::BUDGET_TOKENS.as_str(),
    codes::BUDGET_WALL.as_str(),
    codes::BUDGET_CONCURRENCY.as_str(),
    codes::UNKNOWN_CAUSE.as_str(),
    codes::LINK_CONTROL.as_str(),
    codes::JAIL_ROOT.as_str(),
    codes::BAD_PATH.as_str(),
    codes::VAULT_BAD_NAME.as_str(),
    codes::VAULT_BAD_ENV_KEY.as_str(),
    codes::VAULT_MISSING.as_str(),
    codes::VAULT_IO.as_str(),
    codes::VAULT_PARSE.as_str(),
    codes::VAULT_TOO_OPEN.as_str(),
];
