//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`); a compound command gets no
//! rule, and neither does a command whose program runs another command
//! or arbitrary code (`timeout`, `env`, `bash`, `python -c`, `git -C`),
//! since that rule would allow anything behind it. A file tool's rule is
//! the folder of the file it was approved for (never `.git`, `.h7`,
//! `.claude`, `.codex` or `.ssh`), WebFetch's is the host, and other MCP servers'
//! tools, plan approvals and questions get none. A Codex patch's rule is
//! the folder all its changed files are in, and none if any of them is
//! protected; a Codex permission request (sandbox or network escalation)
//! never gets one. Any other tool's rule is the tool itself, H7's own
//! tools (`mcp__h7__<plugin>_<tool>`) included: they pass the gate like
//! any tool.
//!
//! Under every rule is a floor ([`floor_permits`]): requests no rule may
//! ever allow, whatever a kept file or a plugin says. A rule that could
//! not have come from [`Rule::for_request`] (see [`Rule::is_valid`]), such
//! as a tool rule for a shell, allows nothing.
//!
//! A rule is kept in the kind form (plugin API v3 14.3), so it holds after
//! the thread moves to another backend: [`Rule::in_kind_form`] keeps a
//! shell's rule as `run`, a file rule as `edit`, `create` or `look`, a
//! WebFetch rule as `web` and an H7 tool's as `<plugin>.<tool>`. A rule
//! kept by name before (`Bash`, `Edit`) is read through the same table as
//! deny and ask rules ([`super::narrow::NAME_KINDS`]) and never rewritten.
//! A rule still covers only the tools whose input it can check: a `run`
//! rule only shells, a file rule only file tools and Codex patches.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use h7_backend_contract::ToolView;

use super::narrow::{RuleTool, kind_name, plugin_tool, rule_tool};

/// Programs whose second word is a subcommand worth keeping in a rule.
const SUBCOMMANDS: &[&str] = &[
    "cargo", "git", "npm", "npx", "bun", "bunx", "pnpm", "yarn", "go", "docker", "kubectl", "make",
    "python", "python3", "py", "uv", "pip", "dotnet", "gh", "deno", "node",
];

/// Programs that run another command, a script or inline code given as
/// arguments. A rule for them would allow any command behind them, so
/// they never get one.
const WRAPPERS: &[&str] = &[
    "timeout",
    "env",
    "nice",
    "nohup",
    "sudo",
    "doas",
    "su",
    "runas",
    "xargs",
    "find",
    "time",
    "exec",
    "eval",
    "command",
    "builtin",
    "stdbuf",
    "ionice",
    "chrt",
    "taskset",
    "watch",
    "strace",
    "busybox",
    "bash",
    "sh",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "csh",
    "tcsh",
    "pwsh",
    "powershell",
    "cmd",
    "start",
    "start-process",
    "invoke-expression",
    "iex",
    "wsl",
    "perl",
    "ruby",
    "php",
    "lua",
    "osascript",
    "script",
    "flock",
    "parallel",
    // PowerShell's short names for those (`saps` is Start-Process).
    "saps",
    "icm",
    "invoke-command",
    "ii",
    "invoke-item",
    "sajb",
    "start-job",
    // Words that run what follows them, or a script.
    "!",
    ".",
    "source",
];

/// Bash keywords that run what follows them (in PowerShell `select` is
/// Select-Object, and the others need brackets, which no rule covers).
const BASH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "while", "until", "do", "for", "case", "function", "select",
    "coproc", "[[",
];

/// Shell tools: their rule is about the command they run.
const SHELLS: &[&str] = &["Bash", "PowerShell"];

/// Tools that exist to ask the user something (approve a plan, answer a
/// question): they never get a rule, and a kept rule never answers them.
const CHECKPOINTS: &[&str] = &["ExitPlanMode", "AskUserQuestion"];

/// Tools that read or write a file: their rule is about the folder it is in.
const FILE_TOOLS: &[&str] = &["Read", "Edit", "MultiEdit", "Write", "NotebookEdit"];

/// What Claude puts before each of H7's own tools (`mcp__h7__git_status`).
pub const H7_TOOLS: &str = "mcp__h7__";

/// The longest MCP tool name Claude takes, prefix included.
const MAX_MCP_NAME: usize = 64;

/// True for one of H7's own tools: the prefix, then a name of letters,
/// digits, `_` and `-`, as long as Claude takes. Any other MCP tool is
/// another server's: no rule covers it.
///
/// This goes by name only. In an untrusted folder `--strict-mcp-config`
/// leaves out every server but H7's; in a trusted one the user's or the
/// project's own MCP servers stay, so one of them named `h7` (say when
/// this `claude` takes no `--mcp-config` and H7's server is left out)
/// would have its tools match H7's rules.
pub fn h7_tool(tool: &str) -> bool {
    tool.strip_prefix(H7_TOOLS).is_some_and(|name| {
        !name.is_empty()
            && tool.len() <= MAX_MCP_NAME
            && (name.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    })
}
/// Codex's file changes: one approval for a patch of one or more files
/// (`changes[].path`). Its rule is about the folder they are all in, and
/// is only ever kept for one session or one folder.
pub const PATCH: &str = "Patch";

/// Codex's permission requests: a sandbox or network escalation. They
/// never get a rule; each is asked.
pub const PERMISSIONS: &str = "Permissions";

/// The names a kind-form rule is written and checked as: `run(x)` is
/// checked as `Bash(x)`, then as `PowerShell(x)`.
fn kind_names(kind: &str) -> Option<&'static [&'static str]> {
    Some(match kind {
        "run" => &["Bash", "PowerShell"],
        "edit" => &["Edit"],
        "create" => &["Write"],
        "look" => &["Read"],
        "web" => &["WebFetch"],
        _ => return None,
    })
}

/// The kind of a file tool's or a Codex patch's call: `look`, `edit` or
/// `create`, as its [`ToolView`] says.
fn file_kind(tool: &str, input: &Value) -> &'static str {
    kind_name(ToolView::of(tool, input, Path::new("")).kind)
}

/// `mcp__h7__<plugin>_<tool>` as `<plugin>.<tool>`, when it reads back so.
fn plugin_name(tool: &str) -> Option<String> {
    let (plugin, name) = tool.strip_prefix(H7_TOOLS)?.split_once('_')?;
    let dotted = format!("{plugin}.{name}");
    (plugin_tool(&dotted).as_deref() == Some(tool)).then_some(dotted)
}

/// Folders a file rule never covers: the agents', H7's and git's settings,
/// hooks and scripts, and ssh keys. An edit in them is always asked.
const PROTECTED: &[&str] = &[".git", ".h7", ".claude", ".codex", ".ssh"]; // h7-lint: allow(agent-name) 0.5 parity

/// Those of [`PROTECTED`] that earlier builds kept rules for.
const PROTECTED_SINCE: &[&str] = &[".codex"]; // h7-lint: allow(agent-name) as in PROTECTED

/// A written rule H7 would not keep (spec 10.2: no plain-string errors).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{spec:?}: {why}")]
pub struct RuleError {
    pub spec: String,
    pub why: String,
}

impl From<RuleError> for crate::ThreadError {
    fn from(e: RuleError) -> crate::ThreadError {
        crate::ThreadError::Rule {
            spec: e.spec,
            why: e.why,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Any call of this tool.
    Tool(String),
    /// Shell commands whose leading words are these.
    Command { tool: String, words: Vec<String> },
    /// Calls of this file tool on files in this folder or below it. An
    /// empty folder is the session's own (the paths are relative).
    Files { tool: String, dir: PathBuf },
    /// Calls of this tool (WebFetch) on URLs of this host.
    Host { tool: String, host: String },
}

impl Rule {
    /// The rule "don't ask again" would add for this request, if any.
    pub fn for_request(tool: &str, input: &Value) -> Option<Rule> {
        if CHECKPOINTS.contains(&tool) || tool == PERMISSIONS {
            return None;
        }
        if tool == PATCH {
            let paths = patch_paths(input)?;
            let dir = patch_dir(&paths)?;
            let whole = windows_root_folder(&paths) || windows_whole_or_unresolved(&dir);
            return (!whole).then(|| Rule::Files {
                tool: tool.to_string(),
                dir,
            });
        }
        if FILE_TOOLS.contains(&tool) {
            let path = file_path(tool, input)?;
            let dir = path.parent()?;
            // A file at the root of a drive would make a rule for all of it.
            if path.has_root() && !dir.components().any(|c| matches!(c, Component::Normal(_)))
                || windows_root_folder(std::slice::from_ref(&path))
                || windows_whole_or_unresolved(dir)
            {
                return None;
            }
            return Some(Rule::Files {
                tool: tool.to_string(),
                dir: dir.to_path_buf(),
            });
        }
        if tool == "WebFetch" {
            return Some(Rule::Host {
                tool: tool.to_string(),
                host: host(input)?,
            });
        }
        if tool.starts_with("mcp__") {
            return h7_tool(tool).then(|| Rule::Tool(tool.to_string()));
        }
        if !SHELLS.contains(&tool) {
            return (!tool.is_empty()).then(|| Rule::Tool(tool.to_string()));
        }
        Some(Rule::Command {
            tool: tool.to_string(),
            words: command_words(tool, input["command"].as_str()?)?,
        })
    }

    /// The rule a written entry names (`[approvals] allow` in config.toml):
    /// the kind form `run(cargo test)`, `edit(src)`, `create(src)`,
    /// `look(src)`, `web(docs.rs)` or `<plugin>.<tool>`, read as the tool it
    /// is checked as; or a name form `Bash(cargo test)`, `Edit(src)`,
    /// `Patch(src)`, `WebFetch(docs.rs)` or a bare tool such as `Glob` or
    /// `mcp__h7__git_status`. Only a rule
    /// "don't ask again" could have made, saying exactly what it covers:
    /// never a compound command, a wrapper, a protected folder, another MCP
    /// server's tool, or more words than the rule keeps.
    pub fn parse_spec(spec: &str) -> Result<Rule, RuleError> {
        let spec = spec.trim();
        let refuse = |why: &str| {
            Err(RuleError {
                spec: spec.to_owned(),
                why: why.to_owned(),
            })
        };
        let (tool, inner) = match spec.split_once('(') {
            Some((tool, rest)) => match rest.strip_suffix(')') {
                Some(inner) => (tool.trim(), Some(inner.trim())),
                None => return refuse("a `(` with no closing `)`"),
            },
            None => (spec, None),
        };
        // The kind form: read as the tool it is checked as.
        if let Some(names) = kind_names(tool) {
            let mut why = String::new();
            for name in names {
                let named = match inner {
                    Some(inner) => format!("{name}({inner})"),
                    None => name.to_string(),
                };
                match Rule::parse_spec(&named) {
                    Ok(rule) => return Ok(rule.in_kind_form(&Value::Null)),
                    Err(e) => why = e.why,
                }
            }
            return refuse(&why);
        }
        if let Some(name) = plugin_tool(tool) {
            if inner.is_some() {
                return refuse("this tool's rule takes no argument");
            }
            if !h7_tool(&name) || plugin_name(&name).as_deref() != Some(tool) {
                return refuse("not a plugin tool: <plugin>.<tool>");
            }
            return Ok(Rule::Tool(tool.to_string()));
        }
        let plain = tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if tool.is_empty() || !(plain || h7_tool(tool)) {
            return refuse("not a tool name");
        }
        let input = if SHELLS.contains(&tool) {
            let Some(command) = inner.filter(|c| !c.is_empty()) else {
                return refuse("a shell rule names its command: Bash(cargo test)");
            };
            serde_json::json!({ "command": command })
        } else if FILE_TOOLS.contains(&tool) {
            let Some(dir) = inner.filter(|d| !d.is_empty()) else {
                return refuse("a file rule names its folder: Edit(src)");
            };
            let file = Path::new(dir).join("file");
            serde_json::json!({ "file_path": file.to_string_lossy() })
        } else if tool == PATCH {
            let Some(dir) = inner.filter(|d| !d.is_empty()) else {
                return refuse("a Patch rule names its folder: Patch(src)");
            };
            let file = Path::new(dir).join("file");
            serde_json::json!({ "changes": [{ "path": file.to_string_lossy() }] })
        } else if tool == "WebFetch" {
            let Some(host) = inner.filter(|h| !h.is_empty()) else {
                return refuse("a WebFetch rule names its host: WebFetch(docs.rs)");
            };
            serde_json::json!({ "url": format!("https://{host}/") })
        } else if inner.is_some() {
            return refuse("this tool's rule takes no argument");
        } else {
            serde_json::json!({})
        };
        let Some(rule) = Rule::for_request(tool, &input) else {
            return refuse(
                "H7 keeps no rule for this (a compound command, a wrapper, a protected folder, another MCP server's tool or a Codex permission request)", // h7-lint: allow(agent-name) user-facing reason, 0.5 text
            );
        };
        // It must cover what it says, not more.
        let exact = match (&rule, inner) {
            (Rule::Command { words, .. }, Some(inner)) => inner
                .split_whitespace()
                .eq(words.iter().map(String::as_str)),
            (Rule::Files { dir, .. }, Some(inner)) => dir == Path::new(inner),
            (Rule::Host { host, .. }, Some(inner)) => *host == inner.to_ascii_lowercase(),
            (Rule::Tool(_), None) => true,
            _ => false,
        };
        if !exact {
            return refuse(&format!(
                "H7 would keep {:?}, which covers more",
                rule.label()
            ));
        }
        Ok(rule)
    }

    /// This rule in the kind form, as it is kept (plugin API v3 14.3).
    /// `input` is the request it was made for: a Codex patch that only
    /// adds files is a `create`, any other an `edit`.
    pub fn in_kind_form(self, input: &Value) -> Rule {
        match self {
            Rule::Command { tool, words } if SHELLS.contains(&tool.as_str()) => Rule::Command {
                tool: "run".into(),
                words,
            },
            Rule::Files { tool, dir } if FILE_TOOLS.contains(&tool.as_str()) || tool == PATCH => {
                Rule::Files {
                    tool: file_kind(&tool, input).into(),
                    dir,
                }
            }
            Rule::Host { tool, host } if tool == "WebFetch" => Rule::Host {
                tool: "web".into(),
                host,
            },
            Rule::Tool(tool) => Rule::Tool(plugin_name(&tool).unwrap_or(tool)),
            other => other,
        }
    }

    /// True if this rule is about tool `tool`: its own, or one of a kind
    /// it names in the kind form or through the name table. A shell rule
    /// covers only shells, a file rule only file tools and Codex patches,
    /// a host rule only WebFetch: the tools whose input it checks.
    fn covers(&self, tool: &str, input: &Value) -> bool {
        let own = self.tool();
        let kinds = match rule_tool(own) {
            RuleTool::Kinds(kinds) => kinds,
            RuleTool::Name(name) => return own == tool || name == tool,
        };
        match self {
            Rule::Tool(_) => own == tool,
            Rule::Command { .. } => SHELLS.contains(&tool) && kinds.contains(&"run"),
            Rule::Files { .. } => {
                (FILE_TOOLS.contains(&tool) || tool == PATCH)
                    && kinds.contains(&file_kind(tool, input))
            }
            Rule::Host { .. } => tool == "WebFetch" && kinds.contains(&"web"),
        }
    }

    /// The tool the rule is for.
    pub fn tool(&self) -> &str {
        match self {
            Rule::Tool(tool) => tool,
            Rule::Command { tool, .. } | Rule::Files { tool, .. } | Rule::Host { tool, .. } => tool,
        }
    }

    /// How the approval box names it: `cargo test`, `psql`,
    /// `Edit in this folder`, `Write in C:\\code\\src`, `WebFetch of docs.rs`.
    /// A rule in the kind form names its tool as Claude's do (`Edit`,
    /// `Write`, `Read`, `WebFetch`).
    pub fn label(&self) -> String {
        let shown = |tool: &str| match kind_names(tool) {
            Some(names) => names[0].to_string(),
            None => tool.to_string(),
        };
        match self {
            Rule::Tool(tool) => tool.clone(),
            Rule::Command { words, .. } => words.join(" "),
            Rule::Files { tool, dir } if dir.as_os_str().is_empty() => {
                format!("{} in this folder", shown(tool))
            }
            Rule::Files { tool, dir } => format!("{} in {}", shown(tool), dir.display()),
            Rule::Host { tool, host } => format!("{} of {host}", shown(tool)),
        }
    }

    /// True if this rule could have come from [`Rule::for_request`]:
    /// shells only by command, file tools and Codex patches only by folder,
    /// WebFetch only by host, and no rule for other MCP servers' tools,
    /// plan approvals, questions or Codex permission requests. A
    /// rule kept by an older build, or edited by hand, that is not valid
    /// allows nothing and is dropped when read.
    pub fn is_valid(&self) -> bool {
        let scoped = |tool: &str| {
            !tool.is_empty()
                && !CHECKPOINTS.contains(&tool)
                && (!tool.starts_with("mcp__") || h7_tool(tool))
                && tool != PERMISSIONS
        };
        match self {
            Rule::Tool(tool) if plugin_tool(tool).is_some() => {
                plugin_tool(tool).is_some_and(|name| h7_tool(&name))
            }
            Rule::Tool(tool) => {
                scoped(tool)
                    && !SHELLS.contains(&tool.as_str())
                    && !FILE_TOOLS.contains(&tool.as_str())
                    && tool != PATCH
                    && tool != "WebFetch"
            }
            // Its words are those its own command would get: in either
            // shell for a `run` rule.
            Rule::Command { tool, words } => {
                let own =
                    |shell: &str| command_words(shell, &words.join(" ")).as_ref() == Some(words);
                match tool.as_str() {
                    "run" => SHELLS.iter().any(|shell| own(shell)),
                    shell => SHELLS.contains(&shell) && own(shell),
                }
            }
            Rule::Files { tool, dir } => {
                (FILE_TOOLS.contains(&tool.as_str())
                    || tool == PATCH
                    || matches!(tool.as_str(), "edit" | "create" | "look"))
                    && dir.to_str().is_some()
                    && !drive_relative(dir)
                    && !windows_whole_or_unresolved(dir)
                    && dir.components().all(|c| match c {
                        Component::ParentDir => false,
                        Component::Normal(name) => !protected(name),
                        _ => true,
                    })
                    && (!dir.has_root()
                        || dir.components().any(|c| matches!(c, Component::Normal(_))))
            }
            Rule::Host { tool, host } => {
                (tool == "WebFetch" || tool == "web")
                    && has_name(host)
                    && !host.contains(['/', '?', '#', '\\', '@'])
                    && !host.chars().any(|c| c.is_ascii_uppercase())
            }
        }
    }

    /// True for a rule an earlier build kept that this one no longer
    /// makes: Codex's whole-tool `Patch` (every patch, anywhere) and
    /// `Permissions` (every escalation), and a folder in one of
    /// [`PROTECTED_SINCE`]. It allows nothing, and a kept file drops it
    /// rather than being refused for it.
    pub fn retired(&self) -> bool {
        match self {
            Rule::Tool(tool) => tool == PATCH || tool == PERMISSIONS,
            Rule::Files { tool, dir } => {
                let before = |c: Component| match c {
                    Component::Normal(name) if named(name, PROTECTED_SINCE) => "dir".into(),
                    c => c.as_os_str().to_owned(),
                };
                let before = Rule::Files {
                    tool: tool.clone(),
                    dir: dir.components().map(before).collect(),
                };
                !self.is_valid() && before.is_valid()
            }
            Rule::Command { .. } | Rule::Host { .. } => false,
        }
    }

    /// True if this rule allows the request.
    pub fn allows(&self, tool: &str, input: &Value) -> bool {
        if !self.covers(tool, input) || !self.is_valid() || !floor_permits(tool, input) {
            return false;
        }
        match self {
            Rule::Tool(_) => true,
            Rule::Files { dir, .. } => {
                let inside =
                    |path: &PathBuf| path.has_root() == dir.has_root() && path.starts_with(dir);
                if tool == PATCH {
                    patch_paths(input).is_some_and(|paths| paths.iter().all(inside))
                } else {
                    file_path(tool, input).is_some_and(|path| inside(&path))
                }
            }
            Rule::Host { host: h, .. } => host(input).as_ref() == Some(h),
            Rule::Command { words, .. } => {
                input["command"]
                    .as_str()
                    .and_then(|command| command_words(tool, command))
                    .as_ref()
                    == Some(words)
            }
        }
    }
}

/// The safety floor: false means no rule and no plugin may allow this
/// request; it is always asked. False for plan approvals and questions;
/// for a shell command that is compound, empty, or whose program is not a
/// whole word or runs other commands; for a file tool without a path, or
/// with `..` or a protected folder (`.git`, `.h7`, `.claude`,
/// `.codex`, `.ssh`, in any case) in it, or a drive without its root or a drive's name inside
/// it (`C:a.rs`, `/C:/a.rs`, on every OS); for a Codex patch with no changed file, or any such
/// path among them; for WebFetch without an http(s) host; and for every
/// MCP tool but H7's own ([`h7_tool`]), whose input is the plugin's to
/// check.
pub fn floor_permits(tool: &str, input: &Value) -> bool {
    if tool.starts_with("mcp__") {
        return h7_tool(tool);
    }
    if tool.is_empty() || CHECKPOINTS.contains(&tool) {
        return false;
    }
    if SHELLS.contains(&tool) {
        return (input["command"].as_str()).is_some_and(|c| command_words(tool, c).is_some());
    }
    if FILE_TOOLS.contains(&tool) {
        return file_path(tool, input).is_some();
    }
    if tool == PATCH {
        return patch_paths(input).is_some();
    }
    if tool == "WebFetch" {
        return host(input).is_some();
    }
    true
}

/// The words a rule for this shell command keeps: its program, and the
/// subcommand for programs that have them (`cargo test`). None if no rule
/// may cover it: compound, empty, a program cut at a space or quoted, one
/// that runs other commands, or a subcommand program without a plain
/// subcommand (`git -C dir`, `cargo +nightly`, `python -c`, `python x.py`,
/// a bare `git`). The command is checked as sent, not trimmed: `echo hi\n`
/// runs a second line.
fn command_words(tool: &str, command: &str) -> Option<Vec<String>> {
    if compound(command) {
        return None;
    }
    let mut words = command.split_whitespace();
    let first = words.next()?;
    if !whole_program(tool, first)
        || runs_other_commands(tool, first)
        || !(first.chars().any(|c| c.is_alphanumeric()) || first == "[")
    {
        return None;
    }
    if own_program(first) && !own_command_ok(words.clone()) {
        return None;
    }
    let mut kept = vec![first.to_string()];
    if SUBCOMMANDS.contains(&program_name(first).as_str()) {
        let second = words.next().filter(|w| plain_word(w))?;
        // `npx h7 account`: what it runs is the word after it, or later.
        let mut rest = std::iter::once(second).chain(words.clone());
        let own = rest.any(own_program);
        if own && !own_command_ok(words) {
            return None;
        }
        kept.push(second.to_string());
    }
    Some(kept)
}

/// H7's own programs. The words after them matter: some of them change
/// which login your work runs on, or who may.
const OWN_PROGRAMS: &[&str] = &["h7", "h7-server"];

/// What a kept rule never covers: `h7 account ...` and `h7-server pair ...`
/// are asked every time.
const OWN_ASKED: &[&str] = &["account", "pair"];

/// Whether a rule may cover one of H7's own programs with these words: each
/// is written plainly, and none is one of [`OWN_ASKED`], wherever it is.
fn own_command_ok<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    words.all(|w| {
        let spelled = w.contains(['"', '\'', '\\', '$', '*', '?', '%', '[', ']', '^', '~']);
        !spelled && !OWN_ASKED.contains(&w.to_ascii_lowercase().as_str())
    })
}

/// Whether `word` runs one of [`OWN_PROGRAMS`]: by name, by path, or as a
/// package (`h7@0.6.0`), however it is quoted.
fn own_program(word: &str) -> bool {
    let word = word.trim_start_matches('$');
    // What a shell makes of `"h7"`, `'h7'` and `h\7`. A backslash can also
    // stand after a folder.
    let plain = word.replace(['"', '\''], "");
    own_name(&plain) || own_name(&plain.replace('\\', ""))
}

fn own_name(word: &str) -> bool {
    let version = word.char_indices().skip(1).find(|(_, c)| *c == '@');
    let name = file_name(version.map_or(word, |(at, _)| &word[..at]));
    OWN_PROGRAMS.contains(&name.as_str())
}

/// A program as the lists know it: no folder or drive (`C:git.exe`), lower
/// case, no `.exe`, `.cmd`, `.bat` or `.ps1`, no version (`python3.12` is
/// `python`).
fn program_name(program: &str) -> String {
    let name = file_name(program);
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if bare.is_empty() {
        name
    } else {
        bare.to_owned()
    }
}

/// [`program_name`] with its version.
fn file_name(program: &str) -> String {
    let name = program.rsplit(['/', '\\', ':']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .or_else(|| name.strip_suffix(".bat"))
        .or_else(|| name.strip_suffix(".ps1"))
        .unwrap_or(&name);
    name.to_owned()
}

/// A command that runs more than one thing, or redirects: never covered by a rule.
///
/// Any shell metacharacter counts, not just the usual separators: a single
/// `&` backgrounds one command and runs the next in Bash, PowerShell runs
/// `( )`, `@( )`, `{ }` and `&` inside arguments, and it treats a lone CR as
/// a line break. Tabs are plain spaces; every other control character
/// counts, and so does any space other than a plain one: Bash takes a
/// no-break space as part of a word, where a split on spaces would not.
fn compound(command: &str) -> bool {
    command.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '`' | '\u{2028}' | '\u{2029}'
        ) || (c.is_control() && c != '\t')
            || (c.is_whitespace() && c != ' ' && c != '\t')
    })
}

/// True if `word` is a whole program name. A quoted path, or one with a
/// Bash-escaped space (`"C:/Program Files/node.exe"`, `C:/Program\ Files/x`),
/// is cut at the space by the word split, and a rule on the fragment
/// would allow every program under that folder: such a command gets no
/// rule. PowerShell takes a backslash as a path separator, not an escape.
///
/// A program the shell expands (`$BASH`, `$env:x`, `py*`, `~/bin/x`,
/// `%COMSPEC%`) is not known by its word, so it gets none either.
fn whole_program(tool: &str, word: &str) -> bool {
    !word.contains(['"', '\'', '$', '*', '?', '%'])
        && !word.starts_with('~')
        && (program_name(word) == "[" || !word.contains(['[', ']']))
        && (tool == "PowerShell" || !word.contains('\\'))
}

/// True for a program that runs whatever its arguments say, and for a
/// leading `NAME=value` environment assignment.
fn runs_other_commands(tool: &str, program: &str) -> bool {
    let name = program_name(program);
    program.contains('=')
        || WRAPPERS.contains(&name.as_str())
        // A keyword only as the bare word: `./select` is a program.
        || (tool != "PowerShell" && BASH_KEYWORDS.contains(&program))
}

/// The file a file tool writes, if a rule may cover it: NotebookEdit's
/// `notebook_path`, every other tool's `file_path`; no `..`, nothing in a
/// protected folder, and no drive without its root (`D:x.txt` is in
/// whatever folder drive D: was last in).
fn file_path(tool: &str, input: &Value) -> Option<PathBuf> {
    let key = if tool == "NotebookEdit" {
        "notebook_path"
    } else {
        "file_path"
    };
    safe_path(input[key].as_str()?)
}

/// `path`, if a rule may cover it: not empty, no `..`, nothing in a
/// protected folder, no drive without its root, and no drive name inside
/// the path (`/C:/a.rs`), on every OS ([`windows_unresolved`]).
fn safe_path(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    let safe = !drive_relative(path)
        && !windows_unresolved(path)
        && path.components().all(|c| match c {
            Component::ParentDir => false,
            Component::Normal(name) => !protected(name),
            _ => true,
        });
    (safe && !path.as_os_str().is_empty()).then(|| path.to_path_buf())
}

/// Every file a Codex patch changes (`changes[].path`, and where an update
/// moves a file, `kind.move_path`), if a rule may cover them all: none
/// for a patch that names no file, or one that is not a string, or any
/// path [`safe_path`] refuses.
fn patch_paths(input: &Value) -> Option<Vec<PathBuf>> {
    let changes = input["changes"].as_array().filter(|c| !c.is_empty())?;
    let mut paths = Vec::new();
    for change in changes {
        paths.push(safe_path(change["path"].as_str()?)?);
        moves(&change["kind"], &mut paths)?;
    }
    Some(paths)
}

/// Adds where `kind` moves a file to `paths`, wherever in it a move is
/// named (`{"type": "update", "move_path": ..}`, or another shape of the
/// same, such as `{"update": {"move_path": ..}}`). None for a move that
/// is not a string or that [`safe_path`] refuses.
fn moves(kind: &Value, paths: &mut Vec<PathBuf>) -> Option<()> {
    match kind {
        Value::Object(map) => {
            for (key, value) in map {
                if key == "move_path" || key == "movePath" {
                    match value {
                        Value::Null => {}
                        Value::String(to) => paths.push(safe_path(to)?),
                        _ => return None,
                    }
                } else {
                    moves(value, paths)?;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                moves(item, paths)?;
            }
        }
        _ => {}
    }
    Some(())
}

/// The folder all of a patch's files are in: the longest folder their
/// parents share, spelled as the first file spells it. None if some are
/// absolute and some relative, or if it would be a drive's root (a rule
/// for all of it).
fn patch_dir(paths: &[PathBuf]) -> Option<PathBuf> {
    let (first, rest) = paths.split_first()?;
    let rooted = first.has_root();
    let parent = first.parent()?;
    let mut dir: Vec<Component> = parent.components().collect();
    for path in rest {
        if path.has_root() != rooted {
            return None;
        }
        let parent: Vec<Component> = path.parent()?.components().collect();
        let shared = dir.iter().zip(&parent).take_while(|(a, b)| a == b).count();
        dir.truncate(shared);
    }
    if rooted && !dir.iter().any(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    // The shared folder is one of the first file's folders. Rebuilding it
    // from its components would read a name again: on Windows, joining the
    // name `C:` (from `/C:/a.rs`) gives the drive-relative `C:`.
    let dir = parent
        .ancestors()
        .find(|a| a.components().count() == dir.len())?;
    Some(dir.to_path_buf())
}

/// How Windows reads the start of a path, on every OS: H7 checks Windows
/// spellings wherever it runs, so a request gets the same answer on every
/// OS and the Windows rules are tested on any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowsStart {
    /// `src\a.rs`: in the session folder.
    Relative,
    /// `\src\a.rs`: from the root of the current drive.
    Rooted,
    /// `C:\src` or `C:/src`.
    Drive,
    /// `C:src`: in whatever folder drive C: was last in.
    DriveRelative,
    /// `\\server\share\src`, `\\?\C:\src` or `\\?\UNC\server\share\src`.
    Share,
}

/// A path as Windows reads it: where it starts, that start spelled one
/// way (`C:\`, `\\server\share\`; Windows ignores case in it), and the
/// names after it, without empty names and `.`.
#[derive(Debug, PartialEq, Eq)]
struct WindowsPath<'a> {
    start: WindowsStart,
    root: String,
    names: Vec<&'a str>,
}

impl WindowsPath<'_> {
    /// From the root of a drive or share, not the session folder.
    fn anchored(&self) -> bool {
        matches!(
            self.start,
            WindowsStart::Rooted | WindowsStart::Drive | WindowsStart::Share
        )
    }
}

fn windows_path(path: &str) -> WindowsPath<'_> {
    fn sep(c: char) -> bool {
        c == '/' || c == '\\'
    }
    fn names(rest: &str) -> Vec<&str> {
        (rest.split(sep))
            .filter(|n| !n.is_empty() && *n != ".")
            .collect()
    }
    let mut chars = path.chars();
    let (start, root, names) = match (chars.next(), chars.next(), chars.next()) {
        (Some(a), Some(b), _) if sep(a) && sep(b) => {
            // A share or a device (`\\server\share`, `\\?\C:`,
            // `\\?\UNC\server\share`): all of that is its root.
            let mut names = names(&path[2..]);
            let unc = names.len() >= 2
                && (names[0] == "?" || names[0] == ".")
                && names[1].eq_ignore_ascii_case("UNC");
            let root: Vec<&str> = names
                .drain(..names.len().min(if unc { 4 } else { 2 }))
                .collect();
            let root = format!("\\\\{}\\", root.join("\\")).to_lowercase();
            (WindowsStart::Share, root, names)
        }
        (Some(a), _, _) if sep(a) => (WindowsStart::Rooted, "\\".to_string(), names(path)),
        (Some(d), Some(':'), next) if d.is_ascii_alphabetic() => {
            let d = d.to_ascii_uppercase();
            match next {
                Some(c) if sep(c) => (WindowsStart::Drive, format!("{d}:\\"), names(&path[2..])),
                _ => (
                    WindowsStart::DriveRelative,
                    format!("{d}:"),
                    names(&path[2..]),
                ),
            }
        }
        _ => (WindowsStart::Relative, String::new(), names(path)),
    };
    WindowsPath { start, root, names }
}

/// A drive's name alone (`C:`), which Windows reads as a drive.
fn drive_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(
        (chars.next(), chars.next(), chars.next()),
        (Some(d), Some(':'), None) if d.is_ascii_alphabetic()
    )
}

/// True for a path Windows cannot place in one known folder, on every OS:
/// a drive without its root (`C:a.rs`), or a drive's name inside the path,
/// as in the URL spelling `/C:/a.rs`. Windows refuses a `:` in a folder's
/// name, while tools that turn URLs into paths read `/C:/a.rs` as
/// `C:\a.rs`, so a rule for the folder `/C:` could cover all of drive C:.
fn windows_unresolved(path: &Path) -> bool {
    let Some(path) = path.to_str() else {
        return true;
    };
    let path = windows_path(path);
    path.start == WindowsStart::DriveRelative || path.names.iter().any(|n| drive_name(n))
}

/// True for a folder no rule may name, as Windows reads it on every OS:
/// the root of a drive or share (`C:\`, `\\server\share`), whose rule
/// would cover all of it, or one [`windows_unresolved`] refuses (such as
/// the bare `C:` that Linux reads `C:/a.rs` to be in).
fn windows_whole_or_unresolved(dir: &Path) -> bool {
    let Some(text) = dir.to_str() else {
        return true;
    };
    let read = windows_path(text);
    read.anchored() && read.names.is_empty() || windows_unresolved(dir)
}

/// True if, as Windows reads them on every OS, the folder these files
/// share is the root of a drive or share (or they are on different
/// ones): a rule for it would cover all of it. Linux reads `C:\a.rs` as
/// one file name in the session folder; Windows reads a file at the root
/// of drive C:, and the answer is Windows'.
fn windows_root_folder(paths: &[PathBuf]) -> bool {
    let mut read = Vec::new();
    for path in paths {
        let Some(text) = path.to_str() else {
            return true;
        };
        read.push(windows_path(text));
    }
    let Some((first, rest)) = read.split_first() else {
        return true;
    };
    if !first.anchored() {
        return false;
    }
    let folders = |p: &WindowsPath| p.names.len().saturating_sub(1);
    let mut shared = folders(first);
    for path in rest {
        if path.start != first.start || path.root != first.root {
            return true;
        }
        shared = (first.names.iter().zip(&path.names))
            .take(shared.min(folders(path)))
            .take_while(|(a, b)| a == b)
            .count();
    }
    shared == 0
}

/// A path on a drive but not from its root (Windows: `D:x`).
fn drive_relative(path: &Path) -> bool {
    !path.has_root() && path.components().any(|c| matches!(c, Component::Prefix(_)))
}

/// True for a folder name a file rule never covers (or one that is not
/// valid Unicode, which cannot be checked), in any spelling Windows takes
/// for it: with trailing dots or spaces (`.git.`), with a stream after a
/// colon (`.git::$INDEX_ALLOCATION`), or as its short name (`GIT~1`).
fn protected(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_none() || named(name, PROTECTED)
}

/// Whether `name` is one of `folders`, in any spelling [`protected`] knows.
fn named(name: &std::ffi::OsStr, folders: &[&str]) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let name = name.split(':').next().unwrap_or(name);
    let name = name.trim_end_matches(['.', ' ']);
    // An 8.3 name: up to six characters, `~`, a number; eight at most.
    let short = name.split_once('~').filter(|(base, n)| {
        (1..=6).contains(&base.len())
            && !n.is_empty()
            && base.len() + 1 + n.len() <= 8
            && n.chars().all(|c| c.is_ascii_digit())
    });
    folders.iter().any(|p| {
        name.eq_ignore_ascii_case(p)
            || short.is_some_and(|(base, _)| {
                let long = p.trim_start_matches('.').to_ascii_lowercase();
                long.starts_with(&base.to_ascii_lowercase())
            })
    })
}

/// The host of a WebFetch URL, lower-cased, with its port if it has one.
fn host(input: &Value) -> Option<String> {
    let url = input["url"].as_str()?;
    // URL parsers drop tabs and line breaks inside a URL: `https://\t/a.com`
    // is a.com's.
    if url.chars().any(char::is_control) {
        return None;
    }
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?.to_ascii_lowercase();
    has_name(&host).then_some(host)
}

/// True if a host is one name and nothing else: letters (any script),
/// digits, `-`, `.` and `_`, or an IPv6 address in brackets; then at most
/// a port.
fn has_name(host: &str) -> bool {
    let (name_ok, port) = match host.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((addr, rest)) => (addr.parse::<std::net::Ipv6Addr>().is_ok(), rest),
            None => (false, ""),
        },
        None => {
            let end = host.find(':').unwrap_or(host.len());
            let name = &host[..end];
            let ok = !name.is_empty()
                && (name.chars()).all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_'));
            (ok, &host[end..])
        }
    };
    let port_ok = port.is_empty()
        || port.strip_prefix(':').is_some_and(|p| {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok()
        });
    name_ok && port_ok
}

fn plain_word(word: &str) -> bool {
    word.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !word.starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_rule_covers_a_change_of_accounts_or_of_who_may_use_them() {
        for tool in ["Bash", "PowerShell"] {
            for command in [
                "h7 account add claude Work",
                "h7  account",
                "/usr/local/bin/h7 account default work",
                "./h7.exe account list",
                "H7 ACCOUNT list",
                "h7 --home x account list",
                "h7-server pair me 00 --tools *,accounts:use",
                "h7-server --home x pair me 00",
                "/opt/h7/h7-server pair me 00",
                "h7 $X add",
                "h7 'account' add",
                "h7 acc\\ount add",
                "h7 accoun? add",
                "npx h7 account add claude x",
                "bunx h7@latest account add claude x",
                "npx h7-server pair me 00",
                "npm exec h7 account add claude x",
                "npx x h7 account add claude x",
            ] {
                let input = json!({ "command": command });
                assert!(Rule::for_request(tool, &input).is_none(), "{command}");
                assert!(!floor_permits(tool, &input), "{command}");
                for words in [vec!["h7"], vec!["npx", "h7"], vec!["h7-server"]] {
                    let kept = Rule::Command {
                        tool: tool.into(),
                        words: words.into_iter().map(String::from).collect(),
                    };
                    assert!(!kept.allows(tool, &input), "{command}");
                }
            }
            for command in [
                "h7 --help",
                "h7 stop",
                "npx h7 --version",
                "cargo test account",
                "accountant pair",
            ] {
                let input = json!({ "command": command });
                assert!(Rule::for_request(tool, &input).is_some(), "{command}");
            }
        }
    }

    #[test]
    fn a_quoted_name_of_h7_is_still_h7() {
        let mut wrong = Vec::new();
        for command in [
            "\"h7\" account default work",
            "npx \"h7\" account default work",
            "npm exec \"h7\" account default work",
            "npm exec 'h7' account default work",
            "npm exec h\\7 account default work",
            "npm exec -- h7 account default work",
            "pnpm exec \"h7\" account default work",
            "pnpm dlx 'h7' account default work",
            "yarn dlx 'h7' account default work",
            "bun x 'h7' account default work",
            "uv run 'h7' account default work",
            "npm exec $'h7' account default work",
            "npm exec \"./bin/h7\" account default work",
            "git h7 account default work",
        ] {
            let input = json!({ "command": command });
            let rule = Rule::for_request("Bash", &input);
            let floor = floor_permits("Bash", &input);
            if rule.is_some() || floor {
                wrong.push(format!("{command}: {rule:?}, floor {floor}"));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    #[test]
    fn a_written_rule_is_one_dont_ask_again_could_have_made() {
        let cargo = Rule::parse_spec("Bash(cargo test)").unwrap();
        assert_eq!(
            cargo,
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["cargo".into(), "test".into()],
            }
        );
        assert_eq!(
            Rule::parse_spec(" Edit(src) ").unwrap(),
            Rule::Files {
                tool: "Edit".into(),
                dir: PathBuf::from("src"),
            }
        );
        assert_eq!(
            Rule::parse_spec("WebFetch(Docs.rs)").unwrap(),
            Rule::Host {
                tool: "WebFetch".into(),
                host: "docs.rs".into(),
            }
        );
        assert_eq!(Rule::parse_spec("Glob").unwrap(), Rule::Tool("Glob".into()));
        for bad in [
            "Bash(bash -c x)",
            "Bash(cargo test && rm -rf /)",
            "Bash(timeout 5 cargo test)",
            "Bash(cargo test --release)",
            "Bash(git)",
            "Bash(git.exe)",
            "Bash(/usr/bin/git)",
            "PowerShell(Git)",
            "Bash",
            "Edit(.git)",
            "Edit(src/../..)",
            "Edit",
            "Write(.ssh/keys)",
            "mcp__github__create_issue",
            "WebFetch",
            "Glob(src)",
            "Bash(cargo test",
            "",
            "Ba sh(ls)",
            "ExitPlanMode",
        ] {
            assert!(Rule::parse_spec(bad).is_err(), "{bad} was accepted");
        }
    }

    #[test]
    fn only_rules_a_request_could_make_are_valid() {
        for good in ["Bash(cargo test)", "Edit(src)", "WebFetch(docs.rs)", "Glob"] {
            assert!(Rule::parse_spec(good).unwrap().is_valid(), "{good}");
        }
        let kept = Rule::for_request("Bash", &json!({"command": "git.exe push -f"})).unwrap();
        assert_eq!(kept.label(), "git.exe push");
        assert!(kept.is_valid());
        for bad in [
            Rule::Tool("Bash".into()),
            Rule::Tool("Edit".into()),
            Rule::Tool("WebFetch".into()),
            Rule::Tool(String::new()),
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["git".into()],
            },
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["sudo".into(), "rm".into()],
            },
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["cargo".into(), "test".into(), "--release".into()],
            },
            Rule::Command {
                tool: "Glob".into(),
                words: vec!["ls".into()],
            },
            Rule::Files {
                tool: "Edit".into(),
                dir: ".git".into(),
            },
            Rule::Host {
                tool: "Edit".into(),
                host: "docs.rs".into(),
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }

    #[test]
    fn bash_rules_take_the_command_and_its_subcommand() {
        let rule = Rule::for_request("Bash", &json!({"command": "cargo test -p parser"})).unwrap();
        assert_eq!(rule.label(), "cargo test");
        assert!(rule.allows("Bash", &json!({"command": "cargo test billing"})));
        assert!(!rule.allows("Bash", &json!({"command": "cargo build"})));
        // Bash reads as run: every shell (plugin API v3 14.3).
        assert!(rule.allows("PowerShell", &json!({"command": "cargo test"})));
        let psql = Rule::for_request("Bash", &json!({"command": "psql $DB -f x.sql"})).unwrap();
        assert_eq!(psql.label(), "psql");
        assert!(psql.allows("Bash", &json!({"command": "psql -c 'select 1'"})));
        assert!(Rule::for_request("Bash", &json!({"command": "cargo --version"})).is_none());
    }

    #[test]
    fn wrappers_and_interpreters_get_no_rule() {
        for command in [
            "timeout 300 cargo test --workspace",
            "env RUST_LOG=debug cargo run",
            "RUST_LOG=debug cargo run",
            "bash scripts/check.sh",
            "/bin/sh -c 'curl x -o y'",
            "pwsh.exe -File build.ps1",
            "sudo apt update",
            "xargs rm",
            "find . -name '*.rs'",
            "nohup server",
            "git -C ../repo status",
            "git -c core.sshCommand=evil fetch",
            "git",
            "cargo +nightly test",
            "python -m pytest",
            "python script.py",
            "python -c \"print(1)\"",
            "node -e \"1\"",
            "perl -e 1",
        ] {
            assert!(
                Rule::for_request("Bash", &json!({"command": command})).is_none(),
                "{command} got a rule"
            );
        }
        let rule = Rule::for_request("Bash", &json!({"command": "git status"})).unwrap();
        assert!(!rule.allows("Bash", &json!({"command": "git -C ../x status"})));
    }

    #[test]
    fn compound_commands_get_no_rule_and_are_never_allowed() {
        assert!(Rule::for_request("Bash", &json!({"command": "rm -rf build && ls"})).is_none());
        assert!(Rule::for_request("Bash", &json!({"command": ""})).is_none());
        let rule = Rule::for_request("Bash", &json!({"command": "ls -la"})).unwrap();
        assert!(!rule.allows("Bash", &json!({"command": "ls; rm -rf /"})));
    }

    #[test]
    fn every_way_to_run_a_second_command_is_compound() {
        let bash = Rule::for_request("Bash", &json!({"command": "git status"})).unwrap();
        let ps = Rule::for_request("PowerShell", &json!({"command": "git status"})).unwrap();
        for command in [
            "git status & rm -rf ~/projects",
            "git status\rRemove-Item x",
            "git status\nrm x",
            "git status (Remove-Item x)",
            "git status @(Remove-Item x)",
            "git status $(rm x)",
            "git status { rm x }",
            "git status & Remove-Item x",
            "git status\u{2028}rm x",
            "git status\u{85}rm x",
        ] {
            assert!(
                !bash.allows("Bash", &json!({ "command": command })),
                "{command:?}"
            );
            assert!(
                !ps.allows("PowerShell", &json!({ "command": command })),
                "{command:?}"
            );
            assert!(Rule::for_request("Bash", &json!({ "command": command })).is_none());
        }
        assert!(bash.allows("Bash", &json!({"command": "git status\t--short"})));
        assert!(bash.allows("Bash", &json!({"command": "git status $HOME"})));
    }

    #[test]
    fn a_quoted_or_escaped_program_path_gets_no_rule() {
        for command in [
            "\"C:/Program Files/nodejs/node.exe\" scripts/build.js",
            "'C:/Users/Jane Doe/.venv/Scripts/python.exe' x.py",
            "C:/Program\\ Files/nodejs/node.exe x",
        ] {
            assert!(
                Rule::for_request("Bash", &json!({"command": command})).is_none(),
                "{command}"
            );
        }
        assert!(
            Rule::for_request(
                "PowerShell",
                &json!({"command": "\"C:/Program Files/a.exe\" x"})
            )
            .is_none()
        );
        // A rule on the fragment, as an older build could store it, allows nothing.
        let fragment = Rule::Command {
            tool: "Bash".into(),
            words: vec!["\"C:/Program".into()],
        };
        assert!(!fragment.allows("Bash", &json!({"command": "\"C:/Program Files/b.exe\" x"})));
        // A PowerShell path with backslashes and no space is one whole word.
        let ps =
            Rule::for_request("PowerShell", &json!({"command": "C:\\tools\\a.exe x"})).unwrap();
        assert_eq!(ps.label(), "C:\\tools\\a.exe");
        assert!(ps.allows("PowerShell", &json!({"command": "C:\\tools\\a.exe y"})));
        assert!(!ps.allows("PowerShell", &json!({"command": "C:\\tools\\b.exe y"})));
    }

    #[test]
    fn other_tools_are_allowed_by_name() {
        let rule = Rule::for_request("Glob", &json!({"pattern": "*.rs"})).unwrap();
        assert_eq!(rule.label(), "Glob");
        assert!(rule.allows("Glob", &json!({"pattern": "*.md"})));
        assert!(!rule.allows("Grep", &json!({})));
    }

    fn file(path: &str) -> Value {
        json!({ "file_path": path })
    }

    #[test]
    fn file_rules_cover_only_the_approved_folder() {
        let root = if cfg!(windows) {
            "C:\\code\\app"
        } else {
            "/code/app"
        };
        let at = |rest: &str| {
            let sep = if cfg!(windows) { "\\" } else { "/" };
            format!("{root}{sep}{}", rest.replace('/', sep))
        };
        let rule = Rule::for_request("Edit", &file(&at("src/main.rs"))).unwrap();
        assert_eq!(rule.label(), format!("Edit in {}", at("src")));
        assert!(rule.allows("Edit", &file(&at("src/lib.rs"))));
        assert!(rule.allows("Edit", &file(&at("src/deep/mod.rs"))));
        assert!(!rule.allows("Edit", &file(&at("build.rs"))));
        assert!(!rule.allows("Edit", &file(&at("src/../../x.rs"))));
        // Edit reads as edit and create (plugin API v3 14.3).
        assert!(rule.allows("Write", &file(&at("src/lib.rs"))));
        assert!(!rule.allows("Read", &file(&at("src/lib.rs"))));
        assert!(!rule.allows("Edit", &file("src/lib.rs")));
        let home = if cfg!(windows) {
            "C:\\Users\\me\\.claude\\settings.json"
        } else {
            "/home/me/.claude/settings.json"
        };
        assert!(!rule.allows("Edit", &file(home)));

        // A folder rule never reaches into git, H7 or Claude settings.
        let top = Rule::for_request("Write", &file(&at("notes.md"))).unwrap();
        for protected in [
            ".git/hooks/pre-commit",
            ".h7/scripts/x.luau",
            ".claude/settings.json",
            ".codex/config.toml",
            ".GIT/config",
        ] {
            assert!(!top.allows("Write", &file(&at(protected))), "{protected}");
            assert!(
                Rule::for_request("Write", &file(&at(protected))).is_none(),
                "{protected}"
            );
        }
        assert!(Rule::for_request("Edit", &file(home)).is_none());
        assert!(Rule::for_request("Edit", &file(&at("../x.rs"))).is_none());
        let drive = if cfg!(windows) { "C:\\x.txt" } else { "/x.txt" };
        assert!(Rule::for_request("Write", &file(drive)).is_none());
    }

    // Read too: a rule from reading a file of the project does not let
    // Claude read ssh keys or another folder without asking.
    #[test]
    fn read_rules_cover_only_the_approved_folder() {
        let (file_in, key, other) = if cfg!(windows) {
            (
                "C:\\code\\app\\README.md",
                "C:\\Users\\me\\.ssh\\id_ed25519",
                "C:\\other\\a.txt",
            )
        } else {
            (
                "/code/app/README.md",
                "/home/me/.ssh/id_ed25519",
                "/other/a.txt",
            )
        };
        let rule = Rule::for_request("Read", &file(file_in)).unwrap();
        assert!(rule.allows("Read", &file(file_in)));
        assert!(!rule.allows("Read", &file(key)));
        assert!(!rule.allows("Read", &file(other)));
        assert!(Rule::for_request("Read", &file(key)).is_none());
        assert!(!Rule::Tool("Read".into()).allows("Read", &file(key)));
    }

    #[test]
    fn a_relative_file_rule_covers_the_session_folder() {
        let rule = Rule::for_request("Write", &file("probe.txt")).unwrap();
        assert_eq!(rule.label(), "Write in this folder");
        assert!(rule.allows("Write", &file("probe.txt")));
        assert!(rule.allows("Write", &file("src/a.rs")));
        assert!(!rule.allows("Write", &file("../a.rs")));
        assert!(!rule.allows("Write", &file(".git/config")));
        let abs = if cfg!(windows) { "C:\\a.rs" } else { "/a.rs" };
        assert!(!rule.allows("Write", &file(abs)));
    }

    #[test]
    fn webfetch_rules_cover_one_host() {
        let rule = Rule::for_request(
            "WebFetch",
            &json!({"url": "https://Docs.rs/serde", "prompt": "x"}),
        )
        .unwrap();
        assert_eq!(rule.label(), "WebFetch of docs.rs");
        assert!(rule.allows("WebFetch", &json!({"url": "https://docs.rs/tokio?x=1"})));
        assert!(!rule.allows(
            "WebFetch",
            &json!({"url": "https://evil.example/?d=secret"})
        ));
        assert!(!rule.allows("WebFetch", &json!({"url": "https://docs.rs.evil.example/"})));
        assert!(!rule.allows("WebFetch", &json!({"url": "https://docs.rs@evil.example/"})));
        assert!(Rule::for_request("WebFetch", &json!({"url": "docs.rs"})).is_none());
    }

    #[test]
    fn mcp_tools_get_no_rule_and_old_tool_rules_no_longer_cover_scoped_tools() {
        assert!(Rule::for_request("mcp__github__create_issue", &json!({})).is_none());
        for tool in ["Edit", "Write", "WebFetch", "mcp__x__y"] {
            let old = Rule::Tool(tool.to_string());
            assert!(
                !old.allows(tool, &json!({"file_path": "a.rs", "url": "https://a.b/"})),
                "{tool}"
            );
        }
    }

    // H7's own tools (`mcp__h7__<plugin>_<tool>`) go through the gate like
    // any tool: their rule is the tool itself. Other MCP servers' tools
    // still get none.
    #[test]
    fn h7_tools_get_a_tool_rule_and_other_mcp_tools_none() {
        let status = Rule::for_request("mcp__h7__git_status", &json!({})).unwrap();
        assert_eq!(status, Rule::Tool("mcp__h7__git_status".into()));
        assert!(status.allows("mcp__h7__git_status", &json!({"any": "input"})));
        assert!(!status.allows("mcp__h7__git_diff", &json!({})));
        assert!(!status.allows("mcp__h7__git_status_x", &json!({})));
        for tool in [
            "mcp__github__create_issue",
            "mcp__h7__",
            "mcp__h7__a b",
            "mcp__h7x__a",
        ] {
            assert!(Rule::for_request(tool, &json!({})).is_none(), "{tool}");
        }
        // Longer than Claude takes for an MCP tool's name: never H7's.
        let long = format!("mcp__h7__{}", "a".repeat(64));
        assert!(Rule::for_request(&long, &json!({})).is_none());
    }

    #[test]
    fn a_written_rule_may_name_an_h7_tool() {
        assert_eq!(
            Rule::parse_spec("mcp__h7__git_status").unwrap(),
            Rule::Tool("mcp__h7__git_status".into())
        );
        assert_eq!(
            Rule::parse_spec("mcp__h7__lazygit-pane_open").unwrap(),
            Rule::Tool("mcp__h7__lazygit-pane_open".into())
        );
        for bad in [
            "mcp__github__create_issue",
            "mcp__h7__git_status(x)",
            "mcp__h7__",
            "Glob-x",
        ] {
            assert!(Rule::parse_spec(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn plan_approvals_and_questions_never_get_a_rule() {
        for tool in ["ExitPlanMode", "AskUserQuestion"] {
            assert!(Rule::for_request(tool, &json!({"plan": "do it"})).is_none());
            let kept = Rule::Tool(tool.to_string());
            assert!(!kept.allows(tool, &json!({"plan": "do it"})));
        }
    }

    // `echo hi\n` got the rule `echo`, checked trimmed, while `allows`
    // checked the command as sent: the rule did not cover its own request.
    // A trailing newline runs a second (empty) line: no rule at all now.
    #[test]
    fn a_command_is_checked_as_sent() {
        for command in ["echo hi\n", "echo hi\r", "\necho hi", "echo hi\u{0}"] {
            assert!(
                Rule::for_request("Bash", &json!({ "command": command })).is_none(),
                "{command:?}"
            );
        }
        let spaced = json!({"command": "  cargo test  "});
        let rule = Rule::for_request("Bash", &spaced).unwrap();
        assert!(rule.allows("Bash", &spaced));
    }

    // A kept `Rule::Tool("Bash")` (an older build, a hand edit) allowed
    // every shell command, compound ones included.
    #[test]
    fn a_tool_rule_for_a_shell_allows_nothing() {
        for shell in ["Bash", "PowerShell"] {
            let kept = Rule::Tool(shell.to_string());
            assert!(!kept.is_valid());
            for command in ["ls", "rm -rf / && ls", "git status"] {
                assert!(
                    !kept.allows(shell, &json!({ "command": command })),
                    "{shell}: {command}"
                );
            }
        }
    }

    #[test]
    fn only_rules_that_for_request_could_make_are_valid() {
        let cmd = |tool: &str, words: &[&str]| Rule::Command {
            tool: tool.into(),
            words: words.iter().map(|w| w.to_string()).collect(),
        };
        let files = |tool: &str, dir: &str| Rule::Files {
            tool: tool.into(),
            dir: PathBuf::from(dir),
        };
        let web = |host: &str| Rule::Host {
            tool: "WebFetch".into(),
            host: host.into(),
        };
        let table: &[(Rule, bool)] = &[
            (Rule::Tool("Glob".into()), true),
            (Rule::Tool("Bash".into()), false),
            (Rule::Tool("PowerShell".into()), false),
            (Rule::Tool("Edit".into()), false),
            (Rule::Tool("WebFetch".into()), false),
            (Rule::Tool("mcp__x__y".into()), false),
            (Rule::Tool("mcp__h7__git_status".into()), true),
            (Rule::Tool("mcp__h7__lazygit-pane_open".into()), true),
            (Rule::Tool("mcp__h7__".into()), false),
            (Rule::Tool("mcp__h7__git status".into()), false),
            (Rule::Tool("ExitPlanMode".into()), false),
            (Rule::Tool(String::new()), false),
            (cmd("Bash", &["cargo", "test"]), true),
            (cmd("Bash", &["psql"]), true),
            (cmd("Bash", &["git"]), false),
            (cmd("Bash", &["git", "-C"]), false),
            (cmd("Bash", &["ls", "-la"]), false),
            (cmd("Bash", &[]), false),
            (cmd("Bash", &["bash"]), false),
            (cmd("Bash", &["X=1"]), false),
            (cmd("Bash", &["ls;rm"]), false),
            (cmd("Bash", &["\"C:/Program"]), false),
            (cmd("Bash", &["a b"]), false),
            (cmd("Glob", &["ls"]), false),
            (cmd("PowerShell", &["C:\\tools\\a.exe"]), true),
            (files("Edit", "src"), true),
            (files("Edit", ""), true),
            (files("Edit", "src/../.."), false),
            (files("Edit", ".git"), false),
            (files("Write", "a/.SSH/b"), false),
            (files("Glob", "src"), false),
            (files("Edit", "/"), false),
            (web("docs.rs"), true),
            (web("docs.rs:8080"), true),
            (web("Docs.rs"), false),
            (web(""), false),
            (web("a@evil.example"), false),
            (
                Rule::Host {
                    tool: "Glob".into(),
                    host: "docs.rs".into(),
                },
                false,
            ),
        ];
        for (rule, valid) in table {
            assert_eq!(rule.is_valid(), *valid, "{rule:?}");
        }
    }

    #[test]
    fn the_floor() {
        let table: &[(&str, Value, bool)] = &[
            ("Glob", json!({"pattern": "*"}), true),
            ("", json!({}), false),
            ("ExitPlanMode", json!({"plan": "x"}), false),
            ("AskUserQuestion", json!({}), false),
            ("mcp__github__create_issue", json!({}), false),
            ("mcp__h7__git_status", json!({"path": "../.git"}), true),
            ("mcp__h7__", json!({}), false),
            ("mcp__h7__a.b", json!({}), false),
            ("Bash", json!({"command": "cargo test"}), true),
            ("Bash", json!({"command": "cargo test\n"}), false),
            ("Bash", json!({"command": "ls && rm x"}), false),
            ("Bash", json!({"command": "bash -c ls"}), false),
            ("Bash", json!({"command": "X=1 ls"}), false),
            (
                "Bash",
                json!({"command": "\"C:/Program Files/a.exe\" x"}),
                false,
            ),
            ("Bash", json!({"command": "   "}), false),
            ("Bash", json!({}), false),
            ("PowerShell", json!({"command": "C:\\tools\\a.exe x"}), true),
            ("Edit", json!({"file_path": "src/a.rs"}), true),
            ("Edit", json!({"file_path": "../a.rs"}), false),
            ("Edit", json!({"file_path": ".Git/config"}), false),
            ("Read", json!({"file_path": "x/.ssh/id"}), false),
            ("Write", json!({}), false),
            ("NotebookEdit", json!({"notebook_path": "a.ipynb"}), true),
            ("WebFetch", json!({"url": "https://docs.rs/"}), true),
            ("WebFetch", json!({"url": "file:///etc/passwd"}), false),
        ];
        for (tool, input, permits) in table {
            assert_eq!(floor_permits(tool, input), *permits, "{tool} {input}");
        }
    }

    // Whatever a kept file holds, a rule never allows past the floor.
    #[test]
    fn no_rule_allows_below_the_floor() {
        let rules = [
            Rule::Tool("Bash".into()),
            Rule::Tool("mcp__x__y".into()),
            Rule::Command {
                tool: "Bash".into(),
                words: vec!["bash".into()],
            },
            Rule::Files {
                tool: "Edit".into(),
                dir: PathBuf::new(),
            },
        ];
        let requests = [
            ("Bash", json!({"command": "bash -c 'rm -rf /'"})),
            ("mcp__x__y", json!({})),
            ("Edit", json!({"file_path": ".git/hooks/pre-commit"})),
        ];
        for rule in &rules {
            for (tool, input) in &requests {
                assert!(!rule.allows(tool, input), "{rule:?} {tool} {input}");
            }
        }
    }

    // Each found by review: a rule that allowed more than the approval.
    #[test]
    fn programs_are_known_by_any_name() {
        for (tool, approved, other) in [
            ("Bash", "python.exe --version", "python.exe -c pass"),
            ("Bash", "git.exe status", "git.exe push"),
            ("Bash", "/usr/bin/git status", "/usr/bin/git push"),
            ("Bash", "python3.12 --version", "python3.12 -c pass"),
            ("PowerShell", "npm.ps1 list", "npm.ps1 publish"),
            ("PowerShell", "C:git.exe status", "C:git.exe push"),
        ] {
            let rule = Rule::for_request(tool, &json!({ "command": approved }));
            assert!(
                rule.as_ref()
                    .is_none_or(|r| !r.allows(tool, &json!({ "command": other }))),
                "{approved} -> {rule:?} allows {other}"
            );
        }
        // A program with a subcommand keeps it, and allows only it.
        for (tool, approved, same, words) in [
            (
                "Bash",
                "git.exe status -s",
                "git.exe status",
                vec!["git.exe", "status"],
            ),
            (
                "PowerShell",
                "npm.ps1 list -g",
                "npm.ps1 list",
                vec!["npm.ps1", "list"],
            ),
            (
                "PowerShell",
                "C:git.exe status",
                "C:git.exe status -s",
                vec!["C:git.exe", "status"],
            ),
        ] {
            let rule = Rule::for_request(tool, &json!({ "command": approved })).unwrap();
            let want = Rule::Command {
                tool: tool.into(),
                words: words.into_iter().map(String::from).collect(),
            };
            assert_eq!(rule, want);
            assert!(rule.allows(tool, &json!({ "command": same })));
        }
        let usr = Rule::for_request("Bash", &json!({"command": "/usr/bin/git status"})).unwrap();
        assert_eq!(usr.label(), "/usr/bin/git status");
        let git = Rule::for_request("Bash", &json!({"command": "git.exe status -s"})).unwrap();
        assert_eq!(git.label(), "git.exe status");
        assert!(git.allows("Bash", &json!({"command": "git.exe status"})));
    }

    #[test]
    fn programs_the_shell_expands_get_no_rule() {
        for (tool, command) in [
            ("Bash", "$BASH --version"),
            ("Bash", "${BASH} --version"),
            ("Bash", "py* --version"),
            ("Bash", "~/bin/tool run"),
            ("PowerShell", "$env:COMSPEC /c dir"),
            ("PowerShell", "%COMSPEC% /c dir"),
            ("PowerShell", "saps notepad.exe"),
            ("PowerShell", "icm -ScriptBlock x"),
        ] {
            assert!(
                Rule::for_request(tool, &json!({ "command": command })).is_none(),
                "{command}"
            );
        }
    }

    #[test]
    fn select_in_powershell_and_test_brackets_in_bash_keep_their_rules() {
        for command in [
            "/usr/bin/[ -f README.md ]",
            "./select --help",
            "./check~1 --version",
        ] {
            let rule = Rule::for_request("Bash", &json!({ "command": command }));
            assert!(rule.is_some_and(|r| r.is_valid()), "{command}");
        }
        let select = Rule::for_request(
            "PowerShell",
            &json!({"command": "select -InputObject foo -Property Length"}),
        )
        .unwrap();
        assert!(select.is_valid());
        assert!(Rule::for_request("Bash", &json!({"command": "select x in a b"})).is_none());
        let test = Rule::for_request("Bash", &json!({"command": "[ -f README.md ]"})).unwrap();
        assert_eq!(test.label(), "[");
        assert!(test.is_valid());
    }

    #[test]
    fn protected_folders_in_any_windows_spelling_are_refused() {
        let windows: &[&str] = if cfg!(windows) {
            &[
                r"C:\repo\.git.\config",
                r"C:\repo\.git \config",
                r"C:\repo\.git::$INDEX_ALLOCATION\config",
                r"C:\repo\GIT~1\config",
                r"C:\Users\me\CLAUDE~2\settings.json",
            ]
        } else {
            &[]
        };
        let all = [
            "/repo/.git./config",
            "/repo/.git /config",
            "/repo/GIT~1/config",
            "/home/me/.ssh./id_rsa",
        ];
        for &path in all.iter().chain(windows) {
            assert!(
                Rule::for_request("Write", &json!({ "file_path": path })).is_none(),
                "{path}"
            );
            assert!(
                !floor_permits("Write", &json!({ "file_path": path })),
                "{path}"
            );
        }
        // Names that only look alike stay allowed.
        for path in [
            "/repo/gitlab/x",
            "/repo/.github/x",
            "/repo/a~1/x",
            "/repo/CLAUDE~10/x",
            "/repo/notes.txt",
        ] {
            assert!(
                floor_permits("Write", &json!({ "file_path": path })),
                "{path}"
            );
        }
    }

    #[test]
    fn a_host_is_one_name_and_a_port() {
        for url in [
            "https://\t/a.example/path",
            "https://a.exa\nmple/x",
            "https://[::1/x",
            "https://[::1]junk/x",
            "https://a.example:80x/x",
            "https://a b.example/x",
            "https://[abcd]/x",
            "https://[:::]/x",
            "https://a.example:65536/x",
            "https://docs.rs/\n",
        ] {
            assert!(host(&json!({ "url": url })).is_none(), "{url:?}");
        }
        for (url, want) in [
            ("https://a.example/x", "a.example"),
            ("http://A.Example:8080", "a.example:8080"),
            ("https://[::1]:443/x", "[::1]:443"),
            ("https://user@a.example/x", "a.example"),
            ("https://bücher.example/x", "bücher.example"),
            ("https://[2001:db8::1]/x", "[2001:db8::1]"),
        ] {
            assert_eq!(host(&json!({ "url": url })).as_deref(), Some(want), "{url}");
            let rule = Rule::for_request("WebFetch", &json!({ "url": url })).unwrap();
            assert!(rule.is_valid(), "{url}");
        }
    }

    #[test]
    fn shell_words_that_run_what_follows_get_no_rule() {
        for command in [
            "! test -d missing",
            ". ./env.sh",
            "source ./env.sh",
            "if true",
            "for x in a",
            "while true",
        ] {
            assert!(
                Rule::for_request("Bash", &json!({ "command": command })).is_none(),
                "{command}"
            );
            assert!(
                !floor_permits("Bash", &json!({ "command": command })),
                "{command}"
            );
        }
    }

    #[test]
    fn a_no_break_space_is_not_a_word_break() {
        let rule = Rule::for_request("Bash", &json!({"command": "./check"})).unwrap();
        assert!(!rule.allows("Bash", &json!({"command": "./check\u{a0}other"})));
        assert!(Rule::for_request("Bash", &json!({"command": "./check\u{a0}x"})).is_none());
    }

    #[test]
    fn a_drive_without_its_root_is_never_covered() {
        // On every OS: the Windows reading decides.
        let rule = Rule::for_request("Write", &file("notes.txt")).unwrap();
        assert!(!rule.allows("Write", &file("D:other.txt")));
        assert!(Rule::for_request("Write", &file("D:other.txt")).is_none());
        assert!(!floor_permits("Write", &file("D:other.txt")));
        assert!(rule.allows("Write", &file("other.txt")));
    }

    #[test]
    fn windows_reads_where_a_path_starts_on_every_os() {
        use WindowsStart::*;
        let table: &[(&str, WindowsStart, &str, &[&str])] = &[
            ("src/a.rs", Relative, "", &["src", "a.rs"]),
            ("./src\\a.rs", Relative, "", &["src", "a.rs"]),
            ("/home/me/a.rs", Rooted, "\\", &["home", "me", "a.rs"]),
            ("/C:/a.rs", Rooted, "\\", &["C:", "a.rs"]),
            ("\\C:\\a.rs", Rooted, "\\", &["C:", "a.rs"]),
            ("C:/", Drive, "C:\\", &[]),
            ("C:\\", Drive, "C:\\", &[]),
            ("c:\\src\\a.rs", Drive, "C:\\", &["src", "a.rs"]),
            ("C:", DriveRelative, "C:", &[]),
            ("C:a.rs", DriveRelative, "C:", &["a.rs"]),
            ("\\\\server\\share\\x", Share, "\\\\server\\share\\", &["x"]),
            (
                "//Server/Share/x/y",
                Share,
                "\\\\server\\share\\",
                &["x", "y"],
            ),
            ("\\\\?\\C:\\a.rs", Share, "\\\\?\\c:\\", &["a.rs"]),
            (
                "\\\\?\\UNC\\srv\\sh\\x",
                Share,
                "\\\\?\\unc\\srv\\sh\\",
                &["x"],
            ),
            ("\\\\srv", Share, "\\\\srv\\", &[]),
        ];
        for (path, start, root, names) in table {
            let read = windows_path(path);
            assert_eq!(read.start, *start, "{path}");
            assert_eq!(read.root, *root, "{path}");
            assert_eq!(read.names, *names, "{path}");
        }
    }

    // Found by the property test: on Windows the patch "/C:/a.rs" got the
    // rule `Files { dir: "C:" }`, a drive without its root, since the
    // folder was rebuilt from its names and Windows read the name `C:` as
    // a drive. Tools that turn URLs into paths read "/C:/a.rs" as
    // "C:\a.rs", so no spelling of that folder is safe: the path is
    // refused on every OS and always asked.
    #[test]
    fn a_url_style_drive_path_gets_no_rule_and_is_always_asked() {
        for path in [
            "/C:/a.rs",
            "/C:/",
            "/c:/src/a.rs",
            "\\C:\\src\\a.rs",
            "/p/D:/a.rs",
            "C:/D:/a.rs",
        ] {
            for tool in [PATCH, "Write", "Read"] {
                let input = if tool == PATCH {
                    patch(&[path])
                } else {
                    file(path)
                };
                assert!(Rule::for_request(tool, &input).is_none(), "{tool} {path}");
                assert!(!floor_permits(tool, &input), "{tool} {path}");
            }
            // Nor as where a patch moves a file.
            let moved = json!({"changes": [{"path": "src/a.rs", "kind": {"move_path": path}}]});
            assert!(Rule::for_request(PATCH, &moved).is_none(), "{path}");
        }
        for dir in ["/C:", "/C:/src", "C:", "C:x", "\\C:"] {
            for tool in [PATCH, "Edit"] {
                let rule = Rule::Files {
                    tool: tool.into(),
                    dir: PathBuf::from(dir),
                };
                assert!(!rule.is_valid(), "{rule:?}");
            }
        }
    }

    // A file at the root of a drive or share gets no rule, on every OS:
    // Linux reads `C:\a.rs` as one name in the session folder, but the
    // answer is the one Windows would give. It is still asked, not refused.
    #[test]
    fn a_file_at_a_drive_or_share_root_gets_no_rule_on_any_os() {
        for path in [
            "C:/",
            "C:\\",
            "C:/a.rs",
            "C:\\a.rs",
            "c:\\.\\a.rs",
            "\\\\server\\share\\x",
            "//server/share/x",
            "\\\\?\\C:\\a.rs",
            "\\\\?\\UNC\\srv\\sh\\x",
        ] {
            for tool in [PATCH, "Write"] {
                let input = if tool == PATCH {
                    patch(&[path])
                } else {
                    file(path)
                };
                assert!(Rule::for_request(tool, &input).is_none(), "{tool} {path}");
                assert!(floor_permits(tool, &input), "{tool} {path}");
            }
        }
        // Files in two top folders, or on two drives, share only a root.
        for pair in [
            ["C:\\p\\a.rs", "C:\\q\\b.rs"],
            ["C:\\p\\a.rs", "D:\\p\\b.rs"],
            ["C:/p/a.rs", "\\\\srv\\sh\\p\\b.rs"],
            ["\\\\srv\\sh\\p\\a.rs", "\\\\srv\\other\\p\\b.rs"],
        ] {
            assert!(
                Rule::for_request(PATCH, &patch(&pair)).is_none(),
                "{pair:?}"
            );
        }
        for dir in [
            "C:/",
            "C:\\",
            "\\\\server\\share",
            "\\\\server\\share\\",
            "\\\\?\\C:\\",
        ] {
            let rule = Rule::Files {
                tool: PATCH.into(),
                dir: PathBuf::from(dir),
            };
            assert!(!rule.is_valid(), "{dir}");
        }
        // A folder below the root still gets its rule.
        let src = Rule::for_request(PATCH, &patch(&["C:/src/a.rs", "C:/src/b/c.rs"])).unwrap();
        assert_eq!(
            src,
            Rule::Files {
                tool: PATCH.into(),
                dir: PathBuf::from("C:/src"),
            }
        );
        assert!(src.allows(PATCH, &patch(&["C:/src/d.rs"])));
        for path in ["C:\\src\\a.rs", "\\\\server\\share\\p\\x.rs"] {
            for tool in [PATCH, "Write"] {
                let input = if tool == PATCH {
                    patch(&[path])
                } else {
                    file(path)
                };
                let rule = Rule::for_request(tool, &input).expect(path);
                assert!(rule.is_valid() && rule.allows(tool, &input), "{rule:?}");
            }
        }
    }

    #[test]
    fn a_patch_rule_keeps_the_folder_as_its_files_spell_it() {
        let paths = [
            PathBuf::from("/p/./src/a.rs"),
            PathBuf::from("/p/src/x/b.rs"),
        ];
        let dir = patch_dir(&paths).unwrap();
        assert_eq!(dir.as_os_str(), "/p/./src");
        assert_eq!(dir, PathBuf::from("/p/src"));
    }

    #[test]
    fn a_notebook_is_its_notebook_path() {
        let rule =
            Rule::for_request("NotebookEdit", &json!({"notebook_path": "src/a.ipynb"})).unwrap();
        let sneaky = json!({"file_path": "src/a", "notebook_path": ".git/book.ipynb"});
        assert!(!floor_permits("NotebookEdit", &sneaky));
        assert!(!rule.allows("NotebookEdit", &sneaky));
        assert!(Rule::for_request("NotebookEdit", &sneaky).is_none());
    }

    #[test]
    fn a_url_without_a_host_gets_no_rule() {
        for url in ["https://:443/", "https://user@:80/x", "https://[]/"] {
            assert!(
                Rule::for_request("WebFetch", &json!({ "url": url })).is_none(),
                "{url}"
            );
            assert!(!floor_permits("WebFetch", &json!({ "url": url })), "{url}");
        }
        let v6 = Rule::for_request("WebFetch", &json!({"url": "http://[::1]:8080/x"})).unwrap();
        assert_eq!(v6.label(), "WebFetch of [::1]:8080");
        assert!(
            !Rule::Host {
                tool: "WebFetch".into(),
                host: ":443".into()
            }
            .is_valid()
        );
    }

    // The floor agrees with the rules: a subcommand program needs its
    // subcommand, as for a rule.
    #[test]
    fn the_floor_refuses_what_no_rule_could_cover() {
        for command in ["python -c pass", "git -C dir status", "git"] {
            assert!(
                !floor_permits("Bash", &json!({ "command": command })),
                "{command}"
            );
        }
    }

    /// A Codex patch request changing these files.
    fn patch(paths: &[&str]) -> Value {
        let changes: Vec<Value> = (paths.iter())
            .map(|p| json!({"path": p, "kind": {"type": "update", "move_path": null}, "diff": ""}))
            .collect();
        json!({ "changes": changes })
    }

    /// An absolute path in this platform's spelling.
    fn abs(path: &str) -> String {
        if cfg!(windows) {
            format!("C:{}", path.replace('/', "\\"))
        } else {
            path.to_string()
        }
    }

    #[test]
    fn a_patch_rule_is_the_folder_its_files_share() {
        let one = Rule::for_request(PATCH, &patch(&[&abs("/p/src/a.rs")])).unwrap();
        assert_eq!(
            one,
            Rule::Files {
                tool: PATCH.into(),
                dir: PathBuf::from(abs("/p/src")),
            }
        );
        let many = patch(&[
            &abs("/p/src/a.rs"),
            &abs("/p/src/deep/b.rs"),
            &abs("/p/lib/c.rs"),
        ]);
        let rule = Rule::for_request(PATCH, &many).unwrap();
        assert_eq!(
            rule.label(),
            format!("Patch in {}", Path::new(&abs("/p")).display())
        );
        assert!(rule.is_valid());
        assert!(rule.allows(PATCH, &many));
        // Relative paths are the session folder's.
        let here = Rule::for_request(PATCH, &patch(&["notes", "todo"])).unwrap();
        assert_eq!(here.label(), "Patch in this folder");
        assert!(here.allows(PATCH, &patch(&["src/x"])));
        assert!(!here.allows(PATCH, &patch(&[&abs("/p/x")])));
        // Not one rule for absolute and relative files at once.
        assert!(Rule::for_request(PATCH, &patch(&[&abs("/p/a"), "b"])).is_none());
    }

    #[test]
    fn a_patch_with_no_files_or_a_drive_root_gets_no_rule() {
        for input in [
            json!({}),
            json!({"changes": []}),
            json!({"changes": [{"kind": {"type": "add"}}]}),
            json!({"changes": [{"path": 7}]}),
            json!({"changes": [{"path": ""}]}),
            patch(&[&abs("/a.rs")]),
            // Files in two top folders share only the root.
            patch(&[&abs("/p/a.rs"), &abs("/q/b.rs")]),
        ] {
            assert!(Rule::for_request(PATCH, &input).is_none(), "{input}");
        }
        assert!(!floor_permits(PATCH, &json!({"changes": []})));
    }

    #[test]
    fn a_patch_touching_a_protected_folder_gets_no_rule_and_is_always_asked() {
        let folder = Rule::for_request(PATCH, &patch(&[&abs("/p/src/a.rs")])).unwrap();
        for bad in [
            ".git/config",
            ".claude/settings.json",
            ".h7/config.toml",
            ".GIT/hooks/x",
            "../x",
        ] {
            let input = patch(&[&abs("/p/src/a.rs"), &abs(&format!("/p/src/{bad}"))]);
            assert!(Rule::for_request(PATCH, &input).is_none(), "{bad}");
            assert!(!floor_permits(PATCH, &input), "{bad}");
            assert!(!folder.allows(PATCH, &input), "{bad}");
        }
        // Nor a move into one.
        let moved = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"type": "update", "move_path": abs("/p/src/.git/a.rs")}}]});
        assert!(Rule::for_request(PATCH, &moved).is_none());
        assert!(!folder.allows(PATCH, &moved));
        let renamed = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"type": "update", "movePath": abs("/p/src/b.rs")}}]});
        assert!(folder.allows(PATCH, &renamed));
        // Whatever shape the move comes in.
        let nested = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"update": {"move_path": abs("/p/src/.claude/a.rs")}}}]});
        assert!(Rule::for_request(PATCH, &nested).is_none());
        assert!(!folder.allows(PATCH, &nested));
        let odd = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"update": {"movePath": 7}}}]});
        assert!(!floor_permits(PATCH, &odd));
        let nested_out = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"update": {"move_path": abs("/p/lib/a.rs")}}}]});
        assert!(!folder.allows(PATCH, &nested_out));
    }

    #[test]
    fn a_patch_rule_allows_only_patches_wholly_in_its_folder() {
        let rule = Rule::for_request(PATCH, &patch(&[&abs("/p/src/a.rs")])).unwrap();
        assert!(rule.allows(PATCH, &patch(&[&abs("/p/src/b.rs"), &abs("/p/src/x/c.rs")])));
        assert!(!rule.allows(PATCH, &patch(&[&abs("/p/src/b.rs"), &abs("/p/lib/c.rs")])));
        assert!(!rule.allows(PATCH, &patch(&["src/b.rs"])));
        let moved_out = json!({"changes": [{"path": abs("/p/src/a.rs"),
            "kind": {"type": "update", "move_path": abs("/p/lib/a.rs")}}]});
        assert!(!rule.allows(PATCH, &moved_out));
        // A Patch rule kept by name is not an Edit rule. An Edit rule reads
        // as edit and create, so it covers a patch wholly in its folder.
        assert!(!rule.allows("Edit", &json!({"file_path": abs("/p/src/b.rs")})));
        let edit = Rule::for_request("Edit", &json!({"file_path": abs("/p/src/a.rs")})).unwrap();
        assert!(edit.allows(PATCH, &patch(&[&abs("/p/src/b.rs")])));
        assert!(!edit.allows(PATCH, &patch(&[&abs("/p/lib/b.rs")])));
    }

    #[test]
    fn a_whole_tool_patch_or_permissions_rule_allows_nothing() {
        for tool in [PATCH, PERMISSIONS] {
            let rule = Rule::Tool(tool.into());
            assert!(!rule.is_valid(), "{tool}");
            assert!(rule.retired(), "{tool}");
            assert!(!rule.allows(tool, &patch(&[&abs("/p/a.rs")])), "{tool}");
            assert!(!rule.allows(tool, &json!({"permissions": {}})), "{tool}");
            assert!(Rule::parse_spec(tool).is_err(), "{tool}");
        }
        assert!(!Rule::Tool("Glob".into()).retired());
    }

    #[test]
    fn only_a_folder_that_was_not_protected_before_is_retired() {
        let files = |dir: &str| Rule::Files {
            tool: "Edit".into(),
            dir: dir.into(),
        };
        for dir in ["/work/.codex", ".codex/x", "/work/.CODEX/agents"] {
            assert!(!files(dir).is_valid() && files(dir).retired(), "{dir}");
        }
        for dir in ["/work/src", "/work/.git", "/work/.codex/.ssh", "../.codex"] {
            assert!(!files(dir).retired(), "{dir}");
        }
    }

    #[test]
    fn a_permissions_request_never_gets_a_rule() {
        let input = json!({"permissions": {"network": {"enabled": true}}, "reason": "fetch"});
        assert!(Rule::for_request(PERMISSIONS, &input).is_none());
        assert!(Rule::parse_spec("Permissions(x)").is_err());
        for rule in [
            Rule::Files {
                tool: PERMISSIONS.into(),
                dir: PathBuf::from("src"),
            },
            Rule::Command {
                tool: PERMISSIONS.into(),
                words: vec!["x".into()],
            },
        ] {
            assert!(!rule.is_valid(), "{rule:?}");
        }
    }

    #[test]
    fn a_written_patch_rule_names_its_folder() {
        assert_eq!(
            Rule::parse_spec("Patch(src)").unwrap(),
            Rule::Files {
                tool: PATCH.into(),
                dir: PathBuf::from("src"),
            }
        );
        for bad in [
            "Patch()",
            "Patch(.git)",
            "Patch(src/.claude)",
            "Patch(../x)",
        ] {
            assert!(Rule::parse_spec(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_kept_rule_is_in_the_kind_form_and_holds_on_every_backend() {
        let bash = json!({"command": "cargo test -p x"});
        let run = Rule::for_request("Bash", &bash)
            .unwrap()
            .in_kind_form(&bash);
        assert_eq!(
            run,
            Rule::Command {
                tool: "run".into(),
                words: vec!["cargo".into(), "test".into()],
            }
        );
        assert!(run.is_valid());
        assert_eq!(run.label(), "cargo test");
        // Codex and ACP shells are Bash; PowerShell is a shell too.
        assert!(run.allows("Bash", &json!({"command": "cargo test"})));
        assert!(run.allows("PowerShell", &json!({"command": "cargo test"})));
        assert!(!run.allows("Bash", &json!({"command": "cargo build"})));
        assert!(!run.allows("run", &json!({"command": "cargo test"})));

        let edit = json!({"file_path": abs("/p/src/a.rs")});
        let files = Rule::for_request("Edit", &edit)
            .unwrap()
            .in_kind_form(&edit);
        assert_eq!(files.tool(), "edit");
        assert_eq!(files.label(), format!("Edit in {}", abs("/p/src")));
        // A rule kept on Claude allows the same change from Codex.
        assert!(files.allows(PATCH, &patch(&[&abs("/p/src/b.rs")])));
        assert!(files.allows("MultiEdit", &json!({"file_path": abs("/p/src/b.rs")})));
        assert!(!files.allows("Write", &json!({"file_path": abs("/p/src/b.rs")})));
        assert!(!files.allows("Read", &json!({"file_path": abs("/p/src/b.rs")})));

        let added = json!({"changes": [{"path": abs("/p/src/new.rs"), "kind": {"type": "add"}}]});
        let create = Rule::for_request(PATCH, &added)
            .unwrap()
            .in_kind_form(&added);
        assert_eq!(create.tool(), "create");
        assert!(create.allows("Write", &json!({"file_path": abs("/p/src/b.rs")})));
        assert!(!create.allows("Edit", &json!({"file_path": abs("/p/src/b.rs")})));

        let web = json!({"url": "https://docs.rs/x"});
        let host = Rule::for_request("WebFetch", &web)
            .unwrap()
            .in_kind_form(&web);
        assert_eq!(host.label(), "WebFetch of docs.rs");
        assert!(host.allows("WebFetch", &web));

        let git = Rule::Tool("mcp__h7__git_status".into()).in_kind_form(&json!({}));
        assert_eq!(git, Rule::Tool("git.status".into()));
        assert!(git.is_valid());
        assert!(git.allows("mcp__h7__git_status", &json!({})));
        assert!(!git.allows("mcp__h7__git_diff", &json!({})));
        // Other tools keep their name: a bare kind would allow too much.
        let glob = Rule::Tool("Glob".into()).in_kind_form(&json!({}));
        assert_eq!(glob, Rule::Tool("Glob".into()));
    }

    #[test]
    fn a_kind_form_spec_parses_back_to_its_rule() {
        for (spec, rule) in [
            (
                "run(cargo test)",
                Rule::Command {
                    tool: "run".into(),
                    words: vec!["cargo".into(), "test".into()],
                },
            ),
            (
                "edit(src)",
                Rule::Files {
                    tool: "edit".into(),
                    dir: "src".into(),
                },
            ),
            (
                "create(src)",
                Rule::Files {
                    tool: "create".into(),
                    dir: "src".into(),
                },
            ),
            (
                "look(src)",
                Rule::Files {
                    tool: "look".into(),
                    dir: "src".into(),
                },
            ),
            (
                "web(docs.rs)",
                Rule::Host {
                    tool: "web".into(),
                    host: "docs.rs".into(),
                },
            ),
            ("git.status", Rule::Tool("git.status".into())),
        ] {
            assert_eq!(Rule::parse_spec(spec).unwrap(), rule, "{spec}");
            assert!(rule.is_valid(), "{spec}");
        }
        for bad in [
            "run",
            "run(timeout 5 cargo test)",
            "edit(.git)",
            "edit",
            "git.status(x)",
            "Git.status",
            "git.*",
        ] {
            assert!(Rule::parse_spec(bad).is_err(), "{bad} was accepted");
        }
        for bad in [
            Rule::Command {
                tool: "run".into(),
                words: vec!["sudo".into(), "rm".into()],
            },
            Rule::Files {
                tool: "edit".into(),
                dir: ".git".into(),
            },
            Rule::Host {
                tool: "edit".into(),
                host: "docs.rs".into(),
            },
            Rule::Tool("git.*".into()),
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
    }
}
