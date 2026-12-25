//! Errors into server.log and the trace, in the one rendered form.

use h7_errors::H7Error;

/// Records `error` as an error event: its rendered form (spec 10.2) as the
/// message and its code as a field, so traces can be searched by code.
pub fn report(error: &H7Error) {
    tracing::error!(code = %error.code(), "{}", error.render());
}
