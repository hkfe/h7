//! `h7 ls`: list sessions.

use std::process::ExitCode;

use h7_protocol::event::SessionState;
use h7_protocol::methods::{SessionListResult, method};

use super::connect;

pub fn run() -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(false).await?;
        let list: SessionListResult = client
            .request(method::SESSION_LIST, serde_json::json!({}))
            .await?;
        if list.sessions.is_empty() {
            println!("no sessions");
            return Ok(ExitCode::SUCCESS);
        }
        let rows: Vec<[String; 4]> = list
            .sessions
            .iter()
            .map(|s| {
                [
                    printable(&s.id),
                    printable(&s.backend),
                    state_name(s.state).to_string(),
                    printable(&s.cwd.display().to_string()),
                ]
            })
            .collect();
        print!("{}", table(["ID", "BACKEND", "STATE", "CWD"], &rows));
        Ok(ExitCode::SUCCESS)
    })
}

/// The name a session state is shown by.
pub(crate) fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Starting => "starting",
        SessionState::Running => "running",
        SessionState::Idle => "idle",
        SessionState::Exited => "exited",
    }
}

/// `text` with its control characters written as escapes (`\n`, `\u{1b}`).
/// These values come from the server and from directory names: printed as
/// they are, a newline would break the table and an escape sequence would be
/// carried out by the terminal. The same goes for the bidirectional
/// formatting characters, which reorder what follows them on screen, and the
/// Unicode line and paragraph separators.
fn printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || is_bidi_or_separator(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

/// The bidirectional formatting characters (marks, embeddings, overrides and
/// isolates) and U+2028/U+2029.
fn is_bidi_or_separator(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

/// Left-aligned columns separated by two spaces; the last column is not padded.
fn table(header: [&str; 4], rows: &[[String; 4]]) -> String {
    // In characters, which is what the padding below counts.
    let mut widths = header.map(|cell| cell.chars().count());
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let line = |cells: [&str; 4]| {
        let [a, b, c, d] = cells;
        format!(
            "{a:<w0$}  {b:<w1$}  {c:<w2$}  {d}\n",
            w0 = widths[0],
            w1 = widths[1],
            w2 = widths[2]
        )
    };
    let mut text = line(header);
    for [a, b, c, d] in rows {
        text.push_str(&line([a, b, c, d]));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A newline would break a row in two and an escape sequence would be
    /// obeyed by the terminal.
    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(
            printable("/tmp/a\nb\x1b[31m\tc\u{7f}\u{9b}"),
            "/tmp/a\\nb\\u{1b}[31m\\tc\\u{7f}\\u{9b}"
        );
        assert_eq!(
            printable("C:\\caf\u{e9} \u{65e5}"),
            "C:\\caf\u{e9} \u{65e5}"
        );
    }

    /// Bidirectional controls would reorder what follows them on screen (a
    /// path could show as another), and the Unicode line and paragraph
    /// separators break a line in some terminals.
    #[test]
    fn reordering_and_separating_characters_are_escaped() {
        assert_eq!(
            printable("/w/a\u{202e}gpj.exe\u{2066}b\u{200f}c\u{2028}d\u{2029}"),
            "/w/a\\u{202e}gpj.exe\\u{2066}b\\u{200f}c\\u{2028}d\\u{2029}"
        );
        // Text that is merely right-to-left is left alone.
        assert_eq!(
            printable("/w/\u{5e9}\u{5dc}\u{5d5}\u{5dd}"),
            "/w/\u{5e9}\u{5dc}\u{5d5}\u{5dd}"
        );
    }

    #[test]
    fn columns_align_by_characters_not_bytes() {
        let rows = [
            [
                "\u{e9}\u{e9}".to_string(),
                "b".into(),
                "idle".into(),
                "/x".into(),
            ],
            ["abc".to_string(), "b".into(), "idle".into(), "/y".into()],
        ];
        let text = table(["ID", "BACKEND", "STATE", "CWD"], &rows);
        assert_eq!(
            text,
            "ID   BACKEND  STATE  CWD\n\
             \u{e9}\u{e9}   b        idle   /x\n\
             abc  b        idle   /y\n"
        );
    }

    #[test]
    fn table_aligns_columns() {
        let rows = [
            ["abc".to_string(), "fake".into(), "idle".into(), "/x".into()],
            [
                "d".to_string(),
                "claude".into(),
                "running".into(),
                "/y z".into(),
            ],
        ];
        let text = table(["ID", "BACKEND", "STATE", "CWD"], &rows);
        assert_eq!(
            text,
            "ID   BACKEND  STATE    CWD\n\
             abc  fake     idle     /x\n\
             d    claude   running  /y z\n"
        );
    }
}
