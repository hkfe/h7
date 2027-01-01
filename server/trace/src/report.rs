//! Errors into server.log and the trace, in the one rendered form.

use std::sync::{Mutex, PoisonError};

use h7_errors::once::{OnceBook, OnceKey, Seen};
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

/// [`report`], loud once (error codes spec 11.2): the first error with
/// `key` in full, then one summary line with its count every 5 minutes
/// while the count grows; other repeats only count. `book` is the
/// caller's, and its clock is `now_ms`.
pub fn report_once(
    book: &Mutex<OnceBook<()>>,
    error: &H7Error,
    key: &OnceKey,
    now_ms: u64,
) -> Seen {
    let seen = (book.lock().unwrap_or_else(PoisonError::into_inner)).record(key, now_ms, || ());
    match seen {
        Seen::First => report(error),
        Seen::Summary(count) => tracing::warn!(
            code = key.code(),
            count,
            "{}: again, {count} times since the first",
            key.code()
        ),
        Seen::Counted => {}
    }
    seen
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
