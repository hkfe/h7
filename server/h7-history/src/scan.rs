//! New messages in Claude Code's stored chats, a batch at a time.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

use crate::chats::{jsonl_files, subdirs};
use crate::rfc3339_ms;
use crate::transcript::{blocks, parse_line, user_text};

/// One message, text block or tool name to index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanItem {
    /// Claude's session id, from the file name.
    pub chat_id: String,
    /// The folder the line was written in, if given.
    pub cwd: Option<String>,
    /// The line's `uuid`, shared by all its blocks.
    pub entry_id: Option<String>,
    /// When the line was written, in Unix milliseconds.
    pub at_ms: Option<u64>,
    /// Who spoke (`user` or `assistant`), or `tool` for a tool call.
    pub role: &'static str,
    /// The message text or the name of the tool called.
    pub text: String,
}

/// What changed since the last scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanBatch {
    /// Pass this back to [`scan()`] to pick up where it left off.
    pub cursor: String,
    /// Whether the scan has caught up with all complete lines. If the
    /// limit cuts a line short, the next scan checks for its newline.
    pub done: bool,
    /// Chats to clear before adding their items again from the start.
    pub reset: Vec<String>,
    /// Chats whose files have disappeared.
    pub gone: Vec<String>,
    /// New items in file and line order.
    pub items: Vec<ScanItem>,
}

/// Each file's length, last change in Unix milliseconds and byte offset
/// just past the last complete line read.
type Files = BTreeMap<String, [u64; 3]>;

/// Reads up to `max_bytes` of complete lines across all chats. The first
/// line is always read whole, even if it is longer. A missing or unreadable
/// cursor starts a new scan.
pub fn scan(claude_dir: &Path, cursor: Option<&str>, max_bytes: u64) -> io::Result<ScanBatch> {
    let mut old = cursor.and_then(read_cursor).unwrap_or_default();
    let mut paths = Vec::new();
    for project in subdirs(&claude_dir.join("projects")) {
        paths.extend(jsonl_files(&project));
    }
    paths.sort_unstable();

    let mut files = Files::new();
    let mut reset = Vec::new();
    let mut items = Vec::new();
    let mut done = true;
    let mut budget = Budget {
        left: max_bytes,
        first: true,
    };
    for path in paths {
        let Some(id) = chat_id(&path) else {
            continue;
        };
        let key = path.to_string_lossy().into_owned();
        let metadata = fs::metadata(&path)?;
        let len = metadata.len();
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut offset = match old.remove(&key) {
            Some([was, when, _]) if len < was || modified < when => {
                reset.push(id.clone());
                0
            }
            Some([_, _, offset]) => offset,
            None => 0,
        };
        // Keep listing files after the budget runs out so only missing
        // chats are left in the old cursor.
        if done && offset < len {
            done = budget.read(&path, &mut offset, len, |line| {
                add_items(&id, line, &mut items);
            })?;
        }
        files.insert(key, [len, modified, offset]);
    }
    let gone = old.keys().filter_map(|p| chat_id(Path::new(p))).collect();
    Ok(ScanBatch {
        cursor: json!({"v": 1, "files": files}).to_string(),
        done,
        reset,
        gone,
        items,
    })
}

fn chat_id(path: &Path) -> Option<String> {
    Some(path.file_stem()?.to_string_lossy().into_owned())
}

fn read_cursor(cursor: &str) -> Option<Files> {
    let mut value: Value = serde_json::from_str(cursor).ok()?;
    if value["v"] != 1 {
        return None;
    }
    let files: Files = serde_json::from_value(value.get_mut("files")?.take()).ok()?;
    files
        .values()
        .all(|[len, _, offset]| offset <= len)
        .then_some(files)
}

/// How much we can still read across all chats.
struct Budget {
    left: u64,
    /// No complete line has been read yet, even one we would skip.
    first: bool,
}

impl Budget {
    /// Reads complete lines up to the length we saw when listing the file.
    /// Returns whether we reached the end, including an unfinished line.
    fn read(
        &mut self,
        path: &Path,
        offset: &mut u64,
        len: u64,
        mut each: impl FnMut(&str),
    ) -> io::Result<bool> {
        if self.left == 0 && !self.first {
            return Ok(false);
        }
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(*offset))?;
        let mut reader = BufReader::new(file.take(self.left.min(len - *offset)));
        let mut line = Vec::new();
        while *offset < len {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)? as u64;
            self.left -= n;
            if self.first && self.left == 0 && !line.ends_with(b"\n") {
                // Finish one long line so even a tiny budget makes progress.
                reader.get_mut().set_limit(len - *offset - n);
                reader.read_until(b'\n', &mut line)?;
            }
            let bytes = line.len() as u64;
            if !line.ends_with(b"\n") {
                // At EOF Claude is still writing this line. Otherwise the
                // budget cut it short. In either case retry from its start.
                return Ok(*offset + bytes == len);
            }
            self.first = false;
            if let Ok(text) = std::str::from_utf8(&line) {
                each(if *offset == 0 {
                    text.trim_start_matches('\u{feff}')
                } else {
                    text
                });
            }
            *offset += bytes;
            if self.left == 0 {
                break;
            }
        }
        Ok(*offset == len)
    }
}

fn add_items(chat_id: &str, line: &str, items: &mut Vec<ScanItem>) {
    let Some(value) = parse_line(line) else {
        return;
    };
    if value["isSidechain"] == true {
        return;
    }
    let at_ms = value["timestamp"].as_str().and_then(rfc3339_ms);
    let mut add = |role, text| {
        items.push(ScanItem {
            chat_id: chat_id.to_owned(),
            cwd: value["cwd"].as_str().map(str::to_owned),
            entry_id: value["uuid"].as_str().map(str::to_owned),
            at_ms,
            role,
            text,
        });
    };
    if let Some(text) = user_text(&value) {
        add("user", text);
    } else if value["type"] == "assistant" {
        for block in blocks(&value) {
            let (role, text) = match block["type"].as_str() {
                Some("text") => ("assistant", &block["text"]),
                Some("tool_use") => ("tool", &block["name"]),
                _ => continue,
            };
            if let Some(text) = text.as_str() {
                add(role, text.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::time::Duration;

    fn chat(dir: &Path, project: &str, id: &str, lines: &str) -> PathBuf {
        let project = dir.join("projects").join(project);
        fs::create_dir_all(&project).unwrap();
        let path = project.join(format!("{id}.jsonl"));
        fs::write(&path, lines).unwrap();
        path
    }

    fn user(text: &str) -> String {
        let line = json!({"type": "user", "message": {"content": text}});
        format!("{line}\n")
    }

    fn append(path: &Path, text: &str) {
        File::options()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }

    #[test]
    fn a_missing_projects_folder_has_no_chats() {
        let dir = tempfile::tempdir().unwrap();
        let batch = scan(dir.path(), None, u64::MAX).unwrap();
        assert!(batch.done);
        assert!(batch.items.is_empty());
        assert!(batch.gone.is_empty());
        assert!(batch.reset.is_empty());
    }

    #[test]
    fn a_cursor_picks_up_only_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("first"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        assert_eq!(first.items[0].text, "first");
        let same = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert!(same.done);
        assert!(same.items.is_empty());
        assert_eq!(same.cursor, first.cursor);

        append(&path, &user("second"));
        let next = scan(dir.path(), Some(&same.cursor), u64::MAX).unwrap();
        assert!(next.done);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].text, "second");
        assert!(next.reset.is_empty());
    }

    #[test]
    fn a_last_line_waits_for_its_newline_even_when_the_json_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let one = user("one");
        let two = user("two");
        let path = chat(dir.path(), "a", "demo", &format!("{one}{}", two.trim_end()));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        assert!(first.done);
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].text, "one");
        let cursor: Value = serde_json::from_str(&first.cursor).unwrap();
        assert_eq!(cursor["v"], 1);
        assert_eq!(cursor["files"][path.to_str().unwrap()][2], one.len() as u64);

        append(&path, "\n");
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert!(next.done);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].text, "two");
    }

    #[test]
    fn a_shorter_file_is_read_again_from_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("a longer message"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        fs::write(path, user("short")).unwrap();
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert_eq!(next.reset, ["demo"]);
        assert_eq!(next.items[0].text, "short");
    }

    #[test]
    fn an_older_file_of_the_same_length_also_resets_the_chat() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, user("two")).unwrap();
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(modified - Duration::from_secs(60))
            .unwrap();
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert_eq!(next.reset, ["demo"]);
        assert_eq!(next.items[0].text, "two");
    }

    #[test]
    fn a_deleted_chat_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        fs::remove_file(path).unwrap();
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert_eq!(next.gone, ["demo"]);
        let last = scan(dir.path(), Some(&next.cursor), u64::MAX).unwrap();
        assert!(last.gone.is_empty());
    }

    #[test]
    fn the_byte_limit_is_shared_across_files_in_path_order() {
        let dir = tempfile::tempdir().unwrap();
        let one = user("a long first line");
        let two = user("two");
        let limit = (one.len() + two.len() - 1) as u64;
        chat(
            dir.path(),
            "b",
            "second",
            &format!("{two}{}", user("three")),
        );
        chat(dir.path(), "a", "first", &one);
        let all = scan(dir.path(), None, u64::MAX).unwrap();
        let first = scan(dir.path(), None, limit).unwrap();
        assert!(!first.done);
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].chat_id, "first");
        let next = scan(dir.path(), Some(&first.cursor), limit).unwrap();
        assert!(next.done);
        assert_eq!(next.items.len(), 2);
        assert_eq!([first.items, next.items].concat(), all.items);
        assert_eq!(next.cursor, all.cursor);
    }

    #[test]
    fn a_full_batch_still_notices_a_later_chat_that_shrank() {
        let dir = tempfile::tempdir().unwrap();
        let a = chat(dir.path(), "a", "first", &user("one"));
        let b = chat(dir.path(), "b", "second", &user("long message"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let line = user("東京");
        append(&a, &line);
        fs::write(b, user("short")).unwrap();
        let next = scan(dir.path(), Some(&first.cursor), line.len() as u64).unwrap();
        assert!(!next.done);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].text, "東京");
        assert_eq!(next.reset, ["second"]);
        assert!(next.gone.is_empty());

        let last = scan(dir.path(), Some(&next.cursor), u64::MAX).unwrap();
        assert!(last.done);
        assert!(last.reset.is_empty());
        assert_eq!(last.items.len(), 1);
        assert_eq!(last.items[0].text, "short");
    }

    #[test]
    fn even_a_tiny_budget_advances_past_a_whole_malformed_line() {
        let dir = tempfile::tempdir().unwrap();
        chat(
            dir.path(),
            "a",
            "demo",
            &format!("bad json\n{}", user("ok")),
        );
        let first = scan(dir.path(), None, 1).unwrap();
        assert!(first.items.is_empty());
        assert!(!first.done);
        let next = scan(dir.path(), Some(&first.cursor), 1).unwrap();
        assert!(next.done);
        assert_eq!(next.items[0].text, "ok");
    }

    #[test]
    fn a_bad_cursor_or_another_version_starts_over_without_resets() {
        let dir = tempfile::tempdir().unwrap();
        chat(dir.path(), "a", "demo", &user("hello"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        assert!(first.reset.is_empty());
        let mut cursor: Value = serde_json::from_str(&first.cursor).unwrap();
        cursor["v"] = json!(2);
        for bad in [
            "{",
            &cursor.to_string(),
            r#"{"v":1,"files":{"bad":[1,2,3]}}"#,
        ] {
            assert_eq!(scan(dir.path(), Some(bad), u64::MAX).unwrap(), first);
        }
    }

    #[test]
    fn only_assistant_text_and_tool_names_are_kept_from_a_tool_call() {
        let dir = tempfile::tempdir().unwrap();
        let assistant = json!({
            "type": "assistant", "uuid": "turn",
            "message": {"content": [
                {"type": "thinking", "thinking": "private"},
                {"type": "text", "text": "Looking"},
                {"type": "tool_use", "name": "Read", "input": {"file": "a"}},
                {"type": "tool_use", "name": "Bash"}
            ]}
        });
        let result = |text: &str| {
            json!({
                "type": "user",
                "message": {"content": [{"type": "tool_result", "content": text}]}
            })
        };
        let lines = format!(
            "{assistant}\n{}\n{}\n",
            result("ok"),
            result(&"x".repeat(2049))
        );
        chat(dir.path(), "a", "demo", &lines);
        let batch = scan(dir.path(), None, u64::MAX).unwrap();
        let entries: Vec<_> = batch
            .items
            .iter()
            .map(|item| (item.role, item.text.as_str()))
            .collect();
        assert_eq!(
            entries,
            [("assistant", "Looking"), ("tool", "Read"), ("tool", "Bash")]
        );
        for item in batch.items {
            assert_eq!(item.entry_id.as_deref(), Some("turn"));
            assert_eq!(item.cwd, None);
            assert_eq!(item.at_ms, None);
        }
    }

    #[test]
    fn a_bom_and_crlf_leave_the_text_and_line_details_intact() {
        let dir = tempfile::tempdir().unwrap();
        let line = json!({
            "type": "user", "cwd": "/work", "uuid": "entry",
            "timestamp": "1970-01-01T00:00:01.234Z",
            "message": {"content": "café 東京 🌙"}
        });
        chat(dir.path(), "a", "demo", &format!("\u{feff}{line}\r\n"));
        let batch = scan(dir.path(), None, u64::MAX).unwrap();
        assert_eq!(
            batch.items,
            [ScanItem {
                chat_id: "demo".into(),
                cwd: Some("/work".into()),
                entry_id: Some("entry".into()),
                at_ms: Some(1234),
                role: "user",
                text: "café 東京 🌙".into(),
            }]
        );
    }
}
