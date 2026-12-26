//! New messages in Claude Code's stored chats, a batch at a time.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::{Value, json};

use crate::history::rfc3339_ms;
use crate::history::transcript::{blocks, parse_line, user_text};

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
    /// The supplied cursor was unreadable. Clear the index before adding items.
    pub restarted: bool,
    /// Chats to clear before adding their items again from the start.
    pub reset: Vec<String>,
    /// Chats whose last file has disappeared.
    pub gone: Vec<String>,
    /// New items in scan order, in line order within each file.
    pub items: Vec<ScanItem>,
}

const VERSION: u64 = 2;
const WINDOW: usize = 64;

// Length, mtime in nanoseconds, offset, (byte count, hash), unfinished line at EOF.
type Checkpoint = (u64, u64, u64, (usize, u64), bool);
type Files = BTreeMap<PathBuf, Checkpoint>;

/// Reads up to `max_bytes` of complete lines across all chats. The first
/// line is always read whole, even if it is longer. Scans resume in path
/// order and wrap around. Paths that aren't UTF-8 are skipped.
///
/// Files with the same chat id are all read. Replacing, adding or removing
/// a copy resets the id once and replays all remaining copies.
pub fn scan(claude_dir: &Path, cursor: Option<&str>, max_bytes: u64) -> io::Result<ScanBatch> {
    let projects = claude_dir.join("projects");
    let previous = cursor.and_then(|s| read_cursor(s, &projects));
    let restarted = cursor.is_some() && previous.is_none();
    let (old, resume) = previous.unwrap_or_default();
    let mut chats = list_files(&projects)?;
    let (reset, gone) = reconcile(&mut chats, old)?;
    if let Some(path) = resume {
        let start = chats.partition_point(|chat| chat.path < path);
        chats.rotate_left(start);
    }

    let mut items = Vec::new();
    let mut budget = Budget {
        left: max_bytes,
        first: true,
    };
    let mut next = 0;
    for (i, chat) in chats.iter_mut().enumerate() {
        if !chat.pending() {
            continue;
        }
        let before = chat.offset;
        budget.read(chat, &mut items)?;
        if chat.offset != before {
            next = i + 1;
        }
        if chat.pending() {
            break;
        }
    }
    // Give other pending files a turn even if this one keeps growing.
    let resume = chats[next..]
        .iter()
        .chain(&chats[..next])
        .find(|chat| chat.pending())
        .map(|chat| chat.path.clone());
    let files: Files = chats.into_iter().map(ChatFile::checkpoint).collect();
    Ok(ScanBatch {
        cursor: json!({"v": VERSION, "files": files, "resume": resume}).to_string(),
        done: resume.is_none(),
        restarted,
        reset,
        gone,
        items,
    })
}

fn chat_id(path: &Path) -> Option<&str> {
    if path.extension()? != "jsonl" {
        return None;
    }
    path.file_stem()?.to_str()
}

fn read_cursor(cursor: &str, projects: &Path) -> Option<(Files, Option<PathBuf>)> {
    let mut value: Value = serde_json::from_str(cursor).ok()?;
    if value["v"] != VERSION {
        return None;
    }
    let files: Files = serde_json::from_value(value.get_mut("files")?.take()).ok()?;
    let resume: Option<PathBuf> = serde_json::from_value(value.get_mut("resume")?.take()).ok()?;
    if resume.as_ref().is_some_and(|p| !files.contains_key(p)) {
        return None;
    }
    for (path, &(len, _, offset, (count, _), _)) in &files {
        let project = path.parent()?;
        project.file_name()?;
        chat_id(path)?;
        if project.parent()? != projects
            || offset > len
            || count != offset.min(WINDOW as u64) as usize
        {
            return None;
        }
    }
    Some((files, resume))
}

struct ChatFile {
    path: PathBuf,
    id: String,
    len: u64,
    modified: u64,
    offset: u64,
    prefix: [u8; WINDOW],
    unfinished: bool,
}

fn list_files(projects: &Path) -> io::Result<Vec<ChatFile>> {
    let mut chats = Vec::new();
    match fs::symlink_metadata(projects) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(chats),
        result => result?,
    };
    for entry in fs::read_dir(projects)? {
        let project = entry?.path();
        if project.to_str().is_none() || !fs::metadata(&project)?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(project)? {
            let path = entry?.path();
            if path.to_str().is_none() {
                continue;
            }
            let metadata = fs::metadata(&path)?;
            if !metadata.is_file() {
                continue;
            }
            let Some(id) = chat_id(&path) else {
                continue;
            };
            chats.push(ChatFile {
                id: id.to_owned(),
                path,
                len: metadata.len(),
                modified: metadata
                    .modified()?
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64,
                offset: 0,
                prefix: [0; WINDOW],
                unfinished: false,
            });
        }
    }
    chats.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(chats)
}

// Decide which ids to replay before reading any of their files.
fn reconcile(chats: &mut [ChatFile], mut old: Files) -> io::Result<(Vec<String>, Vec<String>)> {
    let old_ids: BTreeSet<_> = old
        .keys()
        .filter_map(|p| chat_id(p).map(str::to_owned))
        .collect();
    let mut live = BTreeSet::new();
    let mut reset = BTreeSet::new();
    for chat in chats.iter_mut() {
        live.insert(chat.id.clone());
        let changed = match old.remove(&chat.path) {
            Some(saved) => !chat.restore(saved)?,
            None => old_ids.contains(&chat.id),
        };
        if changed {
            reset.insert(chat.id.clone());
        }
    }
    for path in old.keys() {
        if let Some(id) = chat_id(path)
            && live.contains(id)
        {
            reset.insert(id.to_owned());
        }
    }
    for chat in chats {
        if reset.contains(&chat.id) {
            chat.offset = 0;
            chat.unfinished = false;
        }
    }
    let gone = old_ids.difference(&live).cloned().collect();
    Ok((reset.into_iter().collect(), gone))
}

impl ChatFile {
    fn pending(&self) -> bool {
        self.offset < self.len && !self.unfinished
    }

    fn restore(
        &mut self,
        (len, modified, offset, (count, hash), unfinished): Checkpoint,
    ) -> io::Result<bool> {
        if self.len < len
            || self.modified < modified
            || (self.len == len && self.modified != modified)
        {
            return Ok(false);
        }
        if offset > 0 {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(offset - count as u64))?;
            let bytes = &mut self.prefix[WINDOW - count..];
            file.read_exact(bytes)?;
            if !bytes.ends_with(b"\n") || fingerprint(bytes) != hash {
                return Ok(false);
            }
        }
        self.offset = offset;
        self.unfinished = unfinished && self.len == len;
        Ok(true)
    }

    fn advance(&mut self, line: &[u8]) {
        self.offset += line.len() as u64;
        let end = &line[line.len().saturating_sub(WINDOW)..];
        self.prefix.rotate_left(end.len());
        self.prefix[WINDOW - end.len()..].copy_from_slice(end);
    }

    fn checkpoint(self) -> (PathBuf, Checkpoint) {
        let count = self.offset.min(WINDOW as u64) as usize;
        let prefix = (count, fingerprint(&self.prefix[WINDOW - count..]));
        let saved = (
            self.len,
            self.modified,
            self.offset,
            prefix,
            self.unfinished,
        );
        (self.path, saved)
    }
}

// FNV-1a over the last bytes of the consumed prefix.
fn fingerprint(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// How much we can still read across all chats.
struct Budget {
    left: u64,
    /// No complete line has been read yet, even one we would skip.
    first: bool,
}

impl Budget {
    /// Reads complete lines up to the length we saw when listing the file.
    fn read(&mut self, chat: &mut ChatFile, items: &mut Vec<ScanItem>) -> io::Result<()> {
        if self.left == 0 && !self.first {
            return Ok(());
        }
        let mut file = File::open(&chat.path)?;
        file.seek(SeekFrom::Start(chat.offset))?;
        let mut reader = BufReader::new(file.take(self.left.min(chat.len - chat.offset)));
        let mut line = Vec::new();
        while chat.offset < chat.len {
            line.clear();
            let n = reader.read_until(b'\n', &mut line)? as u64;
            self.left -= n;
            if self.first && self.left == 0 && !line.ends_with(b"\n") {
                // Finish one long line so even a tiny budget makes progress.
                reader.get_mut().set_limit(chat.len - chat.offset - n);
                reader.read_until(b'\n', &mut line)?;
            }
            if !line.ends_with(b"\n") {
                // Only an unfinished line seen all the way to EOF can wait.
                chat.unfinished = chat.offset + line.len() as u64 == chat.len;
                break;
            }
            self.first = false;
            if let Ok(text) = std::str::from_utf8(&line) {
                let text = if chat.offset == 0 {
                    text.trim_start_matches('\u{feff}')
                } else {
                    text
                };
                add_items(&chat.id, text, items);
            }
            chat.advance(&line);
            if self.left == 0 {
                break;
            }
        }
        Ok(())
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
    use std::time::{Duration, SystemTime};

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

    fn set_modified(path: &Path, time: SystemTime) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(time)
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
    fn listing_errors_do_not_report_chats_as_gone() {
        let dir = tempfile::tempdir().unwrap();
        chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let projects = dir.path().join("projects");
        fs::rename(&projects, dir.path().join("saved")).unwrap();
        fs::write(projects, "not a directory").unwrap();
        assert!(scan(dir.path(), Some(&first.cursor), u64::MAX).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_metadata_lookup_stops_the_scan() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink("missing", path).unwrap();
        assert!(scan(dir.path(), Some(&first.cursor), u64::MAX).is_err());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn non_utf8_file_and_project_names_are_skipped() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("one"));
        for name in [b"bad\xfe.jsonl", b"bad\xff.jsonl"] {
            fs::write(path.with_file_name(OsStr::from_bytes(name)), user("bad")).unwrap();
        }
        let project = dir
            .path()
            .join("projects")
            .join(OsStr::from_bytes(b"bad\xff"));
        fs::create_dir(&project).unwrap();
        fs::write(project.join("other.jsonl"), user("bad")).unwrap();

        let first = scan(dir.path(), None, 1).unwrap();
        assert!(first.done);
        assert_eq!(first.items.len(), 1);
        assert_eq!(first.items[0].chat_id, "demo");
        let same = scan(dir.path(), Some(&first.cursor), 1).unwrap();
        assert!(same.items.is_empty());
        assert_eq!(same.cursor, first.cursor);
    }

    #[test]
    fn a_cursor_picks_up_only_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("first"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        assert_eq!(first.items[0].text, "first");
        let same = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert!(same.done);
        assert!(!same.restarted);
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
        assert_eq!(cursor["v"], 2);
        assert_eq!(cursor["files"][path.to_str().unwrap()][2], one.len() as u64);

        append(&path, "\n");
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert!(next.done);
        assert_eq!(next.items.len(), 1);
        assert_eq!(next.items[0].text, "two");
    }

    #[test]
    fn unchanged_unfinished_lines_leave_the_budget_for_other_chats() {
        let dir = tempfile::tempdir().unwrap();
        let tail = "x".repeat(16_384);
        chat(dir.path(), "a", "one", &tail);
        chat(dir.path(), "b", "two", &tail);
        let path = chat(dir.path(), "c", "three", &user("first"));
        let first = scan(dir.path(), None, 1).unwrap();
        assert!(first.done);
        assert_eq!(first.items[0].text, "first");

        let lines = user("second") + &user("third");
        append(&path, &lines);
        let next = scan(dir.path(), Some(&first.cursor), lines.len() as u64).unwrap();
        assert!(next.done);
        assert_eq!(next.items.len(), 2);
        assert_eq!(next.items[1].text, "third");
    }

    #[test]
    fn a_budget_boundary_does_not_mark_an_unread_tail_as_unfinished() {
        let dir = tempfile::tempdir().unwrap();
        let one = user("one");
        let two = user("two");
        let path = chat(dir.path(), "a", "demo", &format!("{one}{}", two.trim_end()));
        let first = scan(dir.path(), None, one.len() as u64).unwrap();
        assert!(!first.done);
        let next = scan(dir.path(), Some(&first.cursor), 0).unwrap();
        assert!(next.done);
        assert!(next.items.is_empty());
        append(&path, "\n");
        let last = scan(dir.path(), Some(&next.cursor), 0).unwrap();
        assert!(last.done);
        assert_eq!(last.items[0].text, "two");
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
    fn a_changed_mtime_resets_an_equal_length_file_even_with_the_same_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let suffix = user(&"x".repeat(80));
        let path = chat(dir.path(), "a", "demo", &(user("one") + &suffix));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, user("two") + &suffix).unwrap();
        let minute = Duration::from_secs(60);
        for time in [modified - minute, modified + minute] {
            set_modified(&path, time);
            let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
            assert_eq!(next.reset, ["demo"]);
            assert_eq!(next.items[0].text, "two");
        }
    }

    #[test]
    fn the_prefix_detects_equal_and_longer_replacements_with_the_same_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        for text in ["two", "a longer replacement"] {
            fs::write(&path, user(text)).unwrap();
            set_modified(&path, modified);
            let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
            assert!(!next.restarted);
            assert_eq!(next.reset, ["demo"]);
            assert_eq!(next.items[0].text, text);
        }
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
    fn replacing_one_copy_replays_every_file_with_that_id() {
        let dir = tempfile::tempdir().unwrap();
        let a = chat(dir.path(), "a", "demo", &user("first"));
        let b = chat(dir.path(), "b", "demo", &user("a long message"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        assert!(first.reset.is_empty());
        assert_eq!(first.items.len(), 2);
        fs::write(&b, user("short")).unwrap();
        let next = scan(dir.path(), Some(&first.cursor), 1).unwrap();
        assert_eq!(next.reset, ["demo"]);
        assert!(!next.done);
        assert_eq!(next.items[0].text, "first");
        let last = scan(dir.path(), Some(&next.cursor), 1).unwrap();
        assert!(last.reset.is_empty());
        assert!(last.done);
        assert_eq!(last.items[0].text, "short");

        fs::write(a, user("a")).unwrap();
        fs::write(b, user("b")).unwrap();
        let both = scan(dir.path(), Some(&last.cursor), u64::MAX).unwrap();
        assert_eq!(both.reset, ["demo"]);
        assert_eq!(both.items.len(), 2);
    }

    #[test]
    fn a_chat_is_gone_only_when_its_last_copy_disappears() {
        let dir = tempfile::tempdir().unwrap();
        let a = chat(dir.path(), "a", "demo", &user("first"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let b = chat(dir.path(), "b", "demo", &user("second"));
        let both = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert_eq!(both.reset, ["demo"]);
        assert_eq!(both.items.len(), 2);

        fs::remove_file(a).unwrap();
        let one = scan(dir.path(), Some(&both.cursor), u64::MAX).unwrap();
        assert!(one.gone.is_empty());
        assert_eq!(one.reset, ["demo"]);
        assert_eq!(one.items.len(), 1);
        assert_eq!(one.items[0].text, "second");
        fs::remove_file(b).unwrap();
        for cursor in [&one.cursor, &both.cursor] {
            let none = scan(dir.path(), Some(cursor), u64::MAX).unwrap();
            assert_eq!(none.gone, ["demo"]);
            assert!(none.reset.is_empty());
        }
    }

    #[test]
    fn moving_a_chat_between_projects_resets_it_without_reporting_it_gone() {
        let dir = tempfile::tempdir().unwrap();
        chat(dir.path(), "a", "demo", &user("one"));
        let first = scan(dir.path(), None, u64::MAX).unwrap();
        let projects = dir.path().join("projects");
        fs::rename(projects.join("a"), projects.join("b")).unwrap();
        let next = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert_eq!(next.reset, ["demo"]);
        assert!(next.gone.is_empty());
        assert_eq!(next.items, first.items);
    }

    #[test]
    fn a_busy_chat_yields_to_pending_chats_and_gets_another_turn() {
        let dir = tempfile::tempdir().unwrap();
        let a = chat(dir.path(), "a", "first", &(user("one") + &user("two")));
        chat(dir.path(), "b", "second", &user("waiting"));
        let first = scan(dir.path(), None, 1).unwrap();
        assert!(!first.done);
        assert_eq!(first.items[0].text, "one");

        append(&a, &user("three"));
        let wrapped = scan(dir.path(), Some(&first.cursor), u64::MAX).unwrap();
        assert!(wrapped.done);
        assert_eq!(wrapped.items[0].text, "waiting");
        assert_eq!(wrapped.items[1].text, "two");

        let second = scan(dir.path(), Some(&first.cursor), 1).unwrap();
        assert!(!second.done);
        assert_eq!(second.items[0].text, "waiting");
        append(&a, &user("four"));
        let third = scan(dir.path(), Some(&second.cursor), 1).unwrap();
        assert!(!third.done);
        assert_eq!(third.items[0].text, "two");
        let last = scan(dir.path(), Some(&third.cursor), u64::MAX).unwrap();
        assert!(last.done);
        assert_eq!(last.items.len(), 2);
        assert_eq!(last.items[1].text, "four");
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
    fn an_unusable_cursor_signals_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = chat(dir.path(), "a", "demo", &user("hello"));
        let mut first = scan(dir.path(), None, u64::MAX).unwrap();
        assert!(!first.restarted);
        let mut past_end: Value = serde_json::from_str(&first.cursor).unwrap();
        past_end["files"][path.to_str().unwrap()][0] = json!(0);
        first.restarted = true;
        for bad in [
            "{",
            r#"{"v":1,"files":{},"resume":null}"#,
            r#"{"v":3,"files":{},"resume":null}"#,
            &past_end.to_string(),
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

    // A stray file in the projects folder is not a project.
    #[test]
    fn a_file_in_the_projects_folder_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        chat(dir.path(), "a", "demo", &user("one"));
        fs::write(dir.path().join("projects").join("notes.txt"), "x").unwrap();
        let batch = scan(dir.path(), None, u64::MAX).unwrap();
        assert_eq!(batch.items.len(), 1);
    }

    // Only a missing projects folder is no chats; one that cannot be
    // looked at is an error.
    #[cfg(unix)]
    #[test]
    fn a_projects_path_under_a_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "x").unwrap();
        assert!(scan(&file, None, u64::MAX).is_err());
    }
}

/// Randomized tests: scanning in batches of any size reads what one scan
/// does, and no cursor makes a scan panic. Each case writes files, so they
/// run nightly (`cargo test -- --ignored`).
#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::{cases, line, text};
    use proptest::prelude::*;
    use std::collections::BTreeMap;
    use std::io::Write;

    /// A chat file's bytes: lines, junk, a byte order mark, an unfinished end.
    fn file_bytes() -> impl Strategy<Value = Vec<u8>> {
        let piece = prop_oneof![
            3 => line().prop_map(|v| format!("{v}\n").into_bytes()),
            1 => text().prop_map(|t| {
                let v = json!({"type": "user", "message": {"content": t}});
                format!("{v}\n").into_bytes()
            }),
            1 => prop::collection::vec(any::<u8>(), 0..24),
            1 => Just(b"\n".to_vec()),
            1 => Just("\u{feff}".as_bytes().to_vec()),
        ];
        prop::collection::vec(piece, 0..8).prop_map(|pieces| pieces.concat())
    }

    /// Items of a scan by chat, in order.
    type ByChat = BTreeMap<String, Vec<ScanItem>>;

    fn add(by_chat: &mut ByChat, items: Vec<ScanItem>) {
        for item in items {
            by_chat.entry(item.chat_id.clone()).or_default().push(item);
        }
    }

    fn whole(dir: &Path) -> ByChat {
        let mut by_chat = ByChat::new();
        add(&mut by_chat, scan(dir, None, u64::MAX).unwrap().items);
        by_chat
    }

    /// Scans in batches of the given sizes, in turn, until done.
    fn batches(
        dir: &Path,
        cursor: &mut Option<String>,
        budgets: &[u64],
        by_chat: &mut ByChat,
    ) -> Result<(), TestCaseError> {
        for round in 0..100_000 {
            let budget = budgets[round % budgets.len()];
            let batch = scan(dir, cursor.as_deref(), budget).unwrap();
            prop_assert!(!batch.restarted);
            prop_assert!(batch.reset.is_empty(), "{:?}", batch.reset);
            prop_assert!(batch.gone.is_empty());
            add(by_chat, batch.items);
            *cursor = Some(batch.cursor);
            if batch.done {
                return Ok(());
            }
        }
        Err(TestCaseError::fail("the scan never finished"))
    }

    fn write_chats(dir: &Path, files: &[(u8, Vec<u8>)]) -> Vec<PathBuf> {
        files
            .iter()
            .enumerate()
            .map(|(i, (project, bytes))| {
                let project = dir.join("projects").join(format!("p{project}"));
                fs::create_dir_all(&project).unwrap();
                let path = project.join(format!("chat{i}.jsonl"));
                fs::write(&path, bytes).unwrap();
                path
            })
            .collect()
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        #[ignore = "nightly"]
        fn batches_of_any_size_read_what_one_scan_does(
            files in prop::collection::vec((0u8..2, file_bytes()), 1..4),
            budgets in prop::collection::vec(prop_oneof![0u64..200, Just(u64::MAX)], 1..4),
            appends in prop::collection::vec((any::<prop::sample::Index>(), file_bytes()), 0..3),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let paths = write_chats(dir.path(), &files);
            let mut cursor = None;
            let mut by_chat = ByChat::new();
            batches(dir.path(), &mut cursor, &budgets, &mut by_chat)?;
            prop_assert_eq!(&by_chat, &whole(dir.path()));
            for (at, bytes) in &appends {
                if bytes.is_empty() {
                    continue;
                }
                let path = &paths[at.index(paths.len())];
                File::options().append(true).open(path).unwrap().write_all(bytes).unwrap();
                batches(dir.path(), &mut cursor, &budgets, &mut by_chat)?;
            }
            prop_assert_eq!(&by_chat, &whole(dir.path()));
        }

        #[test]
        #[ignore = "nightly"]
        fn any_cursor_scans_without_panicking(cursor in prop_oneof![
            any::<String>(),
            crate::history::fuzz::value().prop_map(|v| v.to_string()),
        ]) {
            let dir = tempfile::tempdir().unwrap();
            write_chats(dir.path(), &[(0, b"{\"type\":\"user\"}\n".to_vec())]);
            let _ = scan(dir.path(), Some(&cursor), 64).unwrap();
        }

        // A stored cursor with a number changed: the scan still works.
        #[test]
        #[ignore = "nightly"]
        fn a_tampered_cursor_scans_without_error(
            files in prop::collection::vec((0u8..2, file_bytes()), 1..3),
            budget in 0u64..400,
            slot in any::<prop::sample::Index>(),
            number in prop_oneof![any::<u64>(), 0u64..200],
        ) {
            let dir = tempfile::tempdir().unwrap();
            write_chats(dir.path(), &files);
            let first = scan(dir.path(), None, budget).unwrap();
            let mut cursor: Value = serde_json::from_str(&first.cursor).unwrap();
            let mut numbers: Vec<&mut Value> = Vec::new();
            fn collect<'a>(v: &'a mut Value, out: &mut Vec<&'a mut Value>) {
                match v {
                    Value::Number(_) => out.push(v),
                    Value::Array(items) => items.iter_mut().for_each(|i| collect(i, out)),
                    Value::Object(map) => map.values_mut().for_each(|i| collect(i, out)),
                    _ => {}
                }
            }
            collect(&mut cursor["files"], &mut numbers);
            if !numbers.is_empty() {
                let at = slot.index(numbers.len());
                *numbers[at] = json!(number);
            }
            let batch = scan(dir.path(), Some(&cursor.to_string()), budget).unwrap();
            let mut cursor = Some(batch.cursor);
            for _ in 0..10_000 {
                let batch = scan(dir.path(), cursor.as_deref(), budget).unwrap();
                cursor = Some(batch.cursor);
                if batch.done {
                    break;
                }
            }
        }
    }
}
