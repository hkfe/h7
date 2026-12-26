//! The Warden errors as `h7_errors::Coded` (spec 10.2). Each code is
//! defined once, in its enum's `code()`; these impls hand it to the trait.

use h7_errors::{Code, Coded};

use crate::{JailError, Refusal, VaultError};

const INTERNAL: Code = Code::new("h7/internal");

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
    "h7/grant_missing",
    "h7/grant_invalid",
    "h7/grant_untrusted",
    "h7/grant_expired",
    "h7/grant_unknown_ref",
    "h7/grant_sender_mismatch",
    "h7/grant_owner_mismatch",
    "h7/isolation_unavailable",
    "h7/tool_not_granted",
    "h7/tool_paths_unknown",
    "h7/no_workspace",
    "h7/workspace_unknown",
    "h7/path_outside_workspace",
    "h7/read_only",
    "h7/budget_tokens",
    "h7/budget_wall",
    "h7/budget_concurrency",
    "h7/unknown_cause",
    "h7/link_control",
    "h7/jail_root",
    "h7/jail_bad_path",
    "h7/vault_bad_name",
    "h7/vault_bad_env_key",
    "h7/vault_missing",
    "h7/vault_io",
    "h7/vault_parse",
    "h7/vault_too_open",
];
