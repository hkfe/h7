//! Errors into server.log and the trace, in the one rendered form.

use h7_errors::{H7Error, render_parts};

/// Records `error` as an error event: its rendered form (spec 10.2) as the
/// message and its code as a field, so traces can be searched by code.
///
/// The message and cause can carry a peer's text, so their line breaks are
/// escaped (`\n`, `\r`; a backslash stays, so Windows paths read as
/// written): one error never writes a line of its own making
/// into server.log. The next step is H7's own text and keeps its lines.
pub fn report(error: &H7Error) {
    tracing::error!(code = %error.code(), "{}", rendered_for_log(error));
}

/// [`H7Error::render`] with the line breaks in its head and cause escaped.
pub fn rendered_for_log(error: &H7Error) -> String {
    let head = one_line(&error.to_string());
    let cause = error.cause_text().map(|c| one_line(&c));
    render_parts(&head, cause.as_deref(), error.next_step())
}

fn one_line(text: &str) -> String {
    text.replace('\r', "\\r").replace('\n', "\\n")
}
