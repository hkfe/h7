//! How a tool call reads as a row: its verb, subject, output preview, failure
//! reason and duration (spec §4.4).

use std::path::Path;
use std::time::Duration;

use h7_protocol::event::ToolKind;
use serde_json::Value;
use unicode_width::UnicodeWidthChar;

use super::glyphs::Glyphs;
use super::rows::Seg;
use super::theme::Tone;
use super::transcript::{display_width, sanitize, summarize};

/// The most lines of a tool's output the transcript keeps.
pub const MAX_OUTPUT_LINES: usize = 400;
/// The most bytes of a tool's output the transcript keeps.
pub const MAX_OUTPUT_BYTES: usize = 32 * 1024;

/// What a tool printed: clean lines, cut in the middle when it was too long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub lines: Vec<String>,
    pub cut: bool,
}

/// The bold word that starts a tool row: tense follows `running`; a tool of
/// no known kind is called by its own name.
pub fn verb(kind: ToolKind, name: &str, running: bool) -> String {
    let (now, done) = match kind {
        ToolKind::Read => ("Reading", "Read"),
        ToolKind::Edit => ("Editing", "Edited"),
        ToolKind::Shell => ("Running", "Ran"),
        ToolKind::Search => ("Searching", "Searched"),
        ToolKind::Web => ("Fetching", "Fetched"),
        ToolKind::Plugin => ("Calling", "Called"),
        ToolKind::Other => return name.to_owned(),
    };
    if running { now } else { done }.to_owned()
}

/// `name` of a plugin's tool as `plugin.tool` (`mcp__h7__note_add` is
/// `h7.note_add`); any other name as it is.
pub fn plugin_label(name: &str) -> String {
    match name
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        Some((plugin, tool)) => format!("{plugin}.{tool}"),
        None => name.to_owned(),
    }
}

fn str_of<'a>(input: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| input.get(*key).and_then(Value::as_str))
        .filter(|text| !text.is_empty())
}

/// Between the old and the new path of a moved file, as the Codex patch
/// parser writes it (the Unicode arrow with a space each side). Drawn
/// through `Glyphs::text`, which spells the arrow for the terminal.
pub const MOVE: &str = " \u{2192} ";

/// `text` with the move arrow spelled in the set `g`; nothing else in it is
/// touched (it may be agent content).
pub fn spell_move(text: &str, g: &Glyphs) -> String {
    if g.is_ascii() {
        text.replace(MOVE, &format!(" {} ", g.arrow))
    } else {
        text.to_owned()
    }
}

/// `path` (one path, or `old → new` for a move) with each path relative to
/// `cwd`.
pub fn relative_move(path: &str, cwd: &Path) -> String {
    path.split(MOVE)
        .map(|p| relative(p, cwd))
        .collect::<Vec<_>>()
        .join(MOVE)
}

/// A path relative to `cwd` when it is below it.
pub fn relative(path: &str, cwd: &Path) -> String {
    let path = path.replace('\\', "/");
    let base = cwd.to_string_lossy().replace('\\', "/");
    let base = base.trim_end_matches('/');
    match path.strip_prefix(base).and_then(|r| r.strip_prefix('/')) {
        Some(rest) if !base.is_empty() && !rest.is_empty() => rest.to_owned(),
        _ => path,
    }
}

/// The command of a shell call, on one line, without a leading `bash -lc`.
fn command_text(input: &Value) -> Option<String> {
    let text = match input.get("command")? {
        Value::String(text) => text.clone(),
        Value::Array(words) => words
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" "),
        _ => return None,
    };
    let wrapped = text
        .strip_prefix("bash -lc ")
        .or_else(|| text.strip_prefix("bash -c "));
    let text = wrapped.unwrap_or(&text).trim();
    // Quotes are the shell's wrapper only after `bash -lc`.
    let text = match wrapped {
        Some(_) => text
            .strip_prefix('"')
            .and_then(|t| t.strip_suffix('"'))
            .or_else(|| text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')))
            .unwrap_or(text),
        None => text,
    };
    Some(sanitize(
        &text.split(['\n', '\r']).collect::<Vec<_>>().join(" "),
    ))
}

/// `host/…/last` of a URL.
fn short_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let mut parts = rest.split('/').filter(|part| !part.is_empty());
    let host = parts.next().unwrap_or("");
    let path: Vec<&str> = parts.collect();
    let text = match path.as_slice() {
        [] => host.to_owned(),
        [only] => format!("{host}/{only}"),
        [.., last] => format!("{host}/.../{last}"),
    };
    shorten_middle(&text, 48, "...")
}

/// What the call acts on, as segments: the path (relative to `cwd`), the
/// command (its first word bold, flags muted), `"pattern" in path`, a short
/// URL, else the input's own summary.
pub fn subject(kind: ToolKind, input: &Value, cwd: &Path) -> Vec<Seg> {
    let path = || str_of(input, &["file_path", "path", "notebook_path"]);
    match kind {
        ToolKind::Read | ToolKind::Edit => {
            if let Some(path) = path() {
                return vec![Seg::new(sanitize(&relative(path, cwd)), Tone::Text)];
            }
        }
        ToolKind::Shell => {
            if let Some(command) = command_text(input) {
                return command_segs(&command);
            }
        }
        ToolKind::Search => {
            if let Some(pattern) = str_of(input, &["pattern", "query"]) {
                let place = path()
                    .map(|p| relative(p, cwd))
                    .or_else(|| str_of(input, &["glob"]).map(str::to_owned));
                let text = match place {
                    Some(place) => format!("\"{pattern}\" in {place}"),
                    None => format!("\"{pattern}\""),
                };
                return vec![Seg::new(sanitize(&text), Tone::Text)];
            }
        }
        ToolKind::Web => {
            if let Some(url) = str_of(input, &["url"]) {
                return vec![Seg::new(sanitize(&short_url(url)), Tone::Text)];
            }
        }
        ToolKind::Plugin | ToolKind::Other => {}
    }
    vec![Seg::new(summarize(input), Tone::Text)]
}

fn command_segs(command: &str) -> Vec<Seg> {
    let mut segs = Vec::new();
    for (i, word) in command.split(' ').filter(|w| !w.is_empty()).enumerate() {
        let text = if i == 0 {
            word.to_owned()
        } else {
            format!(" {word}")
        };
        let seg = if i == 0 {
            Seg::new(text, Tone::Code).bold()
        } else if word.starts_with('-') {
            Seg::new(text, Tone::Muted)
        } else {
            Seg::new(text, Tone::Code)
        };
        segs.push(seg);
    }
    segs
}

/// `text` in at most `width` cells, cut in the middle with `ellipsis`.
pub fn shorten_middle(text: &str, width: usize, ellipsis: &str) -> String {
    if display_width(text) <= width {
        return text.to_owned();
    }
    let room = width.saturating_sub(display_width(ellipsis));
    let (head_room, tail_room) = (room.div_ceil(2), room / 2);
    let mut head = String::new();
    let mut used = 0;
    for c in text.chars() {
        let w = c.width().unwrap_or(0);
        if used + w > head_room {
            break;
        }
        head.push(c);
        used += w;
    }
    let mut tail: Vec<char> = Vec::new();
    used = 0;
    for c in text.chars().rev() {
        let w = c.width().unwrap_or(0);
        if used + w > tail_room {
            break;
        }
        tail.push(c);
        used += w;
    }
    tail.reverse();
    format!("{head}{ellipsis}{}", tail.into_iter().collect::<String>())
}

/// Removes ANSI escape sequences (`ESC [` ... a final byte in `@`..`~`).
pub fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for end in chars.by_ref() {
                if ('@'..='~').contains(&end) {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The text of a tool result: a string; an object's `content`, `output`,
/// `stdout` and `stderr` that are there, joined in that order; or an array
/// of text blocks.
fn text_of(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| match block {
                Value::String(text) => text.clone(),
                other => other
                    .get("text")
                    .and_then(Value::as_str)
                    .map_or_else(|| other.to_string(), str::to_owned),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Object(map) => {
            let found: Vec<String> = ["content", "output", "stdout", "stderr"]
                .iter()
                .filter_map(|key| map.get(*key))
                .filter(|v| !v.is_null())
                .map(text_of)
                .filter(|text| !text.is_empty())
                .collect();
            if found.is_empty() && !map.contains_key("content") {
                value.to_string()
            } else {
                found.join("\n")
            }
        }
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A tool result as clean lines, capped at [`MAX_OUTPUT_LINES`] and
/// [`MAX_OUTPUT_BYTES`]. A longer output keeps its start and its end (the end
/// holds the result and the errors) and is marked `cut`.
pub fn output_of(value: &Value) -> Output {
    let text = sanitize(&strip_ansi(&text_of(value)));
    let all: Vec<&str> = text.lines().map(str::trim_end).collect();
    let bytes: usize = all.iter().map(|line| line.len() + 1).sum();
    if all.len() <= MAX_OUTPUT_LINES && bytes <= MAX_OUTPUT_BYTES {
        return Output {
            lines: all.into_iter().map(str::to_owned).collect(),
            cut: false,
        };
    }
    let (mut lo, mut hi) = (0, all.len());
    let (mut count, mut used) = (0, 0);
    let mut take_front = true;
    while lo < hi && count < MAX_OUTPUT_LINES {
        let line = if take_front { all[lo] } else { all[hi - 1] };
        if used + line.len() + 1 > MAX_OUTPUT_BYTES {
            break;
        }
        used += line.len() + 1;
        count += 1;
        if take_front {
            lo += 1;
        } else {
            hi -= 1;
        }
        take_front = !take_front;
    }
    let lines = all[..lo]
        .iter()
        .chain(&all[hi..])
        .map(|line| (*line).to_owned())
        .collect();
    Output { lines, cut: true }
}

/// One shape of failure message the parser knows.
type Matcher = fn(&[&str]) -> Option<String>;

fn fatal(lines: &[&str]) -> Option<String> {
    lines
        .iter()
        .find(|l| l.starts_with("fatal:"))
        .map(|l| (*l).to_owned())
}

fn rustc_error(lines: &[&str]) -> Option<String> {
    lines
        .iter()
        .find(|l| l.starts_with("error[E"))
        .map(|l| (*l).to_owned())
}

fn plain_error(lines: &[&str]) -> Option<String> {
    lines
        .iter()
        .find(|l| l.starts_with("error:"))
        .map(|l| (*l).to_owned())
}

/// `panicked at <loc> <message>` from both Rust layouts.
fn panic_line(lines: &[&str]) -> Option<String> {
    let at = lines.iter().position(|l| l.contains("panicked at"))?;
    let line = lines[at];
    let from = line.find("panicked at")?;
    let text = line[from..].trim();
    match text.strip_suffix(':') {
        Some(location) => Some(match lines.get(at + 1).map(|l| l.trim()) {
            Some(message) if !message.is_empty() => format!("{location}: {message}"),
            _ => location.to_owned(),
        }),
        None => Some(text.to_owned()),
    }
}

/// `SomethingError: ...` at the start of a line (Python, JavaScript).
fn named_error(lines: &[&str]) -> Option<String> {
    lines
        .iter()
        .find(|l| {
            l.split_once("Error:").is_some_and(|(name, _)| {
                !name.is_empty() && name.chars().all(|c| c.is_ascii_alphabetic())
            })
        })
        .map(|l| (*l).to_owned())
}

/// From an errno token such as `[ENOENT]` to the end of its line.
fn errno(lines: &[&str]) -> Option<String> {
    lines.iter().find_map(|line| {
        let mut from = 0;
        while let Some(found) = line[from..].find("[E") {
            let start = from + found;
            let rest = &line[start + 2..];
            let name = rest.split(']').next().unwrap_or("");
            let closed = rest.len() > name.len();
            if closed
                && !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && name.starts_with(|c: char| c.is_ascii_uppercase())
            {
                return Some(line[start..].to_owned());
            }
            from = start + 2;
        }
        None
    })
}

/// `exit status: N` or `exit code N` as `exit N`.
fn exit_status(lines: &[&str]) -> Option<String> {
    lines.iter().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let rest = lower
            .strip_prefix("exit status")
            .or_else(|| lower.strip_prefix("exit code"))?;
        let number = rest.trim_start_matches([':', ' ']).trim();
        (!number.is_empty() && number.chars().all(|c| c.is_ascii_digit() || c == '-'))
            .then(|| format!("exit {number}"))
    })
}

/// The one line that says why a call failed (spec §4.4): the most telling of
/// a few known shapes, else the last line, else `failed`.
pub fn failure_reason(output: &Output) -> String {
    let cleaned: Vec<String> = output
        .lines
        .iter()
        .map(|line| strip_ansi(line).trim().to_owned())
        .filter(|line| {
            !line.is_empty() && !line.starts_with("[tool timing]") && !line.starts_with("warning")
        })
        .collect();
    let lines: Vec<&str> = cleaned.iter().map(String::as_str).collect();
    let matchers: [Matcher; 7] = [
        fatal,
        rustc_error,
        plain_error,
        panic_line,
        named_error,
        errno,
        exit_status,
    ];
    matchers
        .iter()
        .find_map(|matcher| matcher(&lines))
        .or_else(|| lines.last().map(|line| (*line).to_owned()))
        .unwrap_or_else(|| "failed".to_owned())
}

/// The output rows shown under a finished call, and how many lines stay
/// hidden: a shell's last line, a search's match count, nothing for a read,
/// the first line of the rest.
pub fn preview(kind: ToolKind, output: &Output) -> (Vec<String>, usize) {
    let first = output.lines.iter().position(|l| !l.trim().is_empty());
    let last = output.lines.iter().rposition(|l| !l.trim().is_empty());
    let (Some(first), Some(last)) = (first, last) else {
        return match kind {
            ToolKind::Search => (vec!["no matches".to_owned()], 0),
            _ => (Vec::new(), 0),
        };
    };
    let count = last - first + 1;
    match kind {
        ToolKind::Read => (Vec::new(), 0),
        ToolKind::Shell => (vec![output.lines[last].clone()], count - 1),
        ToolKind::Search => {
            let noun = if count == 1 { "match" } else { "matches" };
            (vec![format!("{count} {noun}")], 0)
        }
        _ => (vec![output.lines[first].clone()], count - 1),
    }
}

/// Whether the row carries a duration: running calls, and shell, web and
/// plugin calls that took a second or more.
pub fn shows_duration(kind: ToolKind, took: Option<Duration>, running: bool) -> bool {
    running
        || (matches!(kind, ToolKind::Shell | ToolKind::Web | ToolKind::Plugin)
            && took.is_some_and(|took| took >= Duration::from_secs(1)))
}

/// Dim under 10 s, warning under a minute, error beyond.
pub fn duration_tone(took: Duration) -> Tone {
    if took < Duration::from_secs(10) {
        Tone::Dim
    } else if took < Duration::from_secs(60) {
        Tone::Warn
    } else {
        Tone::Err
    }
}

/// `0.4s`, `12s`, `1m 05s`, `1h 02m`.
pub fn compact_duration(took: Duration) -> String {
    let tenths = (took.as_millis() + 50) / 100;
    // Decided on the rounded value: 9.97 s is `10s`, not `10.0s`.
    let secs = took.as_secs().max(if tenths >= 100 { 10 } else { 0 });
    if tenths < 100 {
        format!("{}.{}s", tenths / 10, tenths % 10)
    } else if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m {:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h {:02}m", secs / 3600, secs % 3600 / 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn verbs_change_tense_with_state() {
        assert_eq!(verb(ToolKind::Shell, "Bash", true), "Running");
        assert_eq!(verb(ToolKind::Shell, "Bash", false), "Ran");
        assert_eq!(verb(ToolKind::Read, "Read", true), "Reading");
        assert_eq!(verb(ToolKind::Edit, "Edit", false), "Edited");
        assert_eq!(verb(ToolKind::Search, "Grep", false), "Searched");
        assert_eq!(verb(ToolKind::Web, "WebFetch", false), "Fetched");
        assert_eq!(verb(ToolKind::Plugin, "mcp__h7__note_add", false), "Called");
        assert_eq!(verb(ToolKind::Other, "TodoWrite", true), "TodoWrite");
    }

    #[test]
    fn subjects_are_short_and_relative() {
        let cwd = Path::new("/work/h7");
        let text = |segs: Vec<Seg>| segs.into_iter().map(|s| s.text).collect::<String>();
        assert_eq!(
            text(subject(
                ToolKind::Read,
                &json!({"file_path": "/work/h7/src/a.rs"}),
                cwd
            )),
            "src/a.rs"
        );
        assert_eq!(
            text(subject(
                ToolKind::Shell,
                &json!({"command": "cargo test -q"}),
                cwd
            )),
            "cargo test -q"
        );
        assert_eq!(
            text(subject(
                ToolKind::Search,
                &json!({"pattern": "fn check", "path": "src"}),
                cwd
            )),
            "\"fn check\" in src"
        );
        assert_eq!(
            text(subject(
                ToolKind::Web,
                &json!({"url": "https://example.com/a/b/c/page"}),
                cwd
            )),
            "example.com/.../page"
        );
    }

    #[test]
    fn a_command_is_bold_first_with_muted_flags() {
        let segs = subject(
            ToolKind::Shell,
            &json!({"command": ["bash", "-lc"]}),
            Path::new("/w"),
        );
        assert_eq!(segs.len(), 2, "an array joins by spaces: {segs:?}");
        let segs = subject(
            ToolKind::Shell,
            &json!({"command": "bash -lc \"cargo test -q x\""}),
            Path::new("/w"),
        );
        let shape: Vec<(&str, Tone, bool)> = segs
            .iter()
            .map(|s| (s.text.as_str(), s.tone, s.bold))
            .collect();
        assert_eq!(
            shape,
            [
                ("cargo", Tone::Code, true),
                (" test", Tone::Code, false),
                (" -q", Tone::Muted, false),
                (" x", Tone::Code, false),
            ]
        );
    }

    #[test]
    fn quotes_are_stripped_only_after_bash_lc() {
        let text = |c: &str| {
            subject(ToolKind::Shell, &json!({ "command": c }), Path::new("/w"))
                .into_iter()
                .map(|s| s.text)
                .collect::<String>()
        };
        assert_eq!(text("\"a\" b \"c\""), "\"a\" b \"c\"");
        assert_eq!(text("bash -lc \"a b\""), "a b");
    }

    #[test]
    fn plugin_tools_read_as_plugin_dot_tool() {
        assert_eq!(plugin_label("mcp__h7__note_add"), "h7.note_add");
        assert_eq!(plugin_label("lint"), "lint");
    }

    #[test]
    fn paths_outside_the_cwd_stay_whole() {
        let cwd = Path::new("/work/h7");
        let seg = |p: &str| {
            subject(ToolKind::Read, &json!({ "file_path": p }), cwd)[0]
                .text
                .clone()
        };
        assert_eq!(seg("/work/h7x/a.rs"), "/work/h7x/a.rs");
        assert_eq!(seg("/other/a.rs"), "/other/a.rs");
    }

    #[test]
    fn the_failure_reason_is_the_line_that_explains() {
        let out = |s: &str| Output {
            lines: s.lines().map(str::to_owned).collect(),
            cut: false,
        };
        assert_eq!(
            failure_reason(&out(
                "   Compiling h7\nwarning: unused\nerror[E0308]: mismatched types\n --> a.rs:1"
            )),
            "error[E0308]: mismatched types"
        );
        assert_eq!(
            failure_reason(&out("error: x\nfatal: not a git repository")),
            "fatal: not a git repository"
        );
        assert_eq!(
            failure_reason(&out("thread 'main' panicked at src/a.rs:3:5:\nboom")),
            "panicked at src/a.rs:3:5: boom"
        );
        assert_eq!(
            failure_reason(&out("Traceback\n  File x\nValueError: bad")),
            "ValueError: bad"
        );
        assert_eq!(
            failure_reason(&out("open: [ENOENT] no such file")),
            "[ENOENT] no such file"
        );
        assert_eq!(
            failure_reason(&out("\u{1b}[31msomething\u{1b}[0m\nexit status: 101")),
            "exit 101"
        );
        assert_eq!(failure_reason(&out("")), "failed");
    }

    #[test]
    fn each_failure_matcher_alone() {
        let l = |s: &[&'static str]| s.to_vec();
        assert_eq!(fatal(&l(&["a", "fatal: x"])).as_deref(), Some("fatal: x"));
        assert_eq!(
            rustc_error(&l(&["error[E1]: y"])).as_deref(),
            Some("error[E1]: y")
        );
        assert_eq!(plain_error(&l(&["error: z"])).as_deref(), Some("error: z"));
        assert_eq!(
            panic_line(&l(&["thread 'm' panicked at 'boom', a.rs:1:2"])).as_deref(),
            Some("panicked at 'boom', a.rs:1:2")
        );
        assert_eq!(
            named_error(&l(&["Error: bare"])),
            None,
            "needs a name before Error"
        );
        assert_eq!(
            named_error(&l(&["TypeError: t"])).as_deref(),
            Some("TypeError: t")
        );
        assert_eq!(errno(&l(&["[Ebad"])), None);
        assert_eq!(
            errno(&l(&["x [EACCES] denied"])).as_deref(),
            Some("[EACCES] denied")
        );
        assert_eq!(exit_status(&l(&["exit code 2"])).as_deref(), Some("exit 2"));
        assert_eq!(
            exit_status(&l(&["exit code: 7"])).as_deref(),
            Some("exit 7")
        );
        assert_eq!(exit_status(&l(&["exit soon"])), None);
    }

    #[test]
    fn the_last_line_explains_when_nothing_matches() {
        let out = Output {
            lines: vec![
                "one".into(),
                "[tool timing] 3s".into(),
                "two".into(),
                "".into(),
            ],
            cut: false,
        };
        assert_eq!(failure_reason(&out), "two");
    }

    #[test]
    fn shell_previews_the_tail_and_files_the_head() {
        let out = Output {
            lines: (1..=10).map(|i| format!("l{i}")).collect(),
            cut: false,
        };
        assert_eq!(preview(ToolKind::Shell, &out), (vec!["l10".into()], 9));
        assert_eq!(preview(ToolKind::Read, &out), (vec![], 0));
        assert_eq!(preview(ToolKind::Web, &out), (vec!["l1".into()], 9));
        assert_eq!(
            preview(ToolKind::Search, &out),
            (vec!["10 matches".into()], 0)
        );
    }

    #[test]
    fn output_is_read_from_the_shapes_tools_return() {
        let lines = |v: Value| output_of(&v).lines;
        assert_eq!(lines(json!("a\r\nb")), ["a", "b"]);
        assert_eq!(lines(json!({"stdout": "o", "stderr": "e"})), ["o", "e"]);
        assert_eq!(lines(json!({"content": "c"})), ["c"]);
        assert_eq!(
            lines(json!([{"type": "text", "text": "x"}, {"type": "text", "text": "y"}])),
            ["x", "y"]
        );
        assert_eq!(lines(json!("\u{1b}[31mred\u{1b}[0m")), ["red"]);
        assert_eq!(lines(Value::Null), Vec::<String>::new());
    }

    #[test]
    fn long_output_is_capped_keeping_both_ends() {
        let text: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        let out = output_of(&json!(text));
        assert!(out.cut);
        assert!(out.lines.len() <= MAX_OUTPUT_LINES);
        assert_eq!(out.lines.first().map(String::as_str), Some("line 0"));
        assert_eq!(out.lines.last().map(String::as_str), Some("line 999"));
        let wide = "x".repeat(MAX_OUTPUT_BYTES);
        let out = output_of(&json!(format!("a\n{wide}\nz")));
        assert!(out.cut);
        assert_eq!(out.lines.last().map(String::as_str), Some("z"));
    }

    #[test]
    fn durations_show_only_where_they_help() {
        let s = |ms| Some(Duration::from_millis(ms));
        assert!(shows_duration(ToolKind::Shell, s(1200), false));
        assert!(!shows_duration(ToolKind::Shell, s(400), false));
        assert!(!shows_duration(ToolKind::Read, s(5000), false));
        assert!(!shows_duration(ToolKind::Edit, s(5000), false));
        assert!(
            shows_duration(ToolKind::Read, None, true),
            "running calls show their time"
        );
    }

    #[test]
    fn durations_are_compact_and_coloured_by_length() {
        assert_eq!(compact_duration(Duration::from_millis(420)), "0.4s");
        assert_eq!(compact_duration(Duration::from_secs(12)), "12s");
        assert_eq!(compact_duration(Duration::from_millis(9970)), "10s");
        assert_eq!(compact_duration(Duration::from_millis(9940)), "9.9s");
        assert_eq!(compact_duration(Duration::from_secs(65)), "1m 05s");
        assert_eq!(compact_duration(Duration::from_secs(3720)), "1h 02m");
        assert_eq!(duration_tone(Duration::from_secs(9)), Tone::Dim);
        assert_eq!(duration_tone(Duration::from_secs(12)), Tone::Warn);
        assert_eq!(duration_tone(Duration::from_secs(61)), Tone::Err);
    }

    #[test]
    fn the_middle_is_what_goes() {
        assert_eq!(shorten_middle("abcdefghij", 6, "…"), "abc…ij");
        assert_eq!(shorten_middle("short", 9, "…"), "short");
        assert!(display_width(&shorten_middle("日本語日本語日本語", 7, "…")) <= 7);
    }
}
