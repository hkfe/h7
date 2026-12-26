//! OS notifications for the `notify` permission: a toast on Windows, the
//! notification center on macOS, the desktop's notification service on
//! Linux. Nothing here starts a process or takes focus.
//!
//! Which [`Notifier`] runs is [`from_env`]'s choice:
//!
//! - `H7_NOTIFY_SINK=<file>`: each note is a JSON line appended to the
//!   file (owner-only), and nothing is shown. Tests and h7-qa use it, so
//!   no test ever shows a real notification. Set but empty, nothing is
//!   shown at all.
//! - `H7_NOTIFY=off`: nothing is shown; showing fails with a reason.
//! - otherwise the system's. On macOS a note comes from an app, whose name
//!   and icon it has and which a click on it opens: Terminal, or the app
//!   whose bundle id `H7_NOTIFY_APP` gives. The desktop app sets it for the
//!   server it starts.

use std::collections::{HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;

use serde::Serialize;

/// The variable naming the file notes go to instead of the screen.
pub const SINK_ENV: &str = "H7_NOTIFY_SINK";

/// The variable that turns notifications off (`off`).
pub const SWITCH_ENV: &str = "H7_NOTIFY";

/// The variable naming the macOS app that notes come from, by bundle id.
pub const APP_ENV: &str = "H7_NOTIFY_APP";

/// The app notes come from when none is named.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
const TERMINAL: &str = "com.apple.Terminal";

/// The app that notes come from, `named` in the environment or not.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn app(named: Option<String>) -> String {
    named
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| TERMINAL.into())
}

/// How much a note asks for attention.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Urgency {
    Low,
    #[default]
    Normal,
    Critical,
}

impl Urgency {
    /// `low`, `normal` or `critical`.
    pub fn parse(word: &str) -> Option<Urgency> {
        match word {
            "low" => Some(Urgency::Low),
            "normal" => Some(Urgency::Normal),
            "critical" => Some(Urgency::Critical),
            _ => None,
        }
    }
}

/// One notification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Note {
    pub title: String,
    pub body: String,
    /// Notes with the same tag are about the same thing (a thread): a
    /// later one replaces the earlier where the OS can (Linux, FreeBSD).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub urgency: Urgency,
    /// The plugin that asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

/// Longest title and body kept, in characters.
pub const MAX_TITLE: usize = 120;
pub const MAX_BODY: usize = 400;

impl Note {
    /// The note with its title and body cut to [`MAX_TITLE`] and
    /// [`MAX_BODY`] characters, and control characters but newlines and
    /// tabs dropped.
    pub fn tidy(mut self) -> Note {
        self.title = clean(&self.title, MAX_TITLE);
        self.body = clean(&self.body, MAX_BODY);
        self
    }
}

fn clean(text: &str, max: usize) -> String {
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    if kept.chars().count() <= max {
        return kept;
    }
    let mut cut: String = kept.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// Shows notes. `show` may block (D-Bus, the notification center), so
/// callers run it off any thread that must stay quick.
pub trait Notifier: Send + Sync {
    fn show(&self, note: &Note) -> Result<(), String>;
    /// What it is, for logs and `/plugins health`.
    fn describe(&self) -> String;
}

/// Appends each note to a file as a JSON line.
pub struct Sink(pub PathBuf);

impl Notifier for Sink {
    fn show(&self, note: &Note) -> Result<(), String> {
        let mut line = serde_json::to_string(note).map_err(|e| e.to_string())?;
        line.push('\n');
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        // Notes may quote a chat: only the owner reads them.
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&self.0)
            .map_err(|e| format!("{}: {e}", self.0.display()))?;
        file.write_all(line.as_bytes())
            .map_err(|e| format!("{}: {e}", self.0.display()))
    }

    fn describe(&self) -> String {
        format!("written to {}", self.0.display())
    }
}

/// Shows nothing.
pub struct Off;

impl Notifier for Off {
    fn show(&self, _note: &Note) -> Result<(), String> {
        Err(format!("notifications are off ({SWITCH_ENV}=off)"))
    }

    fn describe(&self) -> String {
        format!("off ({SWITCH_ENV}=off)")
    }
}

/// The system's notifications.
pub struct System;

#[cfg(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd"
))]
impl Notifier for System {
    fn show(&self, note: &Note) -> Result<(), String> {
        #[cfg(target_os = "macos")]
        {
            // The app the notes come from. Set once; naming one here keeps
            // the library from asking AppleScript for a default. One that
            // is not installed leaves the library with Terminal.
            static APP: std::sync::Once = std::sync::Once::new();
            APP.call_once(|| {
                let _ = notify_rust::set_application(&app(std::env::var(APP_ENV).ok()));
            });
        }
        let mut n = notify_rust::Notification::new();
        // Some Linux desktops read the body as markup, links included:
        // a note's text is shown as text.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let body = escape_markup(&note.body);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let body = note.body.clone();
        n.summary(&note.title).body(&body).appname("H7");
        #[cfg(any(windows, target_os = "linux", target_os = "freebsd"))]
        n.urgency(match note.urgency {
            Urgency::Low => notify_rust::Urgency::Low,
            Urgency::Normal => notify_rust::Urgency::Normal,
            Urgency::Critical => notify_rust::Urgency::Critical,
        });
        // The desktop's notification service replaces a note given the id
        // it answered for an earlier one: a later note with the same tag
        // takes its place. Windows and macOS notes stack.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let tag = note.tag.as_deref().filter(|t| !t.is_empty());
            if let Some(earlier) = tag.and_then(|t| shown_ids().get(t)) {
                n.id(earlier);
            }
            let handle = n.show().map_err(|e| e.to_string())?;
            if let Some(tag) = tag {
                shown_ids().put(tag, handle.id());
            }
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            n.show().map(|_| ()).map_err(|e| e.to_string())
        }
    }

    fn describe(&self) -> String {
        "the system's notifications".into()
    }
}

#[cfg(not(any(
    windows,
    target_os = "macos",
    target_os = "linux",
    target_os = "freebsd"
)))]
impl Notifier for System {
    fn show(&self, _note: &Note) -> Result<(), String> {
        Err("no notifications on this system".into())
    }

    fn describe(&self) -> String {
        "none on this system".into()
    }
}

/// The id the notification service answered for each tag's last note, for
/// [`TAGS_KEPT`] tags at most (the oldest go first).
#[cfg_attr(
    not(any(target_os = "linux", target_os = "freebsd", test)),
    allow(dead_code)
)]
#[derive(Default)]
struct Ids {
    by_tag: HashMap<String, u32>,
    order: VecDeque<String>,
}

/// Tags whose note id is kept.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "freebsd", test)),
    allow(dead_code)
)]
const TAGS_KEPT: usize = 256;

#[cfg_attr(
    not(any(target_os = "linux", target_os = "freebsd", test)),
    allow(dead_code)
)]
impl Ids {
    fn get(&self, tag: &str) -> Option<u32> {
        self.by_tag.get(tag).copied()
    }

    fn put(&mut self, tag: &str, id: u32) {
        if self.by_tag.insert(tag.to_string(), id).is_none() {
            self.order.push_back(tag.to_string());
            while self.order.len() > TAGS_KEPT {
                if let Some(old) = self.order.pop_front() {
                    self.by_tag.remove(&old);
                }
            }
        }
    }
}

/// The process's [`Ids`].
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn shown_ids() -> std::sync::MutexGuard<'static, Ids> {
    static IDS: std::sync::OnceLock<std::sync::Mutex<Ids>> = std::sync::OnceLock::new();
    (IDS.get_or_init(Default::default).lock()).unwrap_or_else(|e| e.into_inner())
}

/// `&`, `<` and `>` as XML entities.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "freebsd", test)),
    allow(dead_code)
)]
fn escape_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c => out.push(c),
        }
    }
    out
}

/// Which notifier the environment asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    Sink(PathBuf),
    Off,
    System,
}

/// The notifier the environment picks (see the crate docs).
pub fn from_env() -> Box<dyn Notifier> {
    let choice = choose(
        std::env::var_os(SINK_ENV).map(PathBuf::from),
        std::env::var(SWITCH_ENV).ok(),
    );
    match choice {
        Choice::Sink(path) => Box::new(Sink(path)),
        Choice::Off => Box::new(Off),
        Choice::System => Box::new(System),
    }
}

fn choose(sink: Option<PathBuf>, switch: Option<String>) -> Choice {
    match sink {
        // Set but empty: someone meant no screen, so nothing is shown.
        Some(path) if path.as_os_str().is_empty() => Choice::Off,
        Some(path) => Choice::Sink(path),
        None if switch.is_some_and(|s| s.trim().eq_ignore_ascii_case("off")) => Choice::Off,
        None => Choice::System,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    // No test here calls `System`: a test must never put a notification on
    // the screen. Choices are checked as values, and only `Sink` and `Off`
    // are shown to.

    #[test]
    fn a_sink_wins_over_everything() {
        let path = PathBuf::from("notes.jsonl");
        assert_eq!(
            choose(Some(path.clone()), Some("off".into())),
            Choice::Sink(path.clone())
        );
        assert_eq!(choose(Some(path.clone()), None), Choice::Sink(path));
    }

    #[test]
    fn an_empty_sink_or_off_shows_nothing() {
        assert_eq!(choose(Some(PathBuf::new()), None), Choice::Off);
        assert_eq!(choose(None, Some(" OFF ".into())), Choice::Off);
        assert_eq!(choose(None, None), Choice::System);
        assert_eq!(choose(None, Some("on".into())), Choice::System);
    }

    #[test]
    fn the_sink_writes_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notes.jsonl");
        let sink = Sink(path.clone());
        let note = Note {
            title: "Needs you".into(),
            body: "s1 asks to run cargo test".into(),
            tag: Some("h7-s1".into()),
            urgency: Urgency::Critical,
            plugin: Some("notifications".into()),
        };
        sink.show(&note).unwrap();
        sink.show(&note).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["title"], "Needs you");
        assert_eq!(lines[0]["tag"], "h7-s1");
        assert_eq!(lines[0]["urgency"], "critical");
        assert_eq!(lines[0]["plugin"], "notifications");
        assert!(sink.describe().contains("notes.jsonl"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
    }

    #[test]
    fn notes_come_from_the_app_named_or_terminal() {
        assert_eq!(app(None), TERMINAL);
        assert_eq!(app(Some(" ".into())), TERMINAL);
        assert_eq!(app(Some("lol.adam.h7".into())), "lol.adam.h7");
    }

    #[test]
    fn off_says_why() {
        let err = Off.show(&Note::default()).unwrap_err();
        assert!(err.contains("off"), "{err}");
    }

    #[test]
    fn notes_are_tidied() {
        let note = Note {
            title: format!("a\u{7}b{}", "x".repeat(200)),
            body: "line\nnext\ttab\u{1b}[31m".into(),
            ..Note::default()
        }
        .tidy();
        assert_eq!(note.title.chars().count(), MAX_TITLE);
        assert!(note.title.starts_with("abx"));
        assert!(note.title.ends_with('…'));
        assert_eq!(note.body, "line\nnext\ttab[31m");
    }

    #[test]
    fn markup_is_escaped() {
        assert_eq!(
            escape_markup("<a href=\"x\">a & b</a>"),
            "&lt;a href=\"x\"&gt;a &amp; b&lt;/a&gt;"
        );
    }

    #[test]
    fn a_tag_keeps_the_id_of_its_last_note() {
        let mut ids = Ids::default();
        assert_eq!(ids.get("h7-s1"), None);
        ids.put("h7-s1", 4);
        ids.put("h7-s2", 5);
        assert_eq!(ids.get("h7-s1"), Some(4));
        // The note that replaced it may come back with a new id.
        ids.put("h7-s1", 9);
        assert_eq!(ids.get("h7-s1"), Some(9));
        assert_eq!(ids.order.len(), 2);
    }

    #[test]
    fn only_the_latest_tags_are_kept() {
        let mut ids = Ids::default();
        for i in 0..=TAGS_KEPT {
            ids.put(&format!("t{i}"), u32::try_from(i).unwrap());
        }
        assert_eq!(ids.get("t0"), None);
        assert_eq!(ids.get("t1"), Some(1));
        assert_eq!(ids.by_tag.len(), TAGS_KEPT);
        assert_eq!(ids.order.len(), TAGS_KEPT);
    }

    #[test]
    fn urgency_words() {
        assert_eq!(Urgency::parse("low"), Some(Urgency::Low));
        assert_eq!(Urgency::parse("critical"), Some(Urgency::Critical));
        assert_eq!(Urgency::parse("loud"), None);
    }
}
