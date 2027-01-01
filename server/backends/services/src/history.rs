//! Claude Code's stored chats for the history service.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_backend_claude::history::{self as claude, ChatSummary, Entry};
use h7_services_api::pb::history as h;
use h7_svc_history::{HistorySource, SourceError};

/// Claude Code's chats, read from its folder. Read only.
pub struct ClaudeHistory {
    dir: PathBuf,
}

impl ClaudeHistory {
    /// `claude_dir` is Claude Code's folder (`~/.claude`, or `CLAUDE_CONFIG_DIR`).
    pub fn new(claude_dir: PathBuf) -> ClaudeHistory {
        ClaudeHistory { dir: claude_dir }
    }
}

/// Unix ms, saturating: before 1970 is 0.
fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn chat(c: ChatSummary) -> h::HistoryChat {
    h::HistoryChat {
        id: c.id,
        backend: "claude".into(),
        title: c.title,
        cwd: c.cwd.map(|p| p.to_string_lossy().into_owned()),
        modified_ms: ms(c.modified),
        here: c.here,
    }
}

/// The most bytes of text one entry carries. A `history.read` reply is one
/// wire frame (16 MiB) and may hold thousands of entries, so tool inputs
/// and outputs (a whole file for `Read` or `Write`) are cut, as in 0.5.
pub const TEXT_MAX: usize = 4096;

/// `text` cut to at most `max` bytes, on a char boundary.
fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// A stored entry as the history service shows it. Text is cut to
/// [`TEXT_MAX`] bytes.
pub fn entry(e: &Entry) -> h::HistoryEntry {
    let plain = |kind: &str, text: String| h::HistoryEntry {
        kind: kind.into(),
        text: cut(&text, TEXT_MAX),
        tool: None,
        is_error: false,
    };
    match e {
        Entry::User(text) => plain("user", text.clone()),
        Entry::Text(text) => plain("text", text.clone()),
        Entry::ToolCall { name, input, .. } => h::HistoryEntry {
            kind: "tool_call".into(),
            text: cut(&input.to_string(), TEXT_MAX),
            tool: Some(name.clone()),
            is_error: false,
        },
        Entry::ToolResult {
            output, is_error, ..
        } => h::HistoryEntry {
            kind: "tool_result".into(),
            text: cut(output, TEXT_MAX),
            tool: None,
            is_error: *is_error,
        },
        Entry::Compacted => plain("compacted", String::new()),
        Entry::TaskEnded {
            status, summary, ..
        } => plain("task_ended", format!("{status}: {summary}")),
    }
}

/// `path` without a Windows verbatim prefix: `\\?\C:\x` -> `C:\x`,
/// `\\?\UNC\srv\share\x` -> `\\srv\share\x`. The history service gets
/// folders the Warden canonicalized (verbatim on Windows), while Claude
/// Code keys its project folders on the plain path. Any other path is
/// unchanged.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

impl HistorySource for ClaudeHistory {
    fn backend(&self) -> &str {
        "claude"
    }

    fn list(&self, cwd: Option<&Path>) -> Result<Vec<h::HistoryChat>, SourceError> {
        let chats = match cwd {
            Some(cwd) => claude::list_chats(&self.dir, &plain(cwd)),
            // No folder asked: nothing is "here" (the empty key matches no
            // project folder; the override makes it explicit).
            None => claude::list_chats(&self.dir, Path::new(""))
                .into_iter()
                .map(|mut c| {
                    c.here = false;
                    c
                })
                .collect(),
        };
        Ok(chats.into_iter().map(chat).collect())
    }

    fn read(
        &self,
        id: &str,
        limit: Option<u32>,
    ) -> Result<Option<Vec<h::HistoryEntry>>, SourceError> {
        let Some(found) = claude::find_chat(&self.dir, id) else {
            return Ok(None);
        };
        let entries =
            claude::load_transcript(&found.path).map_err(|e| SourceError::from(e.to_string()))?;
        let from = limit.map_or(0, |l| {
            entries
                .len()
                .saturating_sub(usize::try_from(l).unwrap_or(usize::MAX))
        });
        Ok(Some(entries[from..].iter().map(entry).collect()))
    }

    fn scan(&self, cursor: Option<&str>, max_bytes: u64) -> Result<h::ScanReply, SourceError> {
        let batch = claude::scan(&self.dir, cursor, max_bytes)
            .map_err(|e| SourceError::from(e.to_string()))?;
        Ok(h::ScanReply {
            cursor: batch.cursor,
            done: batch.done,
            restarted: batch.restarted,
            reset: batch.reset,
            gone: batch.gone,
            items: batch
                .items
                .into_iter()
                .map(|i| h::ScanItem {
                    chat_id: i.chat_id,
                    cwd: i.cwd,
                    entry_id: i.entry_id,
                    at_ms: i.at_ms,
                    role: i.role.to_owned(),
                    text: i.text,
                })
                .collect(),
        })
    }

    fn usage(&self, since_ms: Option<u64>) -> Result<Vec<h::UsageRow>, SourceError> {
        let rows =
            claude::usage(&self.dir, since_ms).map_err(|e| SourceError::from(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|r| h::UsageRow {
                day: r.day,
                model: r.model,
                input_tokens: r.input_tokens,
                output_tokens: r.output_tokens,
                cache_creation_tokens: r.cache_creation_tokens,
                cache_read_tokens: r.cache_read_tokens,
                messages: r.messages,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{cut, ms, plain};

    #[test]
    fn cuts_stop_on_a_char_boundary() {
        assert_eq!(cut("abc", 3), "abc");
        assert_eq!(cut("abcd", 3), "abc");
        // `é` is 2 bytes at 1..3: a cut at 2 falls inside it.
        assert_eq!(cut("aé", 2), "a");
        assert_eq!(cut("", 0), "");
    }

    #[test]
    fn verbatim_prefixes_are_dropped() {
        assert_eq!(
            plain(Path::new(r"\\?\C:\work\x")),
            PathBuf::from(r"C:\work\x")
        );
        assert_eq!(
            plain(Path::new(r"\\?\UNC\srv\share\x")),
            PathBuf::from(r"\\srv\share\x")
        );
        assert_eq!(plain(Path::new("/home/me")), PathBuf::from("/home/me"));
        assert_eq!(plain(Path::new(r"C:\work")), PathBuf::from(r"C:\work"));
        // A verbatim path that is not a drive or UNC path stays as it is.
        assert_eq!(
            plain(Path::new(r"\\?\Volume{x}\a")),
            PathBuf::from(r"\\?\Volume{x}\a")
        );
    }

    #[test]
    fn times_saturate() {
        use std::time::{Duration, UNIX_EPOCH};
        assert_eq!(ms(UNIX_EPOCH), 0);
        assert_eq!(ms(UNIX_EPOCH + Duration::from_millis(1500)), 1500);
        if let Some(before) = UNIX_EPOCH.checked_sub(Duration::from_secs(1)) {
            assert_eq!(ms(before), 0);
        }
    }
}
