//! The command table and the commands that need no other system:
//! `/help`, `/quit`, `/version`.

use h7_services_api::pb::commands::{Action, Client, Command, ListReply, RunReply};

/// One row of the command table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Builtin {
    pub name: &'static str,
    pub summary: &'static str,
    pub usage: &'static str,
}

/// Every built-in command, in the order /help shows them.
pub const COMMANDS: &[Builtin] = &[
    Builtin {
        name: "help",
        summary: "Keys and commands",
        usage: "/help",
    },
    Builtin {
        name: "quit",
        summary: "Leave H7 (the server keeps running)",
        usage: "/quit",
    },
    Builtin {
        name: "version",
        summary: "H7's version and debug details",
        usage: "/version",
    },
    Builtin {
        name: "log",
        summary: "The server's recent log records",
        usage: crate::log::USAGE,
    },
    Builtin {
        name: "plugin",
        summary: "List, install, update, reload plugins and read their logs",
        usage: crate::plugin::USAGE,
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

fn reply(text: String, action: Action) -> RunReply {
    let mut r = RunReply {
        text,
        action: 0,
        reply: None,
    };
    r.set_action(action);
    r
}

/// `/help`: the command table; the client adds its own keys.
pub fn help() -> RunReply {
    let width = COMMANDS.iter().map(|c| c.usage.len()).max().unwrap_or(0);
    let lines: Vec<String> = COMMANDS
        .iter()
        .map(|c| format!("{:width$}  {}", c.usage, c.summary))
        .collect();
    reply(lines.join("\n"), Action::Help)
}

/// Plain text to show.
pub fn show(text: String) -> RunReply {
    reply(text, Action::Show)
}

/// `/quit`: the client leaves; nothing stops on the server.
pub fn quit() -> RunReply {
    reply(String::new(), Action::Quit)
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
    reply(lines.join("\n"), Action::Show)
}
