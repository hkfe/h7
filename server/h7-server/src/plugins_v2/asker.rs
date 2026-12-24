//! The install and update prompt, drawn by core (spec 4.5 and 9.5): the
//! [`Asker`] of the Plugins manage host.
//!
//! An install, and an update that adds a permission, wait at
//! "confirming" while the user answers. The question goes to every
//! window as a pick-list (`UiPiece::Pick`): the client draws it itself,
//! over any plugin screen (the `/plugins` manager's included), and no
//! plugin code runs in that path. Its words come from the prompt
//! ([`crate::pkg::prompt`]), so they say what the build declares, not
//! what the plugin that called says.
//!
//! The first answer from any window counts; the pick then closes in every
//! window (`UiPiece::Answered`). Esc, a closed window, or no answer in
//! [`ANSWER_WAIT`] is a no: nothing is installed.
//!
//! A window answers with `ui.reply`; [`answer`] takes the replies to the
//! picks shown here, before the v1 scripts' picks are looked up.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{LazyLock, Mutex, Weak};
use std::time::{Duration, Instant};

use h7_protocol::{PickOption, ServerMessage, UiPiece, caps};

use super::Inner;
use crate::hub::Hub;
use crate::pkg::keys::Tier;
use crate::pkg::prompt::{Change, Kind, Line, Part, Prompt, Sensitivity};
use crate::services::plugins::Asker;

/// How long a prompt waits for an answer before it counts as a no.
pub const ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);
/// How often a waiting prompt checks that a window that shows it is open.
const CHECK_EVERY: Duration = Duration::from_millis(500);
/// The `ui_id` prefix of these picks.
const PREFIX: &str = "plugins.consent.";

/// The picks waiting for an answer, by `ui_id`, server-wide.
static OPEN: LazyLock<Mutex<BTreeMap<String, mpsc::Sender<Option<u64>>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static NEXT: AtomicU64 = AtomicU64::new(1);

fn open() -> std::sync::MutexGuard<'static, BTreeMap<String, mpsc::Sender<Option<u64>>>> {
    OPEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// A window's reply to pick `ui_id`: true when it was one of these picks
/// (answered now, or already answered elsewhere), false for any other.
pub fn answer(ui_id: &str, value: Option<u64>) -> bool {
    if !ui_id.starts_with(PREFIX) {
        return false;
    }
    if let Some(waiting) = open().remove(ui_id) {
        let _ = waiting.send(value);
    }
    true
}

/// Asks in the hub's windows.
pub(super) struct HubAsker(pub(super) Weak<Inner>);

impl HubAsker {
    fn hub(&self) -> Option<std::sync::Arc<Hub>> {
        self.0.upgrade()?.hub.upgrade()
    }
}

/// The windows that can draw the prompt: real windows of plugin API v2.
fn windows(hub: &Hub) -> Vec<u64> {
    (hub.clients().into_iter())
        .filter(|c| c.window && c.caps.iter().any(|cap| cap == caps::VIEW))
        .map(|c| c.conn)
        .collect()
}

impl Asker for HubAsker {
    fn can_ask(&self) -> bool {
        self.hub().is_some_and(|hub| !windows(&hub).is_empty())
    }

    fn ask(&self, prompt: &Prompt) -> bool {
        let Some(hub) = self.hub() else {
            return false;
        };
        let shown = windows(&hub);
        if shown.is_empty() {
            return false;
        }
        let ui_id = format!("{PREFIX}{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = mpsc::channel();
        open().insert(ui_id.clone(), tx);
        let piece = pick(prompt);
        for &conn in &shown {
            hub.send_with_cap(conn, caps::VIEW, ui(&ui_id, piece.clone()));
        }
        let still_open = || {
            let now = windows(&hub);
            shown.iter().any(|conn| now.contains(conn))
        };
        let answer = wait(&rx, ANSWER_WAIT, CHECK_EVERY, still_open);
        open().remove(&ui_id);
        let answered = UiPiece::Answered {
            ui_id: ui_id.clone(),
        };
        for conn in windows(&hub) {
            hub.send_with_cap(conn, caps::VIEW, ui(&ui_id, answered.clone()));
        }
        answer == Some(0)
    }
}

fn ui(ui_id: &str, piece: UiPiece) -> ServerMessage {
    ServerMessage::Ui {
        ui_id: ui_id.to_string(),
        session_id: None,
        piece,
    }
}

/// The answer from `rx`: the chosen option, or None for esc, for no
/// answer within `limit`, or once `open` says no window shows the pick.
fn wait(
    rx: &mpsc::Receiver<Option<u64>>,
    limit: Duration,
    every: Duration,
    open: impl Fn() -> bool,
) -> Option<u64> {
    let start = Instant::now();
    loop {
        let left = limit.saturating_sub(start.elapsed());
        if left.is_zero() {
            return None;
        }
        match rx.recv_timeout(every.min(left)) {
            Ok(value) => return value,
            Err(RecvTimeoutError::Disconnected) => return None,
            Err(RecvTimeoutError::Timeout) if !open() => return None,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// The pick for `prompt`: the question with every line it lists, then
/// yes (option 0) and no.
pub fn pick(prompt: &Prompt) -> UiPiece {
    let (verb, yes) = match prompt.kind {
        Kind::Install => ("Install", "and allow what it asks for"),
        Kind::Update => ("Update", "and allow what is new"),
    };
    UiPiece::Pick {
        title: title(prompt),
        options: vec![
            PickOption {
                label: verb.to_string(),
                description: Some(yes.to_string()),
                current: None,
            },
            PickOption {
                label: "Cancel".to_string(),
                description: Some("change nothing".to_string()),
                current: None,
            },
        ],
    }
}

/// The question on one line, as a pick's title: a client drops line
/// breaks and wraps a long title in full above the options.
pub fn title(prompt: &Prompt) -> String {
    let mut out: Vec<String> = Vec::new();
    for (i, part) in prompt.parts.iter().enumerate() {
        let first = prompt.parts.first().map(|p| p.name.as_str());
        out.push(head(prompt.kind, part, i == 0, first.unwrap_or_default()));
        let marks = part.from.is_some();
        for line in &part.lines {
            out.push(said(line, marks));
        }
        if marks && !part.lines.iter().any(|l| l.change == Change::Added) {
            out.push("No new permissions.".to_string());
        } else if part.lines.is_empty() {
            out.push("Asks for nothing.".to_string());
        }
        if !part.read_only.is_empty() {
            out.push(format!(
                "Read-only tools: {} (still asked each time).",
                part.read_only.join(", ")
            ));
        }
    }
    out.join("  ")
}

fn head(kind: Kind, part: &Part, first: bool, asked: &str) -> String {
    let tier = match part.tier {
        Some(Tier::Official) => "Official",
        Some(Tier::Verified) => "Verified",
        Some(Tier::Community) => "Community",
        None => "unverified: not from the registry",
    };
    let version = match &part.from {
        Some(from) => format!("{from} → {}", part.version),
        None => part.version.to_string(),
    };
    if first {
        let verb = match kind {
            Kind::Install => "Install",
            Kind::Update => "Update",
        };
        return format!("{verb} {} {version} ({tier})?", part.name);
    }
    let verb = if part.from.is_some() {
        "updates"
    } else {
        "installs"
    };
    format!("Also {verb} {} {version} ({tier}), for {asked}:", part.name)
}

/// One line of the prompt: "+ Net: Talks to api.example.com (why: ...)."
fn said(line: &Line, marks: bool) -> String {
    let mark = match (marks, line.change) {
        (false, _) | (true, Change::Same) => "",
        (true, Change::Added) => "+ ",
        (true, Change::Removed) => "− ",
    };
    let name = match (line.service.as_str(), line.sensitivity) {
        ("", _) => "Basic".to_string(),
        (s, Sensitivity::Powerful) => format!("{s} (powerful)"),
        (s, _) => s.to_string(),
    };
    let mut text = format!("{mark}{name}: {}", line.rows.join("; "));
    if let Some(why) = &line.why {
        // Already escaped when the grants were parsed.
        text.push_str(&format!(" (why: \"{why}\")"));
    }
    if !text.ends_with('.') {
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use semver::Version;

    fn line(service: &str, rows: &[&str], change: Change, sensitivity: Sensitivity) -> Line {
        Line {
            service: service.to_string(),
            rows: rows.iter().map(|r| r.to_string()).collect(),
            why: None,
            sensitivity,
            change,
        }
    }

    fn update(lines: Vec<Line>) -> Prompt {
        Prompt {
            kind: Kind::Update,
            parts: vec![Part {
                name: "discord".into(),
                version: Version::new(0, 6, 0),
                from: Some(Version::new(0, 5, 0)),
                tier: Some(Tier::Official),
                explicit: true,
                lines,
                read_only: Vec::new(),
            }],
            needed: true,
            asked: Vec::new(),
        }
    }

    // parity: P-MANAGER-04
    #[test]
    fn an_update_says_what_it_adds_and_removes() {
        let mut net = line(
            "Net",
            &["Talks to api.discord.com"],
            Change::Added,
            Sensitivity::Sensitive,
        );
        net.why = Some("shows what you do".into());
        let prompt = update(vec![
            line("", &["Draws UI"], Change::Same, Sensitivity::Basic),
            net,
            line(
                "Exec",
                &["Runs git"],
                Change::Removed,
                Sensitivity::Powerful,
            ),
        ]);
        assert_eq!(
            title(&prompt),
            "Update discord 0.5.0 → 0.6.0 (Official)?  Basic: Draws UI.  \
             + Net: Talks to api.discord.com (why: \"shows what you do\").  \
             − Exec (powerful): Runs git."
        );
        let UiPiece::Pick { options, .. } = pick(&prompt) else {
            panic!("not a pick");
        };
        assert_eq!(options[0].label, "Update");
        assert_eq!(options[1].label, "Cancel");
    }

    #[test]
    fn an_install_lists_every_line_unmarked() {
        let mut prompt = update(vec![line(
            "Git",
            &["Reads the git status", "Reads branches"],
            Change::Same,
            Sensitivity::Sensitive,
        )]);
        prompt.kind = Kind::Install;
        prompt.parts[0].from = None;
        prompt.parts[0].tier = None;
        assert_eq!(
            title(&prompt),
            "Install discord 0.6.0 (unverified: not from the registry)?  \
             Git: Reads the git status; Reads branches."
        );
    }

    #[test]
    fn only_the_first_option_is_a_yes() {
        let (tx, rx) = mpsc::channel();
        tx.send(Some(1)).unwrap();
        assert_eq!(wait(&rx, ANSWER_WAIT, CHECK_EVERY, || true), Some(1));
        tx.send(None).unwrap();
        assert_eq!(wait(&rx, ANSWER_WAIT, CHECK_EVERY, || true), None);
    }

    #[test]
    fn a_reply_reaches_the_pick_it_answers() {
        let (tx, rx) = mpsc::channel();
        let ui_id = format!("{PREFIX}test-{}", NEXT.fetch_add(1, Ordering::Relaxed));
        open().insert(ui_id.clone(), tx);
        assert!(answer(&ui_id, Some(0)));
        assert_eq!(rx.try_recv().unwrap(), Some(0));
        // Answered already (in another window): still ours, nothing waits.
        assert!(answer(&ui_id, Some(0)));
        // A v1 script's pick is not.
        assert!(!answer("ui-7", Some(0)));
    }

    #[test]
    fn no_window_left_or_no_answer_in_time_is_a_no() {
        let (_tx, rx) = mpsc::channel();
        let gone = wait(&rx, ANSWER_WAIT, Duration::from_millis(5), || false);
        assert_eq!(gone, None);
        let late = wait(
            &rx,
            Duration::from_millis(20),
            Duration::from_millis(5),
            || true,
        );
        assert_eq!(late, None);
    }

    fn hub(home: &std::path::Path) -> std::sync::Arc<Hub> {
        let h7 = home.join("h7");
        std::fs::create_dir_all(&h7).unwrap();
        let core = h7_core::Core::new(
            h7.clone(),
            home.join("claude"),
            std::sync::Arc::new(crate::backends::Drivers),
        )
        .unwrap();
        Hub::new(
            core,
            &crate::kept::Held::default(),
            h7_lua::StoreBook::new(&h7),
        )
    }

    /// The `ui_id` of the first pick in `lines`, waiting for it.
    fn pick_in(lines: &mut crate::conn::testing::Lines) -> (String, serde_json::Value) {
        for _ in 0..500 {
            for m in lines.take() {
                if m["piece"]["kind"] == "pick" {
                    return (m["ui_id"].as_str().unwrap().to_string(), m);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no pick was shown");
    }

    // parity: P-MANAGER-04
    #[test]
    fn a_window_draws_the_prompt_and_its_yes_allows_it() {
        let home = tempfile::tempdir().unwrap();
        let hub = hub(home.path());
        let asker = HubAsker(std::sync::Arc::downgrade(&hub.plugins_v2.inner));
        // No window: nothing can ask, so such a change is declined.
        assert!(!asker.can_ask());
        let view = serde_json::json!({"components":["Text"]});
        let (window, mut lines) = crate::conn::testing::window(1, &["view"], view);
        hub.greet(&window);
        assert!(asker.can_ask());
        let prompt = update(vec![line(
            "Net",
            &["Talks to api.discord.com"],
            Change::Added,
            Sensitivity::Sensitive,
        )]);
        let asked = prompt.clone();
        let asker = std::sync::Arc::new(asker);
        let waiting = std::sync::Arc::clone(&asker);
        let yes = std::thread::spawn(move || waiting.ask(&asked));
        let (ui_id, shown) = pick_in(&mut lines);
        assert!(ui_id.starts_with(PREFIX));
        assert_eq!(
            shown["piece"]["title"],
            "Update discord 0.5.0 → 0.6.0 (Official)?  + Net: Talks to api.discord.com."
        );
        assert!(answer(&ui_id, Some(0)));
        assert!(yes.join().unwrap());
        // It closes in every window.
        let closed = (lines.take().into_iter())
            .any(|m| m["piece"]["kind"] == "answered" && m["piece"]["ui_id"] == ui_id.as_str());
        assert!(closed);
        // Esc (no value) and Cancel are a no.
        for reply in [None, Some(1)] {
            let (waiting, asked) = (std::sync::Arc::clone(&asker), prompt.clone());
            let no = std::thread::spawn(move || waiting.ask(&asked));
            let (ui_id, _) = pick_in(&mut lines);
            assert!(answer(&ui_id, reply));
            assert!(!no.join().unwrap());
        }
        // The window closes while it asks: a no, without waiting it out.
        let (waiting, asked) = (std::sync::Arc::clone(&asker), prompt.clone());
        let gone = std::thread::spawn(move || waiting.ask(&asked));
        pick_in(&mut lines);
        window.leave();
        hub.disconnect(1);
        assert!(!gone.join().unwrap());
    }
}
