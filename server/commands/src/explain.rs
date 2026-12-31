//! `/explain <code>`: what an error code means and what to do about it
//! (error codes spec 12), as a `reply`, so every client has it. It asks
//! the `problems` service with the caller's grant, so a loaded plugin's
//! codes are known too, and shows the same text as `h7 explain`, whose
//! form [`render`] also writes.

use h7_errors::{Fixer, Retry};
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::problems::{CodeInfo, ExplainReply, ExplainRequest};
use h7_services_api::problem::{
    class_from_wire, fixer_from_wire, retry_from_wire, severity_from_wire,
};
use prost::Message;

use crate::service::Caller;

pub const USAGE: &str = "/explain <code>";

/// Reads `/explain`'s words: one code.
// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
pub fn parse_words(words: &[&str]) -> Result<String, &'static str> {
    match words {
        [code] => Ok((*code).to_string()),
        _ => Err(USAGE),
    }
}

/// Asks `problems.explain` for `code` and renders the answer. A code
/// nobody knows comes back as the service's `h7/problems_unknown_code`.
pub async fn run<C: Caller + ?Sized>(code: &str, caller: &C) -> Result<String, CommandsError> {
    let code = asked(code);
    let args = ExplainRequest { code: code.clone() };
    let bytes = caller
        .call("problems", "explain", args.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let failed = || CommandsError::CommandFailed {
        what: "problems.explain".to_string(),
    };
    let reply = ExplainReply::decode(bytes.as_slice()).map_err(|_| failed())?;
    let info = reply.info.ok_or_else(failed)?;
    Ok(render(&code, &info))
}

/// The code as asked, with `h7/` added to a bare name.
pub fn asked(code: &str) -> String {
    let code = code.trim();
    if code.contains('/') {
        code.to_string()
    } else {
        format!("h7/{code}")
    }
}

/// Where a part's text starts: two spaces, the label, then padding.
const LABEL: usize = 10;
/// The widest line, so the output reads in an 80-column terminal.
const WIDTH: usize = 80;

/// The text form (error codes spec 12), for `asked`:
///
/// ```text
/// h7/limited was renamed to h7/backend_limited in 0.6.0.
///
/// h7/backend_limited: The backend's plan limit is hit
///   class:  limit · error · you can fix it · try again later
///   next:   wait until the limit resets, then try again
///   doc:    The backend's last usage report said its plan limit is hit,
///           so a helper call was refused before any CLI ran.
///   since:  0.6.0
/// ```
pub fn render(asked: &str, info: &CodeInfo) -> String {
    if let Some(release) = &info.retired {
        let mut out = format!("{} was retired in {release}.", info.code);
        part(&mut out, "next", &info.next);
        part(&mut out, "doc", &info.doc);
        return out;
    }
    let mut out = String::new();
    if let Some(new) = &info.renamed_to {
        let since = h7_errors::renamed(asked).map_or(info.since.as_str(), |r| r.since);
        out.push_str(&format!("{asked} was renamed to {new} in {since}.\n\n"));
    }
    out.push_str(&format!("{}: {}", info.code, info.title));
    part(&mut out, "class", &badges(info));
    part(&mut out, "text", &info.message);
    part(&mut out, "next", &info.next);
    if info.fix != info.next {
        part(&mut out, "fix", &info.fix);
    }
    if info.doc != info.title {
        part(&mut out, "doc", &info.doc);
    }
    part(&mut out, "fields", &info.fields.join(", "));
    part(&mut out, "was", &info.replaces.join(", "));
    let since = match &info.deprecated {
        Some(gone) if info.since.is_empty() => format!("removed in {gone}"),
        Some(gone) => format!("{}; removed in {gone}", info.since),
        None => info.since.clone(),
    };
    part(&mut out, "since", &since);
    out
}

/// The class line: class, severity, who fixes it, and whether to retry.
fn badges(info: &CodeInfo) -> String {
    let fixer = match fixer_from_wire(info.fixer) {
        Some(Fixer::Person) => "you can fix it",
        Some(Fixer::Author) => "its plugin's author fixes it",
        Some(Fixer::H7) => "a bug in H7: h7 bug reports it",
        Some(Fixer::Nobody) | None => "it heals itself",
    };
    let retry = match retry_from_wire(info.retry) {
        Some(Retry::Yes) => "try again later",
        Some(Retry::Auto) => "H7 retries it",
        Some(Retry::No) | None => "trying again fails the same way",
    };
    let class = class_from_wire(info.class).map_or("", |c| c.as_str());
    let severity = severity_from_wire(info.severity).map_or("", |s| s.as_str());
    format!("{class} · {severity} · {fixer} · {retry}")
}

/// Adds `  label:  text` to `out`, the text wrapped under itself. Blank
/// text adds nothing, and no line ends in whitespace.
pub fn part(out: &mut String, label: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let head = format!("  {label}:");
    let mut first = true;
    for line in wrap(text, WIDTH - LABEL) {
        out.push('\n');
        if first {
            out.push_str(format!("{head:LABEL$}{line}").trim_end());
            first = false;
        } else {
            out.push_str(format!("{:LABEL$}{line}", "").trim_end());
        }
    }
}

/// `text` in lines of at most `width` characters, broken between words;
/// a longer word has a line of its own. Its own line breaks are kept.
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let fits = line.chars().count() + 1 + word.chars().count() <= width;
            if !line.is_empty() && !fits {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_between_words() {
        assert_eq!(wrap("aa bb cc", 5), vec!["aa bb", "cc"]);
        assert_eq!(wrap("one\ntwo", 80), vec!["one", "two"]);
    }

    #[test]
    fn a_blank_line_in_a_text_has_no_trailing_spaces() {
        assert_eq!(wrap("a\n\nb", 80), vec!["a", "", "b"]);
        let mut out = String::new();
        part(&mut out, "help", "a\n\nb");
        assert_eq!(out.lines().count(), 4, "{out:?}");
        assert!(out.lines().all(|l| l == l.trim_end()), "{out:?}");
        assert!(out.lines().nth(2) == Some(""), "{out:?}");
    }

    #[test]
    fn a_bare_name_is_an_h7_code() {
        assert_eq!(asked("busy"), "h7/busy");
        assert_eq!(asked(" git/no_repo "), "git/no_repo");
    }
}
