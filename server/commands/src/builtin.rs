//! The command table and the commands that need no other system:
//! `/help`, `/quit`, `/version`. `/rename /pin /unpin /fork` call the
//! thread service ([`crate::thread_cmds`]). `/explain` asks the `problems` service
//! ([`crate::explain`]). The catalog's own built-ins (`/model`,
//! `/mode`, `/effort`, `/backend`) run in [`crate::catalog_cmds`]. Every
//! command answers a `CommandReply`
//! (contract spec 5.2), and the old `text` and `action` are filled beside
//! it through 0.6.x.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_services_api::pb::commands::{Action, Client, Command, ListReply, RunReply};
use h7_services_api::pb::intents::{
    CommandReply, Intent, IntentKind, Outcome, Reply, Tone, View, ViewKind,
};

/// One row of the command table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Builtin {
    pub name: &'static str,
    pub summary: &'static str,
    pub usage: &'static str,
    /// True when it runs only in a thread.
    pub needs_thread: bool,
    /// The catalog Option whose choices complete its argument.
    pub arg_option: Option<&'static str>,
}

/// Every built-in command, in the order /help shows them.
pub const COMMANDS: &[Builtin] = &[
    Builtin {
        name: "help",
        summary: "Keys and commands",
        usage: "/help",
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "quit",
        summary: "Leave H7 (the server keeps running)",
        usage: "/quit",
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "version",
        summary: "H7's version and debug details",
        usage: "/version",
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "model",
        summary: "Switch the model, and its effort",
        usage: crate::catalog_cmds::MODEL_USAGE,
        needs_thread: true,
        arg_option: Some("model"),
    },
    Builtin {
        name: "mode",
        summary: "Switch the permission mode",
        usage: crate::catalog_cmds::MODE_USAGE,
        needs_thread: true,
        arg_option: Some("mode"),
    },
    Builtin {
        name: "effort",
        summary: "Set how hard the model thinks",
        usage: crate::catalog_cmds::EFFORT_USAGE,
        needs_thread: true,
        arg_option: Some("effort"),
    },
    Builtin {
        name: "backend",
        summary: "Carry on with another coding agent",
        usage: crate::catalog_cmds::BACKEND_USAGE,
        needs_thread: true,
        arg_option: Some("backend"),
    },
    Builtin {
        name: "rename",
        summary: "Name this chat",
        usage: crate::thread_cmds::RENAME_USAGE,
        needs_thread: true,
        arg_option: None,
    },
    Builtin {
        name: "pin",
        summary: "Pin this chat to the top of the chat list",
        usage: crate::thread_cmds::PIN_USAGE,
        needs_thread: true,
        arg_option: None,
    },
    Builtin {
        name: "unpin",
        summary: "Unpin this chat",
        usage: crate::thread_cmds::UNPIN_USAGE,
        needs_thread: true,
        arg_option: None,
    },
    Builtin {
        name: "fork",
        summary: "Branch this chat into a new one that goes on from here",
        usage: crate::thread_cmds::FORK_USAGE,
        needs_thread: true,
        arg_option: None,
    },
    Builtin {
        name: "account",
        summary: "Show your accounts, or move this thread to another one",
        usage: crate::account::USAGE,
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "log",
        summary: "The server's recent log records",
        usage: crate::log::USAGE,
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "plugin",
        summary: "List, install, update, pin, roll back, reload plugins and read their logs and health",
        usage: crate::plugin::USAGE,
        needs_thread: false,
        arg_option: None,
    },
    Builtin {
        name: "explain",
        summary: "What an error code means and what to do about it",
        usage: crate::explain::USAGE,
        needs_thread: false,
        arg_option: None,
    },
];

/// What /version says about the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct About {
    pub version: String,
    /// The branch or tag it was built from; empty when unknown.
    pub build_ref: String,
    pub os: String,
    pub arch: String,
}

impl About {
    /// This build: `version` from the binary, the platform from
    /// `std::env::consts`, the ref from `H7_BUILD_REF` at compile time.
    pub fn of_this_build(version: &str) -> About {
        About {
            version: version.to_string(),
            build_ref: option_env!("H7_BUILD_REF").unwrap_or("").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }
}

/// `commands.list`.
pub fn list() -> ListReply {
    ListReply {
        commands: COMMANDS
            .iter()
            .map(|c| Command {
                name: c.name.to_string(),
                summary: c.summary.to_string(),
                usage: c.usage.to_string(),
            })
            .collect(),
    }
}

static SEQ: AtomicU64 = AtomicU64::new(1);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// A fresh id: `<prefix>/<ms>-<n>`.
fn fresh(prefix: &str) -> String {
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}/{}-{n}", now_ms())
}

/// A fresh request id for one `commands.run`.
pub fn request_id() -> String {
    fresh("commands")
}

/// An intent the server sends. Its id starts with `server/`, so a decline
/// of it never wakes a plugin.
pub fn intent(kind: IntentKind) -> Intent {
    Intent {
        id: fresh("server"),
        kind: kind as i32,
        from: "server".to_string(),
        sent_ms: now_ms(),
        ..Intent::default()
    }
}

/// `open` for `view`.
pub fn open(view: View) -> Intent {
    Intent {
        view: Some(view),
        ..intent(IntentKind::Open)
    }
}

/// A `reply` with plain text.
pub fn reply_intent(text: String) -> Intent {
    Intent {
        reply: Some(Reply {
            text,
            tone: Tone::Normal as i32,
            code: None,
            next: None,
            problem: None,
        }),
        ..intent(IntentKind::Reply)
    }
}

/// `open` for the picker of the catalog Option `option` (model, mode,
/// effort or backend), with nothing done yet.
pub fn picker(option: &str) -> RunReply {
    let view = View {
        option: Some(option.to_string()),
        ..view(ViewKind::Picker)
    };
    handled(String::new(), Action::Show, vec![open(view)])
}

/// A view of `kind` with nothing else set.
pub fn view(kind: ViewKind) -> View {
    View {
        kind: kind as i32,
        ..View::default()
    }
}

/// A handled line: `intents` for the window, and the old fields.
pub fn handled(text: String, action: Action, intents: Vec<Intent>) -> RunReply {
    let mut r = RunReply {
        text,
        action: 0,
        reply: Some(CommandReply {
            outcome: Outcome::Handled as i32,
            request: String::new(),
            intents,
            message: None,
        }),
    };
    r.set_action(action);
    r
}

/// `/help`: the command table; the client adds its own keys. The window
/// opens its help view; the old text is the table.
pub fn help() -> RunReply {
    let width = COMMANDS.iter().map(|c| c.usage.len()).max().unwrap_or(0);
    let lines: Vec<String> = COMMANDS
        .iter()
        .map(|c| format!("{:width$}  {}", c.usage, c.summary))
        .collect();
    handled(
        lines.join("\n"),
        Action::Help,
        vec![open(view(ViewKind::Help))],
    )
}

/// Plain text to show, as a `reply`. Empty text sends nothing.
pub fn show(text: String) -> RunReply {
    let intents = if text.is_empty() {
        Vec::new()
    } else {
        vec![reply_intent(text.clone())]
    };
    handled(text, Action::Show, intents)
}

/// `/quit`: the client leaves; nothing stops on the server. It stays a
/// server command through 0.6.x for clients that send it; removed at 0.7.
pub fn quit() -> RunReply {
    handled(String::new(), Action::Quit, Vec::new())
}

/// A line that names no command: the client sends `line` to the thread.
pub fn send_to_agent(line: &str) -> RunReply {
    let mut r = RunReply {
        text: String::new(),
        action: 0,
        reply: Some(CommandReply {
            outcome: Outcome::SendToAgent as i32,
            request: String::new(),
            intents: Vec::new(),
            message: Some(line.to_string()),
        }),
    };
    r.set_action(Action::Show);
    r
}

/// A plugin's reply, with the old fields filled from it: the text of its
/// `reply` intents, one per line, to show.
pub fn from_plugin(reply: CommandReply) -> RunReply {
    let text = reply
        .intents
        .iter()
        .filter_map(|i| i.reply.as_ref())
        .map(|r| r.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let mut r = RunReply {
        text,
        action: 0,
        reply: Some(reply),
    };
    r.set_action(Action::Show);
    r
}

/// `/version`: what to quote in a bug report (0.5's `builtin.luau` port).
pub fn version(about: &About, client: Option<&Client>, thread: Option<&str>) -> RunReply {
    let mut lines = Vec::new();
    if about.build_ref.is_empty() {
        lines.push(format!("H7 {}", about.version));
    } else {
        lines.push(format!(
            "H7 {} (built from {})",
            about.version, about.build_ref
        ));
    }
    lines.push(format!("System: {} {}", about.os, about.arch));
    if let Some(c) = client {
        let mut window = format!("This window: {} {} {}", c.kind, c.name, c.version);
        let system = match (c.os.is_empty(), c.arch.is_empty()) {
            (false, false) => format!("{}/{}", c.os, c.arch),
            (false, true) => c.os.clone(),
            (true, false) => c.arch.clone(),
            (true, true) => String::new(),
        };
        if !system.is_empty() {
            window.push_str(&format!(" on {system}"));
        }
        if let Some(t) = c.terminal.as_deref().filter(|t| !t.is_empty()) {
            window.push_str(&format!(" ({t})"));
        }
        lines.push(window);
    }
    lines.push(match thread {
        Some(t) => format!("Thread: {t}"),
        None => "Thread: none open".to_string(),
    });
    show(lines.join("\n"))
}
