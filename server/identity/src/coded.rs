//! The identity errors as `h7_errors::Coded` (spec 10.2). Each code is
//! defined once, in its enum's `code()`; these impls hand it to the trait.

use h7_errors::{Code, Coded};

use crate::{GrantError, IdentityError, LimitsError};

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

coded!(IdentityError, LimitsError, GrantError);

/// Every code `IdentityError`, `LimitsError` and `GrantError` return, for
/// the error registry.
pub const CODES: &[&str] = &[
    "h7/bad_tool_name",
    "h7/bad_workspace_handle",
    "h7/bad_workspace_subdir",
    "h7/grant_bad_owner",
    "h7/grant_expired",
    "h7/grant_invalid",
    "h7/grant_no_owner",
    "h7/grant_owner_changed",
    "h7/grant_owner_mismatch",
    "h7/grant_too_large",
    "h7/grant_unknown_version",
    "h7/grant_untrusted",
    "h7/grant_value_too_large",
    "h7/grant_widens",
    "h7/identity_bad_key",
    "h7/identity_bad_keyring",
    "h7/identity_bad_name",
    "h7/identity_bad_public_key",
    "h7/identity_bad_signature",
    "h7/identity_encode",
    "h7/identity_io",
    "h7/identity_key_kind_changed",
    "h7/identity_petname_taken",
    "h7/identity_rng",
];
