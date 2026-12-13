//! `h7 ls`: list sessions.

use std::process::ExitCode;

use std::path::Path;

use h7_protocol::event::SessionState;
use h7_protocol::methods::{SessionInfo, SessionListResult, method};
use h7_protocol::paths;

use super::connect;
use crate::render::printable;

/// With `all`, the sessions closed for good are listed too, from their
/// snapshots in the sessions folder (state `closed`).
pub fn run(all: bool) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(false).await?;
        let list: SessionListResult = client
            .request(method::SESSION_LIST, serde_json::json!({}))
            .await?;
        let mut rows: Vec<[String; 4]> = list
            .sessions
            .iter()
            .map(|s| {
                [
                    printable(&s.id),
                    printable(&s.backend),
                    shown_state(s).to_string(),
                    printable(&s.cwd.display().to_string()),
                ]
            })
            .collect();
        if all {
            rows.extend(closed_on_disk(&paths::sessions_dir(), &list.sessions));
        }
        if rows.is_empty() {
            println!("no sessions");
            return Ok(ExitCode::SUCCESS);
        }
        print!("{}", table(["ID", "BACKEND", "STATE", "CWD"], &rows));
        Ok(ExitCode::SUCCESS)
    })
}

/// What `h7 ls` shows in the state column: `suspended` for a session whose
/// backend comes back on its next message.
fn shown_state(session: &SessionInfo) -> &'static str {
    if session.suspended {
        "suspended"
    } else {
        state_name(session.state)
    }
}

/// Rows for the sessions in `dir` that `listed` does not hold: those closed
/// (or ended) for good, oldest first.
fn closed_on_disk(dir: &Path, listed: &[SessionInfo]) -> Vec<[String; 4]> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, [String; 4])> = entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".snapshot.json"))
        })
        .filter_map(|e| std::fs::read(e.path()).ok())
        .filter_map(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .filter_map(|snap| {
            let id = snap["id"].as_str()?.to_owned();
            if listed.iter().any(|s| s.id == id) {
                return None;
            }
            Some((
                snap["created_at_ms"].as_u64().unwrap_or(0),
                [
                    printable(&id),
                    printable(snap["backend"].as_str().unwrap_or("?")),
                    "closed".to_string(),
                    printable(snap["cwd"].as_str().unwrap_or("")),
                ],
            ))
        })
        .collect();
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, row)| row).collect()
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
    fn closed_sessions_are_read_from_their_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let snap = |id: &str, at: u64| {
            serde_json::json!({"format": 1, "id": id, "backend": "fake", "cwd": "/w",
                "created_at_ms": at, "closed": true})
            .to_string()
        };
        std::fs::write(dir.path().join("b.snapshot.json"), snap("b", 2)).unwrap();
        std::fs::write(dir.path().join("a.snapshot.json"), snap("a", 1)).unwrap();
        std::fs::write(dir.path().join("live.snapshot.json"), snap("live", 0)).unwrap();
        std::fs::write(dir.path().join("a.jsonl"), "").unwrap();
        let live = SessionInfo {
            id: "live".into(),
            backend: "fake".into(),
            cwd: "/w".into(),
            state: SessionState::Idle,
            created_at_ms: 0,
            last_seq: 0,
            queued: 0,
            pending_approvals: 0,
            model: None,
            mode: None,
            labels: Default::default(),
            suspended: true,
            resumable: true,
            creator: Default::default(),
            mode_origin: Default::default(),
        };
        assert_eq!(shown_state(&live), "suspended");
        let rows = closed_on_disk(dir.path(), &[live]);
        let ids: Vec<_> = rows.iter().map(|r| r[0].as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        assert_eq!(rows[0][2], "closed");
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
