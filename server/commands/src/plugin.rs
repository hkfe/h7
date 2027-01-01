//! `/plugin`: one call to the plugins service (Plan 10) per verb, with the caller's grant.

use h7_services_api::errors::CommandsError;
use h7_services_api::pb::catalog::{Conflict, ConflictKind};
use h7_services_api::pb::plugins::{
    InstallReply, InstallRequest, ListReply, ListRequest, LogReply, LogRequest, PinReply,
    PinRequest, PluginInfo, ReloadReply, ReloadRequest, RemoveReply, RemoveRequest, UnpinReply,
    UnpinRequest, UpdateReply, UpdateRequest,
};
use prost::Message;

use crate::service::Caller;

pub const USAGE: &str = "/plugin [list | install <name> [version] | update [name] | pin <name> [version] | unpin <name> | remove <name> | reload <name> | log <name> [lines]]";
pub const LOG_LINES: u32 = 50;
pub const MAX_LOG_LINES: u32 = 1000;

/// A parsed `/plugin` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginVerb {
    List,
    Install {
        name: String,
        version: Option<String>,
    },
    Update(Option<String>),
    /// Holds a plugin at its installed version: update passes over it.
    Pin {
        name: String,
        version: Option<String>,
    },
    Unpin(String),
    Remove(String),
    Reload(String),
    Log {
        name: String,
        lines: u32,
    },
}

// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
pub fn parse_words(words: &[&str]) -> Result<PluginVerb, &'static str> {
    let verb = words.first().map(|w| w.to_ascii_lowercase());
    match (verb.as_deref(), &words[words.len().min(1)..]) {
        (None, _) | (Some("list"), []) => Ok(PluginVerb::List),
        (Some("install"), [name]) => Ok(PluginVerb::Install {
            name: name.to_string(),
            version: None,
        }),
        (Some("install"), [name, v]) => Ok(PluginVerb::Install {
            name: name.to_string(),
            version: Some(v.to_string()),
        }),
        (Some("update"), []) => Ok(PluginVerb::Update(None)),
        (Some("update"), [name]) => Ok(PluginVerb::Update(Some(name.to_string()))),
        (Some("pin"), [name]) => Ok(PluginVerb::Pin {
            name: name.to_string(),
            version: None,
        }),
        (Some("pin"), [name, v]) => Ok(PluginVerb::Pin {
            name: name.to_string(),
            version: Some(v.to_string()),
        }),
        (Some("unpin"), [name]) => Ok(PluginVerb::Unpin(name.to_string())),
        (Some("remove"), [name]) => Ok(PluginVerb::Remove(name.to_string())),
        (Some("reload"), [name]) => Ok(PluginVerb::Reload(name.to_string())),
        (Some("log"), [name]) => Ok(PluginVerb::Log {
            name: name.to_string(),
            lines: LOG_LINES,
        }),
        (Some("log"), [name, n]) => match n.parse::<u32>() {
            Ok(0) | Err(_) => Err(USAGE),
            Ok(n) => Ok(PluginVerb::Log {
                name: name.to_string(),
                lines: n.min(MAX_LOG_LINES),
            }),
        },
        _ => Err(USAGE),
    }
}

fn decode<M: Message + Default>(bytes: &[u8], method: &str) -> Result<M, CommandsError> {
    M::decode(bytes).map_err(|_| CommandsError::CommandFailed {
        what: format!("plugins.{method}"),
    })
}

async fn call<C: Caller + ?Sized, M: Message + Default>(
    caller: &C,
    method: &str,
    args: impl Message,
) -> Result<M, CommandsError> {
    let bytes = caller
        .call("plugins", method, args.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    decode(&bytes, method)
}

/// Plugin-authored text as plain text: control characters (ANSI escapes included) become spaces,
/// so a plugin cannot drive the client terminal (spec 10: replies are plain text).
pub fn plain(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn row(p: &PluginInfo, name_w: usize, status_w: usize) -> String {
    let base = format!("{:name_w$}  {}  {:status_w$}", p.name, p.version, p.status);
    let mut out = if p.code.is_empty() {
        base.trim_end().to_string()
    } else {
        format!("{base}  {}", p.code)
    };
    // What the Warden refused it, under its row (contract spec 8.1).
    for r in &p.refusals {
        out.push_str(&format!(
            "\n  refused {} x{}: {}",
            r.tool,
            r.count,
            plain(&r.scope_hint)
        ));
    }
    // The names it shares with another source (contract spec 8.8).
    for c in &p.conflicts {
        out.push_str(&format!("\n  {}", conflict_line(c)));
    }
    out
}

/// One conflict as `/plugin` shows it: the name, who keeps it, who lost it.
fn conflict_line(c: &Conflict) -> String {
    let name = plain(&c.name);
    let what = match ConflictKind::try_from(c.kind) {
        Ok(ConflictKind::Command) => format!("command /{name}"),
        Ok(ConflictKind::Setting) => format!("setting {name}"),
        Ok(ConflictKind::Action) => format!("action {name}"),
        Ok(ConflictKind::Key) => format!("key {name}"),
        _ => name,
    };
    format!(
        "name collision ({what}): {} keeps it, not {}",
        plain(&c.winner),
        plain(&c.losers.join(", "))
    )
}

/// Plugins as aligned rows: name, version, status, last error code, and
/// a line under a plugin for each tool the Warden refused it and each name
/// it shares with another source.
pub fn table(plugins: &[PluginInfo]) -> String {
    if plugins.is_empty() {
        return "no plugins installed".to_string();
    }
    let name_w = plugins
        .iter()
        .map(|p| p.name.chars().count())
        .max()
        .unwrap_or(0);
    let status_w = plugins
        .iter()
        .map(|p| p.status.chars().count())
        .max()
        .unwrap_or(0);
    plugins
        .iter()
        .map(|p| row(p, name_w, status_w))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Runs one verb and returns the text to show.
pub async fn run<C: Caller + ?Sized>(
    verb: PluginVerb,
    caller: &C,
) -> Result<String, CommandsError> {
    match verb {
        PluginVerb::List => {
            let r: ListReply = call(caller, "list", ListRequest {}).await?;
            Ok(table(&r.plugins))
        }
        PluginVerb::Install { name, version } => {
            let r: InstallReply = call(
                caller,
                "install",
                InstallRequest {
                    name: name.clone(),
                    version,
                },
            )
            .await?;
            Ok(format!("{name} {} installed", r.version))
        }
        PluginVerb::Update(name) => {
            let r: UpdateReply = call(caller, "update", UpdateRequest { name }).await?;
            Ok(if r.updated.is_empty() {
                "everything is up to date".to_string()
            } else {
                format!("updated: {}", r.updated.join(", "))
            })
        }
        PluginVerb::Pin { name, version } => {
            let r: PinReply = call(
                caller,
                "pin",
                PinRequest {
                    name: name.clone(),
                    version,
                },
            )
            .await?;
            Ok(format!("{name} pinned at {}", r.version))
        }
        PluginVerb::Unpin(name) => {
            let _: UnpinReply = call(caller, "unpin", UnpinRequest { name: name.clone() }).await?;
            Ok(format!("{name} unpinned"))
        }
        PluginVerb::Remove(name) => {
            let _: RemoveReply =
                call(caller, "remove", RemoveRequest { name: name.clone() }).await?;
            Ok(format!("{name} removed"))
        }
        PluginVerb::Reload(name) => {
            let _: ReloadReply =
                call(caller, "reload", ReloadRequest { name: name.clone() }).await?;
            Ok(format!("{name} reloaded"))
        }
        PluginVerb::Log { name, lines } => {
            let r: LogReply = call(
                caller,
                "log",
                LogRequest {
                    name: name.clone(),
                    peek: false,
                },
            )
            .await?;
            if r.lines.is_empty() {
                return Ok(format!("{name} has logged nothing"));
            }
            let start = r.lines.len().saturating_sub(lines as usize);
            Ok(r.lines[start..]
                .iter()
                .map(|l| format!("{}  {}  {}", l.at, plain(&l.level), plain(&l.text)))
                .collect::<Vec<_>>()
                .join("\n"))
        }
    }
}
