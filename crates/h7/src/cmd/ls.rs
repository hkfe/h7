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
                    s.id.clone(),
                    s.backend.clone(),
                    state_name(s.state).to_string(),
                    s.cwd.display().to_string(),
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

/// Left-aligned columns separated by two spaces; the last column is not padded.
fn table(header: [&str; 4], rows: &[[String; 4]]) -> String {
    let mut widths = header.map(str::len);
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.len());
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
