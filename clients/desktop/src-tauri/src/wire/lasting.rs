//! What outlives the moment on a link, and so is asked again in a
//! system dialog, which the page cannot draw or press: a rule kept from an
//! answer beyond the thread, a folder trusted, an edited input, a plugin
//! installed, and the first words to a thread without approvals.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::{Map, Value};

use crate::dialogs::Question;
use crate::quote::{FOLDER, LINE, inline, quoted};

/// What a lasting answer starts with (server/threads approve.rs `ALWAYS`).
pub const ALWAYS: &str = "always:";

/// How much a dialog shows of an input, in characters, and of a name.
const ROOM: usize = 1000;
/// The same of the settings a folder proposes: each is on a line of its own.
const PACK: usize = 3000;
const NAME: usize = 60;

/// What the user said yes to in the system's dialogs that lasts as long as
/// the app, on every link: it outlives a reconnect.
#[derive(Debug, Default)]
pub struct Said {
    /// The threads without approvals the page may write to, by address.
    writes: Mutex<HashSet<String>>,
}

impl Said {
    fn writes(&self) -> MutexGuard<'_, HashSet<String>> {
        self.writes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn may_write(&self, thread: &str) -> bool {
        self.writes().contains(thread)
    }

    pub fn allow_writes(&self, thread: &str) {
        self.writes().insert(thread.to_owned());
    }

    /// `thread` has approvals again: a yes from before does not count.
    pub fn forget(&self, thread: &str) {
        self.writes().remove(thread);
    }
}

/// How a dialog names a thread: its title and its folder.
pub fn thread_named(title: &str, folder: &str) -> String {
    let mut out = quoted(title, FOLDER).text;
    if !folder.is_empty() {
        let _ = write!(out, "\n\nIn the folder\n{}", quoted(folder, FOLDER).text);
    }
    out
}

/// Asked before the first words to a thread without approvals. The yes
/// is for `thread` alone, until its mode changes or the app is closed.
pub fn no_approvals(thread: &str, named: &str) -> Question {
    Question {
        title: "Write to a thread without approvals?".into(),
        text: format!(
            "{named}\n\nIt is in bypass mode: the agent changes files and runs \
             commands without asking you, there and elsewhere on this machine. \
             You are asked this once, until the mode is changed or H7 is closed."
        ),
        yes: "Send".into(),
        about: format!("bypass {thread}"),
    }
}

/// A mode set for `thread` that asks less, `label` in the server's words.
pub fn mode(thread: &str, mode: &str, label: &str, named: &str) -> Question {
    let other = format!("Change the mode to {}?", inline(label, NAME));
    let (title, may) = match mode {
        "acceptEdits" => (
            "Accept edits without asking?",
            "The agent may then change files in that folder, and run some commands there, \
             without asking you.",
        ),
        "auto" => (
            "Turn on auto mode?",
            "Most of what the agent does, commands included, then runs without asking you.",
        ),
        _ => (
            other.as_str(),
            "The agent may then do more there without asking you.",
        ),
    };
    Question {
        title: title.into(),
        text: format!("{named}\n\n{may} It stays so there until the mode is changed."),
        yes: "Turn on".into(),
        about: format!("mode {thread} {mode}"),
    }
}

/// What a dialog calls the coding agent `id`.
pub fn provider_name(id: &str) -> String {
    match id {
        "claude" => "Claude Code".to_owned(),
        "codex" => "Codex".to_owned(),
        id => quoted(id, NAME).text,
    }
}

/// Another coding agent for `thread`: it gets the conversation, and only
/// the user ever changes it. `from` is empty when it is not known.
pub fn agent(thread: &str, from: &str, to: &str, named: &str) -> Question {
    let to_name = provider_name(to);
    let left = match from {
        "" => String::new(),
        from => format!(" {} no longer answers here.", provider_name(from)),
    };
    Question {
        title: format!("Go on with {to_name} in this chat?"),
        text: format!(
            "{named}\n\nYour next message sends this conversation to {to_name}, \
             which goes on with it.{left} It is the {to_name} account this chat used last, \
             else your main one. You can change back at any time."
        ),
        yes: "Change agent".into(),
        about: format!("agent {thread} {from} {to}"),
    }
}

/// What a stop's `about` starts with; the addresses of the chats it names
/// follow, one a line.
const STOP: &str = "h7 stop";

/// How many chats that would stop a dialog names.
const NAMED: usize = 12;

/// The server stopped: always asked. `working` are the chats that run a
/// turn or wait for an answer, each with its address and its title; with
/// `if_idle` the server itself runs on if there is one.
pub fn stop(working: &[(&str, &str)], if_idle: bool) -> Question {
    let mut text = String::new();
    if if_idle {
        text.push_str("It stops only if no chat is working.");
    } else if working.is_empty() {
        text.push_str("A chat that starts to work before you answer stops too.");
    } else {
        text.push_str("These chats are working or wait for your answer, and would stop:\n");
        for (_, title) in working.iter().take(NAMED) {
            let _ = writeln!(text, "│ {}", inline(title, NAME));
        }
        if working.len() > NAMED {
            let _ = writeln!(text, "and {} more", working.len() - NAMED);
        }
        text.push_str("\nWhat they did so far is kept.");
    }
    text.push_str(
        "\n\nEvery H7 window on this machine loses its connection, the terminal's too, \
         until a server is started again.",
    );
    let about = std::iter::once(STOP).chain(working.iter().map(|(address, _)| *address));
    Question {
        title: "Stop h7-server?".into(),
        text,
        yes: "Stop server".into(),
        about: about.collect::<Vec<_>>().join("\n"),
    }
}

/// Whether a yes to what `said` was about holds for what is asked `now`:
/// the same, or a stop of no other chats than those that were named.
pub fn holds(said: &str, now: &str) -> bool {
    let chats = |about: &str| -> Option<HashSet<String>> {
        let mut lines = about.lines();
        (lines.next() == Some(STOP)).then(|| lines.map(str::to_owned).collect())
    };
    match (chats(said), chats(now)) {
        (Some(said), Some(now)) => now.is_subset(&said),
        _ => said == now,
    }
}

/// An answer `said` to the thread's prompt `question` that keeps a rule:
/// for the thread as the page says, beyond it only if the user says so in
/// the dialog too. None when it asks nothing more.
pub fn always(
    prompt: &str,
    question: &str,
    said: &str,
    named: &str,
) -> Result<Option<Question>, String> {
    let place = match said.get(ALWAYS.len()..).unwrap_or_default() {
        "session" => return Ok(None),
        "folder" => "in every thread of this folder",
        "global" => "in every folder",
        _ => return Err("\"don't ask again\" is not offered so for this".into()),
    };
    let asked = quoted(question, ROOM);
    let mut text = format!(
        "From now on this runs without asking, {place}. Now it is for\n{}",
        asked.text
    );
    text.push_str(COVERS);
    let _ = write!(text, "\n\nIn the thread\n{named}");
    if asked.cut {
        text.push_str(NOT_ALL);
    }
    Ok(Some(Question {
        title: "Allow this without asking again?".into(),
        text,
        yes: "Always allow".into(),
        about: format!("{prompt}\n{said}\n{question}"),
    }))
}

/// What a rule is wider than, in the server's terms
/// (server/threads approval/rules.rs `for_request`).
const COVERS: &str = "\n\nIt covers more than this one: the command with any arguments, \
                      the tool on any file in the same folder or below it, or on any \
                      page of the same site.";

const NOT_ALL: &str = "\n\nNot all of it is shown here.";

/// The server's question whether to trust a folder, answered yes.
/// h7-server asks none yet; one that does is asked again here.
pub fn trust(prompt: &str, question: &str, said: &str) -> Option<Question> {
    if said != "Trust this folder" || !question.starts_with("Trust ") {
        return None;
    }
    Some(Question {
        title: "Trust this folder?".into(),
        text: format!(
            "{}\n\nIt stays trusted from now on.",
            quoted(question, ROOM).text
        ),
        yes: "Trust folder".into(),
        about: format!("{prompt}\n{said}\n{question}"),
    })
}

/// A plugin's install prompt answered yes (server/plugins/host consent.rs).
pub fn install(prompt: &str, question: &str) -> Question {
    Question {
        title: "Install this plugin?".into(),
        text: format!(
            "{}\n\nIts code then runs in H7 with what it asks for, from now on.",
            quoted(question, ROOM).text
        ),
        yes: "Install".into(),
        about: format!("{prompt}\ninstall\n{question}"),
    }
}

/// Settings a folder proposes, `taken` in the server's words, accepted: the
/// server records it for the folder (server/plugins/host folders.rs).
pub fn pack(prompt: &str, question: &str, taken: &[String]) -> Question {
    let list = quoted(&taken.join("\n"), PACK);
    let mut text = format!(
        "{}\n\nYou accept\n{}\n\nThey hold in this folder from now on.",
        quoted(question, ROOM).text,
        list.text
    );
    if list.cut {
        text.push_str(NOT_ALL);
    }
    Question {
        title: "Use these settings of the folder?".into(),
        text,
        yes: "Use them".into(),
        about: format!("{prompt}\npack\n{question}\n{}", taken.join("\n")),
    }
}

/// A default plugin's first need of a consent answered yes: the server
/// records it (server/plugins/host first_use.rs).
pub fn consent(prompt: &str, question: &str) -> Question {
    Question {
        title: "Allow this plugin?".into(),
        text: format!(
            "{}\n\nIt stays allowed from now on.",
            quoted(question, ROOM).text
        ),
        yes: "Allow".into(),
        about: format!("{prompt}\nallow\n{question}"),
    }
}

/// An approval of `tool` whose input `was` the page edited to `now`, both
/// JSON. None when nothing changed.
pub fn edited(tool: &str, was: &str, now: &str, named: &str) -> Result<Option<Question>, String> {
    let (Ok(old), Ok(new)) = (
        serde_json::from_str::<Value>(was),
        serde_json::from_str::<Value>(now),
    ) else {
        return Err("an edited input is JSON".into());
    };
    if old == new {
        return Ok(None);
    }
    let (Some(old), Some(new)) = (old.as_object(), new.as_object()) else {
        return Err("an edited input has named fields".into());
    };
    // The page writes the names too: a new one could say anything.
    if !new.keys().all(|name| old.contains_key(name)) {
        return Err("an edit changes only the fields that were asked for".into());
    }
    let shown = changes(old, new).ok_or("the edited input changes more than can be shown")?;
    let mut text = format!(
        "This is not what was asked for: it was edited in the app. {} would run with\n{shown}",
        inline(tool, NAME),
    );
    let _ = write!(text, "\n\nIn the thread\n{named}");
    Ok(Some(Question {
        title: "Run this edited input?".into(),
        text,
        yes: "Run edited".into(),
        about: format!("{tool}\n{was}\n{now}"),
    }))
}

/// The fields of `new` that differ from `old`, each under its name, and
/// those taken out; none if they cannot all be shown whole.
fn changes(old: &Map<String, Value>, new: &Map<String, Value>) -> Option<String> {
    let (mut lines, mut room) = (Vec::new(), ROOM);
    for (name, value) in new {
        if old.get(name) == Some(value) {
            continue;
        }
        let value = match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let name = inline(name, NAME);
        let shown = quoted(&value, room.checked_sub(name.chars().count() + LINE)?);
        if shown.cut {
            return None;
        }
        let breaks = shown.text.matches('\n').count() + 2;
        room =
            room.checked_sub(shown.text.chars().count() + name.chars().count() + breaks * LINE)?;
        lines.push(format!("{name} (changed):\n{}", shown.text));
    }
    let gone: Vec<String> = (old.keys())
        .filter(|name| !new.contains_key(*name))
        .map(|name| inline(name, NAME))
        .collect();
    if !gone.is_empty() {
        lines.push(format!("Taken out: {}", gone.join(", ")));
    }
    if lines.len() < new.len() + usize::from(!gone.is_empty()) {
        lines.push("The other fields are as asked.".into());
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_rule_for_the_thread_asks_nothing_more_and_beyond_it_asks() {
        let ask = |said: &str| always("p", "Bash: ls", said, "t");
        assert_eq!(ask("always:session"), Ok(None));
        let folder = ask("always:folder").unwrap().unwrap();
        assert!(folder.text.contains("in every thread of this folder"));
        assert!(folder.text.contains("│ Bash: ls"));
        assert!(folder.text.contains("with any arguments"));
        assert!(
            ask("always:global")
                .unwrap()
                .unwrap()
                .text
                .contains("in every folder")
        );
        assert!(ask("always:anywhere").is_err());
        // Another answer is another yes.
        assert_ne!(folder.about, ask("always:global").unwrap().unwrap().about);
    }

    #[test]
    fn an_edit_shows_what_changed_and_only_names_the_server_asked_for() {
        let was = r#"{"command":"ls","description":"list"}"#;
        assert_eq!(edited("Bash", was, was, "t"), Ok(None));
        let asked = edited(
            "Bash",
            was,
            r#"{"command":"rm -rf /","description":"list"}"#,
            "t",
        )
        .unwrap()
        .unwrap();
        assert!(asked.text.contains("command (changed):\n│ rm -rf /"));
        assert!(!asked.text.contains("description (changed)"));
        let gone = edited("Bash", was, r#"{"command":"ls"}"#, "t")
            .unwrap()
            .unwrap();
        assert!(gone.text.contains("Taken out: description"));
        assert!(edited("Bash", was, r#"{"command":"ls","env":"x"}"#, "t").is_err());
        assert!(edited("Bash", was, "[1]", "t").is_err());
        let long = format!(
            r#"{{"command":"{}","description":"list"}}"#,
            "x".repeat(5000)
        );
        let err = edited("Bash", was, &long, "t").unwrap_err();
        assert!(err.contains("more than can be shown"));
    }

    #[test]
    fn only_a_yes_to_trust_or_install_is_asked() {
        assert!(trust("p", "Trust /w? Its settings run hooks", "Trust this folder").is_some());
        assert!(trust("p", "Trust /w? Its settings run hooks", "Not now").is_none());
        assert!(trust("p", "Delete /w?", "Trust this folder").is_none());
        assert!(
            install("p", "Install notes 1.0?")
                .text
                .contains("│ Install notes 1.0?")
        );
    }

    #[test]
    fn a_stop_names_the_chats_and_its_yes_holds_for_no_others() {
        let (one, two) = (("h7://a/b/thread/1", "one"), ("h7://a/b/thread/2", "two"));
        let asked = stop(&[one, two], false);
        assert!(asked.text.contains("│ one\n│ two\n"));
        assert!(asked.text.contains("the terminal's too"));
        // One is done by now: fine. Another works: asked again.
        assert!(holds(&asked.about, &stop(&[one], false).about));
        assert!(holds(&asked.about, &stop(&[], false).about));
        assert!(!holds(&stop(&[one], false).about, &asked.about));
        assert!(holds("mode t auto", "mode t auto"));
        assert!(!holds("mode t auto", "mode t plan"));
        assert!(!holds(&asked.about, "mode t auto"));
        let many: Vec<_> = (0..20).map(|_| one).collect();
        assert!(stop(&many, false).text.contains("and 8 more"));
    }

    #[test]
    fn a_yes_to_write_without_approvals_lasts_until_forgotten() {
        let said = Said::default();
        assert!(!said.may_write("t"));
        said.allow_writes("t");
        assert!(said.may_write("t"));
        said.forget("t");
        assert!(!said.may_write("t"));
    }
}
