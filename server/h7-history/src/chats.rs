//! The chats Claude Code keeps: `<claude dir>/projects/<project key>/<session id>.jsonl`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde_json::Value;

use crate::transcript::{each_line, lines_while, user_text};
use crate::{is_project_folder, project_key};

/// What the chat list shows about one chat.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatSummary {
    /// Claude's session id (the file name).
    pub id: String,
    pub title: String,
    /// The name the user gave it in Claude Code (`/rename`); its title then.
    pub given: Option<String>,
    /// The folder the chat ran in, from its first user message.
    pub cwd: Option<PathBuf>,
    /// When the file last changed.
    pub modified: SystemTime,
    pub path: PathBuf,
    /// Whether the chat belongs to the folder the list was made for.
    pub here: bool,
}

/// All chats, those of `cwd` first, each group newest first. Files with no
/// user message are left out.
pub fn list_chats(claude_dir: &Path, cwd: &Path) -> Vec<ChatSummary> {
    let here_key = project_key(cwd);
    let mut chats = Vec::new();
    for project in subdirs(&claude_dir.join("projects")) {
        let here = project
            .file_name()
            .is_some_and(|n| is_project_folder(&n.to_string_lossy(), &here_key));
        for file in jsonl_files(&project) {
            chats.extend(summarize(&file, here, false));
        }
    }
    chats.sort_by(|a, b| b.here.cmp(&a.here).then(b.modified.cmp(&a.modified)));
    chats
}

/// Only the chats of `cwd`, newest first: the other projects' folders are
/// not even listed.
pub fn list_folder_chats(claude_dir: &Path, cwd: &Path) -> Vec<ChatSummary> {
    let key = project_key(cwd);
    let mut chats: Vec<_> = subdirs(&claude_dir.join("projects"))
        .filter(|project| {
            (project.file_name()).is_some_and(|n| is_project_folder(&n.to_string_lossy(), &key))
        })
        .flat_map(|project| jsonl_files(&project).collect::<Vec<_>>())
        .filter_map(|file| summarize(&file, true, false))
        .collect();
    chats.sort_by_key(|c| std::cmp::Reverse(c.modified));
    chats
}

/// The chat with session id `id`, in any project. Found even with no user
/// message to title it (the lists leave such a chat out): it is titled by
/// its id, and its folder is unknown. An id that is not a plain file name
/// (empty, or with `/`, `\`, `:` or `..`) finds nothing, so no caller can
/// reach a file outside the projects folder.
pub fn find_chat(claude_dir: &Path, id: &str) -> Option<ChatSummary> {
    summarize(&chat_file(claude_dir, id)?, false, true)
}

/// The file of chat `id`, in any project (see [`find_chat`]).
fn chat_file(claude_dir: &Path, id: &str) -> Option<PathBuf> {
    if !is_chat_id(id) {
        return None;
    }
    let name = format!("{id}.jsonl");
    subdirs(&claude_dir.join("projects"))
        .map(|project| project.join(&name))
        .find(|path| path.is_file())
}

/// What [`find_chat`] gives, but titled by its id: its title may come
/// anywhere in the file, so `find_chat` reads all of a chat that changed,
/// and this only its start and what was added since it last looked.
pub fn chat_place(claude_dir: &Path, id: &str) -> Option<ChatSummary> {
    let path = chat_file(claude_dir, id)?;
    let modified = fs::metadata(&path).ok()?.modified().ok()?;
    Some(ChatSummary {
        id: id.to_string(),
        title: id.to_string(),
        given: given_name(&path),
        cwd: read_folder(BufReader::new(File::open(&path).ok()?)),
        modified,
        path,
        here: false,
    })
}

/// How far a chat file was read for [`given_name`], and the name so far.
type Given = (u64, Option<String>);

/// The name the user gave the chat in Claude Code (`/rename`). A chat file
/// only grows, so each part is read once; one that got shorter is read
/// again.
fn given_name(path: &Path) -> Option<String> {
    static READ: OnceLock<Mutex<HashMap<PathBuf, Given>>> = OnceLock::new();
    let read = || {
        let read = READ.get_or_init(Default::default);
        read.lock().unwrap_or_else(|e| e.into_inner())
    };
    let was = read().get(path).cloned().unwrap_or_default();
    let mut file = File::open(path).ok()?;
    let long = file.metadata().ok()?.len();
    let was = if was.0 > long { Given::default() } else { was };
    file.seek(io::SeekFrom::Start(was.0)).ok()?;
    let now = given_since(BufReader::new(file), was);
    let given = now.1.clone();
    read().insert(path.to_path_buf(), now);
    given
}

/// Reads on from `at`. A line still being written is left for next time.
fn given_since(mut reader: impl BufRead, (mut at, mut given): Given) -> Given {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader.read_until(b'\n', &mut line).unwrap_or(0);
        if line.last() != Some(&b'\n') {
            return (at, given);
        }
        at += read as u64;
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        if text.contains("\"custom-title\"") {
            let mut titles = Titles {
                custom: given.take(),
                ..Titles::default()
            };
            titles.read(text.trim_end(), &mut None);
            given = titles.custom.as_deref().map(one_line);
        }
    }
}

/// The folder a chat ran in: read up to its first user message.
fn read_folder(reader: impl BufRead) -> Option<PathBuf> {
    let mut titles = Titles::default();
    let mut cwd = None;
    let _ = lines_while(reader, |line| {
        titles.read(line, &mut cwd);
        titles.first_message.is_none()
    });
    cwd
}

/// Whether Claude has stored chat `id`, in any folder: one look in each
/// project, no listing, nothing read. An id that is not a plain file
/// name has none (see [`find_chat`]).
pub fn has_chat(claude_dir: &Path, id: &str) -> bool {
    if !is_chat_id(id) {
        return false;
    }
    let name = format!("{id}.jsonl");
    subdirs(&claude_dir.join("projects")).any(|project| project.join(&name).is_file())
}

/// A chat id is a plain file name: it cannot climb out of a project
/// folder or replace it with an absolute path.
fn is_chat_id(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', ':']) && !id.contains("..")
}

/// The ids of every chat stored in Claude's folder, in any folder: one
/// listing per project, nothing read. An error, not an empty set, when
/// the projects folder is missing or a listing fails: a caller that drops
/// what is not listed must not drop everything.
pub fn chat_ids(claude_dir: &Path) -> io::Result<std::collections::HashSet<String>> {
    let mut ids = std::collections::HashSet::new();
    for entry in fs::read_dir(claude_dir.join("projects"))? {
        let project = entry?.path();
        if !project.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&project)? {
            let path = entry?.path();
            if path.is_file()
                && path.extension().is_some_and(|e| e == "jsonl")
                && let Some(stem) = path.file_stem()
            {
                ids.insert(stem.to_string_lossy().into_owned());
            }
        }
    }
    Ok(ids)
}

/// A chat file's summary. One with no user message is `None`, unless
/// `untitled` asks for it anyway.
fn summarize(path: &Path, here: bool, untitled: bool) -> Option<ChatSummary> {
    let id = path.file_stem()?.to_string_lossy().into_owned();
    let metadata = fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    let stamp = (modified, metadata.len());
    let titled = match cached(path, stamp) {
        Some(read) => read,
        None => {
            let read = read_title(path, &id)?;
            remember(path, stamp, read.clone());
            read
        }
    };
    let (title, given, cwd) = match titled {
        Some(titled) => titled,
        None if untitled => (id.clone(), None, None),
        None => return None,
    };
    Some(ChatSummary {
        id,
        title,
        given,
        cwd,
        modified,
        path: path.to_path_buf(),
        here,
    })
}

/// A chat file's title, the name the user gave it and its folder; `None` inside when it has no user
/// message. `None` outside when it cannot be opened.
type Titled = Option<(String, Option<String>, Option<PathBuf>)>;

/// When a file was last changed and how long it was.
type Stamp = (SystemTime, u64);

/// What was read from each chat file, with the stamp it had then. A chat
/// file only grows, and its stamp changes when it does, so a file whose
/// stamp is unchanged is not read again: a list costs one look at each
/// file's metadata, not a read of every chat ever stored.
fn titles_read() -> &'static Mutex<HashMap<PathBuf, (Stamp, Titled)>> {
    static READ: OnceLock<Mutex<HashMap<PathBuf, (Stamp, Titled)>>> = OnceLock::new();
    READ.get_or_init(Default::default)
}

fn cached(path: &Path, stamp: Stamp) -> Option<Titled> {
    let read = titles_read().lock().unwrap_or_else(|e| e.into_inner());
    read.get(path)
        .filter(|(was, _)| *was == stamp)
        .map(|(_, title)| title.clone())
}

fn remember(path: &Path, stamp: Stamp, title: Titled) {
    titles_read()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (stamp, title));
}

fn read_title(path: &Path, id: &str) -> Option<Titled> {
    let mut titles = Titles::default();
    let mut cwd = None;
    // A line that is not UTF-8 skips only itself; a read error keeps what
    // was read before it.
    let _ = each_line(BufReader::new(File::open(path).ok()?), |line| {
        titles.read(line, &mut cwd);
    });
    let given = titles.custom.as_deref().map(one_line);
    Some(titles.best(id).map(|title| (title, given, cwd)))
}

/// Title candidates, best first: a name the user gave (`/rename`), Claude
/// Code's generated title, a `summary` line, the first user message.
#[derive(Default)]
struct Titles {
    custom: Option<String>,
    ai: Option<String>,
    summary: Option<String>,
    first_message: Option<String>,
    /// A user line was seen, even one with nothing to show as a title.
    any_user: bool,
}

impl Titles {
    fn read(&mut self, line: &str, cwd: &mut Option<PathBuf>) {
        let wanted = line.contains("\"custom-title\"")
            || line.contains("\"ai-title\"")
            || line.contains("\"summary\"")
            || (self.first_message.is_none() && line.contains("\"user\""));
        if !wanted {
            return;
        }
        let Some(value) = crate::transcript::parse_line(line) else {
            return;
        };
        match value["type"].as_str().unwrap_or_default() {
            "custom-title" => self.custom = text(&value["customTitle"]),
            "ai-title" => self.ai = text(&value["aiTitle"]),
            "summary" => self.summary = self.summary.take().or(text(&value["summary"])),
            "user" if self.first_message.is_none() && value["isSidechain"] != true => {
                if let Some(message) = user_text(&value) {
                    // What the user typed, not the chips that went with it.
                    let typed = crate::context::split_context(&message).1;
                    self.first_message = Some(typed.to_owned());
                    *cwd = value["cwd"].as_str().map(PathBuf::from);
                } else if !self.any_user && value["isMeta"] != true {
                    *cwd = value["cwd"].as_str().map(PathBuf::from);
                }
                self.any_user |= value["isMeta"] != true;
            }
            _ => {}
        }
    }

    /// `None` when the chat has no user line: nothing to show. One whose
    /// user lines have no text to show (CLI output only) is titled by its
    /// id.
    fn best(self, id: &str) -> Option<String> {
        if self.first_message.is_none() && !self.any_user {
            return None;
        }
        let given = self.custom.or(self.ai).or(self.summary);
        let title = given
            .or(self.first_message)
            .unwrap_or_else(|| id.to_string());
        Some(one_line(&title))
    }
}

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
}

/// A title for one row: the first line with text, control characters
/// gone, runs of spaces made one, and cut to 80 characters as a person
/// sees them (an emoji or an accented letter is never split), with `…`.
pub fn one_line(text: &str) -> String {
    use unicode_segmentation::UnicodeSegmentation;
    let line = text
        .lines()
        .find(|l| !l.trim().is_empty())
        .unwrap_or_default();
    let clean: String = line
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = clean.split_whitespace().collect();
    let line = words.join(" ");
    let graphemes: Vec<&str> = line.graphemes(true).collect();
    if graphemes.len() <= MAX_TITLE {
        return line;
    }
    let mut title = graphemes[..MAX_TITLE].concat();
    title.push('…');
    title
}

/// The longest title, in graphemes.
const MAX_TITLE: usize = 80;

/// The folders directly under `dir`.
pub(crate) fn subdirs(dir: &Path) -> impl Iterator<Item = PathBuf> {
    entries(dir).filter(|p| p.is_dir())
}

/// The chat files directly under a project folder.
pub(crate) fn jsonl_files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    entries(dir).filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "jsonl"))
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok().map(|e| e.path()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A long chat, and how much of it was read.
    struct Counted<'a>(&'a [u8], &'a std::cell::Cell<usize>);

    impl io::Read for Counted<'_> {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            let n = io::Read::read(&mut self.0, into)?;
            self.1.set(self.1.get() + n);
            Ok(n)
        }
    }

    #[test]
    fn a_chat_s_folder_is_read_from_its_start() {
        let mut chat = String::from(
            "{\"type\":\"summary\",\"summary\":\"s\"}\n\
             {\"type\":\"user\",\"cwd\":\"/work\",\"message\":{\"content\":\"hi\"}}\n",
        );
        for _ in 0..20_000 {
            chat.push_str(
                "{\"type\":\"user\",\"cwd\":\"/x\",\"message\":{\"content\":\"more\"}}\n",
            );
        }
        let read = std::cell::Cell::new(0);
        let folder = read_folder(BufReader::new(Counted(chat.as_bytes(), &read)));
        assert_eq!(folder, Some(PathBuf::from("/work")));
        assert!(read.get() < 64 * 1024, "{} of {}", read.get(), chat.len());
    }

    #[test]
    fn a_given_name_is_read_as_the_file_grows() {
        let name = |n: &str| format!("{{\"type\":\"custom-title\",\"customTitle\":\"{n}\"}}\n");
        let said = "{\"type\":\"user\",\"message\":{\"content\":\"a \\\"custom-title\\\"\"}}\n";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.jsonl");
        fs::write(&path, said).unwrap();
        assert_eq!(given_name(&path), None);
        let one = format!("{said}{}{said}", name("One"));
        fs::write(&path, &one).unwrap();
        assert_eq!(given_name(&path).as_deref(), Some("One"));
        // A line cut in the middle counts once it is whole.
        let two = name("Two");
        fs::write(&path, format!("{one}{}", &two[..20])).unwrap();
        assert_eq!(given_name(&path).as_deref(), Some("One"));
        fs::write(&path, format!("{one}{two}")).unwrap();
        assert_eq!(given_name(&path).as_deref(), Some("Two"));
        // Shorter than what was read: another file now.
        fs::write(&path, said).unwrap();
        assert_eq!(given_name(&path), None);
    }
}
