//! What the fake agents keep in the chat's folder, besides their logs.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};

/// Counts one more in `file`: 1 the first time in this folder, then 2, 3
/// and so on, over every process that runs here.
///
/// The file has one line for each, appended in one write: two processes at
/// the same moment never get the same number.
pub fn next_number(file: &str) -> io::Result<usize> {
    let pid = std::process::id().to_string();
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)?
        .write_all(format!("{pid}\n").as_bytes())?;
    // The last line with this pid is the one just written.
    let lines = fs::read_to_string(file)?;
    let mine = lines.lines().enumerate().filter(|(_, line)| *line == pid);
    mine.last()
        .map(|(at, _)| at + 1)
        .ok_or_else(|| io::Error::other(format!("{file} was changed")))
}

/// Adds `line` to a log in one write: two processes that run in the folder
/// at the same moment (a chat's, and a one-off call for its title) never
/// write into each other's lines.
pub fn log_line(log: &mut fs::File, line: &str) -> io::Result<()> {
    log.write_all(format!("{line}\n").as_bytes())
}

/// The id of the `n`th new chat: `base` for the first, then `base-2`.
pub fn numbered(base: &str, n: usize) -> String {
    match n {
        1 => base.into(),
        _ => format!("{base}-{n}"),
    }
}

/// Replaces `file` in one step, so that nobody reads half of it.
pub fn replace(file: &str, text: &str) -> io::Result<()> {
    let new = format!("{file}.{}", std::process::id());
    fs::write(&new, text)?;
    fs::rename(&new, file)
}
