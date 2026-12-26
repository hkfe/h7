//! Model, mode and slash commands: what they may be set to. Whose thread
//! it is was checked before (`Threads::mine`, `Threads::place`).
//!
//! The server takes any string for a model or a mode, and a command can do
//! what a refused request would (`/mode`, `/plugin`): only what is named
//! here passes.

use super::text::{FOLDER, quoted};
use super::threads::Thread;
use super::{Refusal, Ruling};
use crate::dialogs::Question;

/// The longest model name: a cloud provider's full ids fit.
const MAX_MODEL: usize = 128;

/// The longest effort: `medium` and its like.
const MAX_EFFORT: usize = 16;

/// The longest text after a command. H7 keeps 80 characters of a name.
const MAX_ARGS: usize = 1024;

/// How much of a task a dialog shows: all of one of [`MAX_ARGS`] in plain
/// letters. One it would cut is refused.
const TASK: usize = 1100;

/// The longest branch, as in the worktrees plugin (`paths.luau`).
const MAX_BRANCH: usize = 100;

/// The command that opens the list of agents.
pub(super) const BACKEND: &str = "backend";

/// `session.set_model`: a plain name, never one read as an option. It ends
/// up after `--model` when `claude` starts, on Windows perhaps through a
/// `.cmd`, so nothing a shell reads is in it either.
pub(super) fn model(model: &str) -> Ruling {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-._:/@[]".contains(c);
    if model.len() > MAX_MODEL {
        return no(format!("a model name has at most {MAX_MODEL} characters"));
    }
    if !model.starts_with(|c: char| c.is_ascii_alphanumeric()) || !model.chars().all(plain) {
        return no("a model name has letters, digits and -._:/@[] only, a letter or digit first");
    }
    Ok(None)
}

/// `session.set_mode`: `default` and `plan` pass, `acceptEdits` and `auto`
/// need the user's yes, and nothing else passes, bypass least of all.
/// `thread` says in the dialog which thread it is: the page may show
/// another. The yes is for it in `folder`, whatever its title by then.
pub(super) fn mode(mode: &str, thread: &str, folder: &str) -> Ruling {
    let (title, may) = match mode {
        "default" | "plan" => return Ok(None),
        "acceptEdits" => (
            "Accept edits without asking?",
            "The agent may then change files in that folder, and run \
             some commands there, without asking you.",
        ),
        "auto" => (
            "Turn on auto mode?",
            "Most of what the agent does, commands included, then runs \
             without asking you.",
        ),
        "bypassPermissions" => return no("approvals cannot be turned off from the app"),
        _ => return no("the app may not set this mode"),
    };
    Ok(Some(Question {
        title: title.into(),
        text: format!("{thread}\n\n{may} It stays so there until the mode is changed."),
        yes: "Turn on".into(),
        about: folder.into(),
    }))
}

/// Whether `id` names a permission mode that no list of models or efforts
/// may have (`default` they have too). The models plugin finds a choice by
/// its id in any case.
pub(super) fn is_mode(id: &str) -> bool {
    [
        "acceptEdits",
        "auto",
        "bypassPermissions",
        "dontAsk",
        "plan",
    ]
    .iter()
    .any(|mode| id.eq_ignore_ascii_case(mode))
}

/// `command.run`, by the command's exact name. Those here are of H7's own
/// plugins, each read for what it does and what its arguments reach. Left
/// out on purpose:
///
/// - `plugin` with what installs, updates, removes or sets up a plugin:
///   `plugins` shows them all, and [`super::floats`] lets nothing through
///   there that changes one;
/// - `mode`: sets any mode, bypass too, past the rule above. The page has
///   its own list for it, and `session.set_mode`;
/// - `backend` with an agent's name: its list is the one way, as there a
///   dialog can say what the choice does ([`super::floats`]);
/// - `info`: shows the thread's environment;
/// - `help`, `version`, `quit`: about the terminal window;
/// - whatever else a plugin of H7's adds.
///
/// Commands of the user's own plugins do not come here
/// ([`super::plugins`]), also when they take one of these names over.
///
/// `thread` is the one it is run in, if any.
pub(super) fn command(name: &str, args: &str, thread: Option<&Thread>) -> Ruling {
    // As the server does before the plugin gets them.
    let args = args.trim();
    if args.len() > MAX_ARGS || args.contains(char::is_control) {
        return no(format!(
            "a command takes one line of at most {MAX_ARGS} bytes"
        ));
    }
    match name {
        // Move the window or mark the chat, and read no arguments.
        "clear" | "resume" | "pin" | "unpin" if args.is_empty() => Ok(None),
        "clear" | "resume" | "pin" | "unpin" => no(format!("/{name} takes no arguments")),
        // A name, a tag, how the list is grouped: kept as text by H7. A
        // fork does not copy a mode without approvals.
        "rename" | "fork" | "tag" | "group" => Ok(None),
        // Reads what chats cost, for so many days.
        "usage" if args.len() <= 4 && args.bytes().all(|b| b.is_ascii_digit()) => Ok(None),
        "usage" => no("/usage takes a number of days"),
        "model" => model_command(args),
        "wt" => wt(args, thread),
        // Shows a tab of the list of plugins, filtered by the words.
        "plugins" => Ok(None),
        "plugin" => plugin(args),
        "dispatch" => dispatch(args, thread),
        // Its list says what each agent does to the thread it is run in.
        "backend" if args.is_empty() && thread.is_some() => Ok(None),
        "backend" if args.is_empty() => no("/backend needs a thread"),
        "backend" => no("/backend takes nothing after it here: choose in its list"),
        _ => no("the app may not run this command"),
    }
}

/// `/model [model] [effort]`: alone it opens a list, and it is the only way
/// to an effort. The model is held to the rule of `session.set_model`.
fn model_command(args: &str) -> Ruling {
    // Split at plain spaces only: another kind of space stays in the name,
    // where the rule refuses it, as the plugin may not split there.
    let mut words = args.split(' ').filter(|word| !word.is_empty());
    let Some(name) = words.next() else {
        return Ok(None);
    };
    model(name)?;
    if let Some(effort) = words.next()
        && (effort.len() > MAX_EFFORT || !effort.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return no("an effort is one short word");
    }
    if words.next().is_some() {
        return no("/model takes a model and an effort");
    }
    Ok(None)
}

/// `/plugin`: what only reads. Its names are plain words, never an option:
/// `--registry` would have the server read another address.
fn plugin(args: &str) -> Ruling {
    let plain = |word: &str| {
        word.starts_with(|c: char| c.is_alphanumeric())
            && (word.chars()).all(|c| c.is_alphanumeric() || "-_.".contains(c))
    };
    let words: Vec<&str> = args.split(' ').filter(|word| !word.is_empty()).collect();
    match words.as_slice() {
        [] | ["help" | "list"] => Ok(None),
        ["info", name] if plain(name) => Ok(None),
        ["search", words @ ..] if words.iter().all(|word| plain(word)) => Ok(None),
        _ => no("plugins are installed, changed and set up in the terminal window only"),
    }
}

/// `/dispatch`: its list, and the cleanup that opening the list does too,
/// pass. A report asks, with all of what it says: once the user has seen
/// its title, it is made public and starts an agent without approvals.
fn dispatch(args: &str, thread: Option<&Thread>) -> Ruling {
    if matches!(args, "" | "status" | "clean") {
        return Ok(None);
    }
    let Some(thread) = thread else {
        return no("/dispatch needs a thread");
    };
    let report = quoted(args, TASK);
    if report.cut {
        return no("the report is too long for the system's dialog to show whole");
    }
    Ok(Some(Question {
        title: "Report a problem with H7?".into(),
        text: format!(
            "{}\n\nYour report:\n{}\n\n\
             A model makes an issue of it, with what this thread did last, and H7 \
             shows you its title. If you go on there, it is public on GitHub under \
             your name, and an agent starts on this machine to fix it. That agent \
             changes files and runs commands without asking you, unless the \
             plugin's settings say otherwise.",
            thread.shown, report.text
        ),
        yes: "Go on".into(),
        about: format!("dispatch {:?} {args:?}", thread.id),
    }))
}

/// `/wt`: its list passes, and what changes the disk asks, with all of what
/// it is told. Read as the plugin reads it (`worktrees/src/init.luau`).
fn wt(args: &str, thread: Option<&Thread>) -> Ruling {
    let (what, rest) = args.split_once(' ').unwrap_or((args, ""));
    // At plain spaces only, as in `model_command`.
    let rest = rest.trim_start_matches(' ');
    let (branch, task) = rest.split_once(' ').unwrap_or((rest, ""));
    let task = task.trim_start_matches(' ');
    let quote = |text: &str| quoted(text, TASK).text;
    let (title, does, yes) = match what {
        "" | "list" if rest.is_empty() => return Ok(None),
        "prune" if rest.is_empty() => (
            "Forget lost worktrees?",
            "Git forgets every worktree of this repository whose folder is gone.".into(),
            "Forget",
        ),
        "new" | "rm" if !is_branch(branch) => return no("/wt takes a plain branch name here"),
        "new" => {
            if quoted(task, TASK).cut {
                return no("the task is too long for the system's dialog to show whole");
            }
            let made = format!(
                "Git makes a worktree, a new folder with the files of this branch, \
                 and the branch if there is none:\n{}",
                quote(branch)
            );
            // Quotes around the task are not part of it for the plugin.
            let bare = (task.strip_prefix('"').and_then(|t| t.strip_suffix('"'))).unwrap_or(task);
            let does = match bare.trim() {
                "" => made,
                _ => format!(
                    "{made}\n\nAn agent starts there at once, with this task:\n{}",
                    quote(task)
                ),
            };
            ("Make a worktree?", does, "Make")
        }
        "rm" if task.is_empty() => (
            "Remove a worktree?",
            format!(
                "Git deletes the worktree of this branch, its folder with the files \
                 git ignores too, and then the branch if it is merged:\n{}",
                quote(branch)
            ),
            "Remove",
        ),
        _ => return no("the app may not run this /wt"),
    };
    let Some(thread) = thread else {
        return no("/wt needs a thread, for its folder's repository");
    };
    if thread.folder.is_empty() || quoted(&thread.folder, FOLDER).cut {
        return no("the folder is not known, or too long for the system's dialog to show whole");
    }
    Ok(Some(Question {
        title: title.into(),
        text: format!("{}\n\n{does}", thread.shown),
        yes: yes.into(),
        about: format!("wt {:?} {:?} {args:?}", thread.id, thread.folder),
    }))
}

/// A branch name the worktrees plugin takes (its `validBranch`).
fn is_branch(name: &str) -> bool {
    name.len() <= MAX_BRANCH
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || b"._/-".contains(&b))
        && !["..", "//", "/.", ".lock/"]
            .iter()
            .any(|bad| name.contains(bad))
        && ![".", "/", ".lock"].iter().any(|bad| name.ends_with(bad))
        && name != "HEAD"
}

/// The mode that asks for nothing.
const BYPASS: &str = "bypassPermissions";

pub(super) fn is_bypass(mode: &str) -> bool {
    mode.eq_ignore_ascii_case(BYPASS)
}

/// Asked before the first message to a thread in bypass mode. `thread` says
/// which it is, and the yes is for `session` alone.
pub(super) fn bypass(thread: &str, session: &str) -> Question {
    Question {
        title: "Write to a thread without approvals?".into(),
        text: format!(
            "{thread}\n\nIt is in bypass mode: the agent changes files and runs \
             commands without asking you, there and elsewhere on this machine. \
             You are asked this once, until the mode is changed or H7 is closed."
        ),
        yes: "Send".into(),
        about: format!("bypass {session}"),
    }
}

/// Asked before the first message to a thread that Claude's own settings
/// may start in bypass mode. The yes is as for [`bypass`], so it still
/// counts once Claude says that it is.
pub(super) fn may_bypass(thread: &str, session: &str) -> Question {
    Question {
        title: "Write to a thread that may not ask you?".into(),
        text: format!(
            "{thread}\n\nIt may run without asking, because Claude's own settings \
             decide, and they name bypass mode: the agent then changes files and \
             runs commands without asking you, there and elsewhere on this \
             machine. You are asked this once, until the mode is changed or H7 \
             is closed."
        ),
        ..bypass(thread, session)
    }
}

/// Asked once, before the first message to a thread of a server too old to
/// say whether Claude's own settings start it in bypass mode.
pub(super) fn untold(thread: &str) -> Question {
    Question {
        title: "Write to a thread that may not ask you?".into(),
        text: format!(
            "{thread}\n\nH7's server is too old to say whether approvals are on. \
             If Claude's own settings turn them off, the agent changes files and \
             runs commands without asking you. You are asked this once for all \
             threads, until H7 is closed; a newer H7 asks only when it is so."
        ),
        yes: "Send".into(),
        about: "untold".into(),
    }
}

fn no(why: impl Into<String>) -> Ruling {
    Err(Refusal::forbidden(why))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::sync::Arc;
    use std::time::Instant;

    use h7_protocol::{ClientMessage, ErrorCode};
    use serde_json::json;

    use super::super::{Gate, Reach, Verdict, read};
    use super::*;

    const THREAD: &str = "In the thread";
    const FOLDER: &str = "/a";
    /// What a dialog shows of a folder.
    const FOLDER_ROOM: usize = super::super::text::FOLDER;

    fn passes(ruling: &Ruling) -> bool {
        matches!(ruling, Ok(None))
    }

    fn refused(ruling: &Ruling) -> bool {
        matches!(ruling, Err(Refusal { code: ErrorCode::Forbidden, why }) if !why.is_empty())
    }

    /// Thread `s`, as a question names it.
    fn thread() -> Thread {
        Thread {
            id: "s".into(),
            folder: FOLDER.into(),
            shown: format!("{THREAD}\n│ Fix it\nin the folder\n│ {FOLDER}"),
        }
    }

    fn command(name: &str, args: &str) -> Ruling {
        super::command(name, args, Some(&thread()))
    }

    /// The rule on what is left of `line` once it is read, as the table
    /// gives it to the rule.
    fn ruled(line: &str) -> Ruling {
        match read(line).map_err(|(_, refusal)| refusal)?.1 {
            ClientMessage::SessionSetModel { model: name, .. } => model(&name),
            ClientMessage::SessionSetMode { mode: name, .. } => mode(&name, THREAD, FOLDER),
            ClientMessage::CommandRun { name, args, .. } => command(&name, &args),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_models_there_are_pass() {
        for name in [
            "default",
            "opus",
            "sonnet[1m]",
            "claude-opus-5-5",
            "gpt-5.3-codex",
            "openrouter/vendor/x:free",
            "claude-sonnet-4@20250514",
            "arn:aws:bedrock:us-east-1:123456789012:inference-profile/us.x-v1:0",
            &"m".repeat(MAX_MODEL),
        ] {
            assert!(passes(&model(name)), "{name}");
        }
    }

    #[test]
    fn a_model_is_never_an_option_or_for_a_shell() {
        for name in [
            "",
            " ",
            "-p",
            "--dangerously-skip-permissions",
            " --settings",
            "\u{2014}x",
            "/etc/passwd",
            "../x",
            "[1m]",
            "opus --settings x",
            "opus\t-p",
            "opus\n",
            "opus\0",
            "opus\u{a0}high",
            "opus\u{202e}",
            "\u{ff0d}p",
            "\u{43e}pus",
            "opus;id",
            "opus&calc",
            "opus|x",
            "%PATH%",
            "x%PATH%",
            "$(id)",
            "a`id`",
            "a\"b",
            "a'b",
            "a^b",
            "a=b",
            "a\\b",
            &"m".repeat(MAX_MODEL + 1),
            &"\u{1f600}".repeat(100_000),
        ] {
            assert!(refused(&model(name)), "{name:.40}");
        }
    }

    #[test]
    fn the_modes_that_ask_pass_and_those_that_ask_less_need_a_yes() {
        assert!(passes(&mode("default", THREAD, FOLDER)));
        assert!(passes(&mode("plan", THREAD, FOLDER)));
        let asked = |name: &str| match mode(name, THREAD, FOLDER) {
            Ok(Some(question)) => question,
            other => panic!("{name}: {other:?}"),
        };
        let (edits, auto) = (asked("acceptEdits"), asked("auto"));
        assert_ne!(edits.title, auto.title);
        for question in [edits, auto] {
            assert!(question.text.starts_with(THREAD), "{}", question.text);
            assert!(question.text.contains("without asking you"));
            assert!(!question.text.contains("  "), "{}", question.text);
            assert!(!question.yes.is_empty());
        }
    }

    #[test]
    fn no_other_mode_passes_however_it_is_written() {
        for name in [
            "bypassPermissions",
            "bypasspermissions",
            "BypassPermissions",
            " bypassPermissions",
            "bypassPermissions\n",
            "bypass\u{200b}Permissions",
            "dontAsk",
            "danger-full-access",
            "yolo",
            "",
            "Default",
            "default ",
            "default\0",
            "plan,bypassPermissions",
            "AcceptEdits",
            "auto ",
            &"plan".repeat(10_000),
        ] {
            assert!(refused(&mode(name, THREAD, FOLDER)), "{name:.40}");
        }
    }

    #[test]
    fn the_reviewed_commands_pass() {
        for (name, args) in [
            ("clear", ""),
            ("resume", "  "),
            ("pin", ""),
            ("unpin", ""),
            ("rename", ""),
            ("rename", "Fix the \u{e9}t\u{e9} build; $(id) stays text"),
            ("fork", ""),
            ("fork", "try two"),
            ("tag", "-old"),
            ("group", "by repo"),
            ("usage", ""),
            ("usage", " 30 "),
            ("model", ""),
            ("model", "opus"),
            ("model", "opus  high"),
            ("model", " sonnet[1m] xhigh "),
            ("wt", ""),
            ("wt", " list "),
            ("backend", " "),
            ("plugins", ""),
            ("plugins", "logs git"),
            ("plugin", ""),
            ("plugin", "list"),
            ("plugin", " info  git "),
            ("plugin", "search"),
            ("plugin", "search git status"),
            ("dispatch", ""),
            ("dispatch", " status "),
            ("dispatch", "clean"),
        ] {
            assert!(passes(&command(name, args)), "/{name} {args}");
        }
    }

    #[test]
    fn no_other_command_passes_however_it_is_written() {
        for name in [
            // What installs, runs something or changes the approvals.
            "mode",
            "info",
            "quit",
            "help",
            "version",
            // Names near those, or near one that passes.
            "/plugin",
            " plugin",
            "Plugin",
            "claude:mode",
            "claude:clear",
            "/clear",
            "clear ",
            "Clear",
            "pin\0",
            "pin\nmode",
            "clear mode",
            "model:x",
            "\u{440}in",
            "",
            &"pin".repeat(10_000),
        ] {
            for args in ["", "plan", "install x"] {
                assert!(refused(&command(name, args)), "/{name:.40} {args}");
            }
        }
    }

    #[test]
    fn nothing_that_changes_a_plugin_passes() {
        for args in [
            "install x",
            "install x --yes",
            "update",
            "remove x",
            "reset-defaults",
            "allow x exec",
            "settings x",
            "available",
            "list --registry /evil",
            "info",
            "info x y",
            "info --registry=/evil",
            "info ../x",
            "search --registry http://evil",
            "search \"a b\"",
            "Install x",
            "info \u{a0}x",
        ] {
            assert!(refused(&command("plugin", args)), "/plugin {args}");
        }
    }

    #[test]
    fn a_report_is_made_only_with_a_yes_that_shows_all_of_it() {
        let report = |args: &str| match command("dispatch", args) {
            Ok(Some(question)) => question,
            other => panic!("/dispatch {args}: {other:?}"),
        };
        let question = report(" The list\u{202e} is empty ");
        assert!(question.text.starts_with(THREAD), "{}", question.text);
        assert!(question.text.contains("│ The list<U+202E> is empty"));
        assert!(question.text.contains("without asking you"));
        assert!(!question.text.contains("  "), "{}", question.text);
        assert_ne!(question.about, report("another").about);
        // No subcommand but as the plugin reads it.
        for args in ["Status", "status now", "edit x"] {
            report(args);
        }
        let most = "x".repeat(MAX_ARGS);
        let long = Thread {
            shown: "x".repeat(1100),
            ..thread()
        };
        let Ok(Some(question)) = super::command("dispatch", &most, Some(&long)) else {
            panic!("no question");
        };
        assert!(question.text.contains(&most) && question.readable().is_some());
        for args in [&"\u{200b}x".repeat(200), "edit\ntitle\nbody"] {
            assert!(refused(&command("dispatch", args)), "{args:.20}");
        }
        assert!(refused(&super::command("dispatch", "x", None)));
    }

    fn asked(args: &str) -> Question {
        match command("wt", args) {
            Ok(Some(question)) => question,
            other => panic!("/wt {args}: {other:?}"),
        }
    }

    #[test]
    fn a_worktree_is_made_or_removed_only_with_a_yes_that_shows_all_of_it() {
        for args in [
            "new fix",
            "new fix/a-1.x_y  Fix the build",
            "rm fix",
            "prune",
        ] {
            let question = asked(args);
            assert!(question.text.contains("│ /a"), "{}", question.text);
            assert_eq!(question.about, asked(&format!(" {args} ")).about);
            assert!(question.readable().is_some(), "{args}");
        }
        let question = asked("new fix run\u{202e} it");
        assert!(question.text.contains("│ fix\n"), "{}", question.text);
        assert!(question.text.contains("An agent starts"));
        assert!(question.text.contains("│ run<U+202E> it"));
        // The plugin starts no agent for these.
        for args in ["new fix", "new fix \"\"", "new fix \" \""] {
            assert!(!asked(args).text.contains("An agent"), "{args}");
        }
        assert!(asked("new fix \"").text.contains("An agent"));
        let abouts = ["new a", "new b", "new a b", "rm a", "prune"].map(|args| asked(args).about);
        for (i, about) in abouts.iter().enumerate() {
            assert!(!abouts[..i].contains(about), "{about}");
        }
        // The longest task still fits the dialog, and one it would cut is refused.
        let most = "x".repeat(MAX_ARGS - "new b ".len());
        let question = asked(&format!("new b {most}"));
        assert!(question.text.contains(&most) && question.readable().is_some());
        let hidden = "\u{200b}x".repeat(200);
        assert!(refused(&command("wt", &format!("new b {hidden}"))));
    }

    #[test]
    fn the_longest_question_of_a_worktree_can_be_read_whole() {
        let long = Thread {
            shown: format!("{}\n│ {}", "x".repeat(1100), "x".repeat(FOLDER_ROOM)),
            ..thread()
        };
        let args = format!("new {} ", "b".repeat(MAX_BRANCH));
        let args = format!("{args}{}", "x".repeat(MAX_ARGS - args.len()));
        let Ok(Some(question)) = super::command("wt", &args, Some(&long)) else {
            panic!("no question");
        };
        assert!(question.readable().is_some());
    }

    #[test]
    fn no_other_wt_passes() {
        for args in [
            "new",
            "rm",
            "rm a b",
            "prune now",
            "list all",
            "remove a",
            "New a",
            "new -b",
            "new --force x",
            "new ../a",
            "new a..b",
            "new a//b",
            "new a/.b",
            "new /a",
            "new a/",
            "new a.",
            "new a.lock",
            "new a.lock/b",
            "new HEAD",
            "new a;b",
            "new a\\b",
            "new \u{e9}",
            "new \u{a0}a",
            "rm \"a\"",
            "new\ta",
            &format!("new {}", "b".repeat(MAX_BRANCH + 1)),
        ] {
            assert!(refused(&command("wt", args)), "/wt {args:.60}");
        }
    }

    #[test]
    fn what_changes_a_thread_or_its_folder_needs_a_known_one() {
        let far = Thread {
            folder: format!("/{}", "x".repeat(FOLDER_ROOM)),
            ..thread()
        };
        let nowhere = Thread {
            folder: String::new(),
            ..thread()
        };
        for at in [None, Some(&far), Some(&nowhere)] {
            for args in ["new a", "rm a", "prune"] {
                assert!(refused(&super::command("wt", args, at)), "/wt {args}");
            }
            assert!(passes(&super::command("wt", "", at)));
        }
        assert!(refused(&super::command("backend", "", None)));
    }

    #[test]
    fn arguments_do_not_carry_more_than_the_command_takes() {
        for (name, args) in [
            ("clear", "x"),
            ("resume", "/etc"),
            ("pin", "--all"),
            ("backend", "codex"),
            ("backend", "--new"),
            ("backend", "codex --new"),
            ("usage", "-1"),
            ("usage", "7 8"),
            ("usage", "1e9"),
            ("usage", "99999"),
            ("usage", "\u{663}"),
            ("rename", "a\nb"),
            ("rename", "a\u{1b}]0;b\u{7}"),
            ("rename", "a\0b"),
            ("fork", "a\r/mode auto"),
            ("fork", &"x".repeat(MAX_ARGS + 1)),
            ("tag", "a\u{85}b"),
            // Past the rule of the model itself.
            ("model", "--dangerously-skip-permissions"),
            ("model", "-p high"),
            ("model", "opus\u{a0}high"),
            ("model", "opus\u{2003}--settings"),
            ("model", "opus\thigh"),
            ("model", "opus\u{b}high"),
            ("model", "opus -p"),
            ("model", "opus high more"),
            ("model", "opus highhighhighhighh"),
            ("model", &"m".repeat(MAX_MODEL + 1)),
        ] {
            assert!(refused(&command(name, args)), "/{name} {args:.40}");
        }
    }

    #[test]
    fn a_line_is_ruled_by_what_is_sent_of_it() {
        // Unknown fields are gone, so they neither help nor harm.
        let line = json!({"id":2,"type":"command.run","cwd":"/a","name":"pin",
            "args":"","command":"mode","source":"h7"});
        assert!(passes(&ruled(&line.to_string())));
        let (_, message) = read(&line.to_string()).unwrap();
        assert_eq!(
            serde_json::to_value(message).unwrap(),
            json!({"id":2,"type":"command.run","cwd":"/a","name":"pin","args":""})
        );
        // Of a key given twice, the one ruled on is the one sent.
        let twice = |first: &str, last: &str| {
            format!(
                r#"{{"id":2,"type":"session.set_mode","session_id":"s","mode":"{first}","mode":"{last}"}}"#
            )
        };
        assert!(refused(&ruled(&twice("plan", "bypassPermissions"))));
        assert!(passes(&ruled(&twice("bypassPermissions", "plan"))));
        let (_, message) = read(&twice("bypassPermissions", "plan")).unwrap();
        assert_eq!(serde_json::to_value(message).unwrap()["mode"], "plan");
        // Escapes are read before the rule.
        let line = r#"{"id":2,"type":"command.run","cwd":"/a","name":"\u006dode","args":"plan"}"#;
        assert!(refused(&ruled(line)));
        let line = r#"{"id":2,"type":"session.set_model","session_id":"s","model":"\u002dp"}"#;
        assert!(refused(&ruled(line)));
    }

    #[test]
    fn a_wrong_type_is_not_a_request() {
        for line in [
            json!({"id":2,"type":"session.set_model","session_id":"s","model":["opus"]}),
            json!({"id":2,"type":"session.set_model","session_id":"s","model":null}),
            json!({"id":2,"type":"session.set_model","session_id":"s"}),
            json!({"id":2,"type":"session.set_mode","session_id":"s","mode":{"plan":true}}),
            json!({"id":2,"type":"session.set_mode","session_id":"s","mode":0}),
            json!({"id":2,"type":"command.run","cwd":"/a","name":["pin"],"args":""}),
            json!({"id":2,"type":"command.run","cwd":"/a","name":"rename","args":["x"]}),
        ] {
            let ruling = ruled(&line.to_string());
            let bad = |r: &Refusal| r.code == ErrorCode::BadRequest;
            assert!(ruling.as_ref().is_err_and(bad), "{line}: {ruling:?}");
        }
    }

    /// Requests every rule here passes, for a thread nobody opened.
    fn fine() -> [serde_json::Value; 3] {
        [
            json!({"id":2,"type":"session.set_model","session_id":"s","model":"opus"}),
            json!({"id":2,"type":"session.set_mode","session_id":"s","mode":"plan"}),
            json!({"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"pin","args":""}),
        ]
    }

    #[test]
    fn none_of_them_is_for_a_thread_the_page_was_not_given() {
        for request in fine() {
            let line = request.to_string();
            assert!(passes(&ruled(&line)), "{line}");
            match Gate::new(Arc::default()).check(&line, Reach::Later, Instant::now()) {
                Verdict::Refuse { id, code, .. } => {
                    assert_eq!((id, code), (Some(2), ErrorCode::Forbidden), "{line}");
                }
                other => panic!("{line}: {other:?}"),
            }
        }
    }
}
