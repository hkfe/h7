//! The identity errors as `h7_errors::Coded` (spec 10.2). Each code is
//! defined once, in its enum's `code()`; these impls hand it to the trait.

use h7_errors::{Code, Coded, INTERNAL, codes};

use crate::{GrantError, IdentityError, LimitsError};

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
    codes::BAD_TOOL_NAME.as_str(),
    codes::BAD_WORKSPACE_HANDLE.as_str(),
    codes::BAD_WORKSPACE_SUBDIR.as_str(),
    codes::GRANT_BAD_OWNER.as_str(),
    codes::GRANT_EXPIRED.as_str(),
    codes::GRANT_INVALID.as_str(),
    codes::GRANT_NO_OWNER.as_str(),
    codes::GRANT_OWNER_CHANGED.as_str(),
    codes::GRANT_OWNER_MISMATCH.as_str(),
    codes::GRANT_TOO_LARGE.as_str(),
    codes::GRANT_UNKNOWN_VERSION.as_str(),
    codes::GRANT_UNTRUSTED.as_str(),
    codes::GRANT_VALUE_TOO_LARGE.as_str(),
    codes::GRANT_WIDENS.as_str(),
    codes::IDENTITY_BAD_KEY.as_str(),
    codes::IDENTITY_BAD_KEYRING.as_str(),
    codes::IDENTITY_BAD_NAME.as_str(),
    codes::IDENTITY_BAD_PUBLIC_KEY.as_str(),
    codes::IDENTITY_BAD_SIGNATURE.as_str(),
    codes::IDENTITY_ENCODE.as_str(),
    codes::IDENTITY_IO.as_str(),
    codes::IDENTITY_KEY_KIND_CHANGED.as_str(),
    codes::IDENTITY_PETNAME_TAKEN.as_str(),
    codes::IDENTITY_RNG.as_str(),
];
