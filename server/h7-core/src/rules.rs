//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`); a compound command gets no
//! rule, and neither does a command whose program runs another command
//! or arbitrary code (`timeout`, `env`, `bash`, `python -c`, `git -C`),
//! since that rule would allow anything behind it. A file tool's rule is
//! the folder of the file it was approved for (never `.git`, `.h7`,
//! `.claude` or `.ssh`), WebFetch's is the host, and MCP tools, plan
//! approvals and questions get none. Any other tool's rule is the tool
//! itself.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
];

/// Shell tools: their rule is about the command they run.
const SHELLS: &[&str] = &["Bash", "PowerShell"];

/// Tools that exist to ask the user something (approve a plan, answer a
/// question): they never get a rule, and a kept rule never answers them.
const CHECKPOINTS: &[&str] = &["ExitPlanMode", "AskUserQuestion"];

/// Tools that read or write a file: their rule is about the folder it is in.
const FILE_TOOLS: &[&str] = &["Read", "Edit", "MultiEdit", "Write", "NotebookEdit"];

/// Folders a file rule never covers: Claude's, H7's and git's settings,
/// hooks and scripts, and ssh keys. An edit in them is always asked.
const PROTECTED: &[&str] = &[".git", ".h7", ".claude", ".ssh"];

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
        if CHECKPOINTS.contains(&tool) {
            return None;
        }
        if FILE_TOOLS.contains(&tool) {
            let path = file_path(input)?;
            let dir = path.parent()?;
            // A file at the root of a drive would make a rule for all of it.
            if path.has_root() && !dir.components().any(|c| matches!(c, Component::Normal(_))) {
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
            return None;
        }
        if !SHELLS.contains(&tool) {
            return (!tool.is_empty()).then(|| Rule::Tool(tool.to_string()));
        }
        let command = input["command"].as_str()?.trim();
        if command.is_empty() || compound(command) {
            return None;
        }
        let mut words = command.split_whitespace();
        let first = words.next()?.to_string();
        if !whole_program(tool, &first) || runs_other_commands(&first) {
            return None;
        }
        let mut kept = vec![first.clone()];
        if SUBCOMMANDS.contains(&program_name(&first).as_str()) {
            // `git -C dir`, `cargo +nightly`, `python -c`, `python x.py` or a
            // bare `git`: the program decides what runs, so no rule.
            let second = words.next().filter(|w| plain_word(w))?;
            kept.push(second.to_string());
        }
        Some(Rule::Command {
            tool: tool.to_string(),
            words: kept,
        })
    }

    /// The rule a written entry names (`[approvals] allow` in config.toml):
    /// `Bash(cargo test)`, `Edit(src)`, `WebFetch(docs.rs)` or a bare tool
    /// such as `Glob`. Only a rule "don't ask again" could have made, saying
    /// exactly what it covers: never a compound command, a wrapper, a
    /// protected folder, an MCP tool, or more words than the rule keeps.
    pub fn parse_spec(spec: &str) -> Result<Rule, String> {
        let spec = spec.trim();
        let refuse = |why: &str| Err(format!("{spec:?}: {why}"));
        let (tool, inner) = match spec.split_once('(') {
            Some((tool, rest)) => match rest.strip_suffix(')') {
                Some(inner) => (tool.trim(), Some(inner.trim())),
                None => return refuse("a `(` with no closing `)`"),
            },
            None => (spec, None),
        };
        if tool.is_empty() || !tool.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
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
                "H7 keeps no rule for this (a compound command, a wrapper, a protected folder or an MCP tool)",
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

    /// True if "don't ask again" could have made this rule: what a file
    /// says (`rules.json`) is held to that, so an edited entry such as
    /// `Tool("Bash")` or `Command(["git"])` allows nothing.
    pub fn well_formed(&self) -> bool {
        let input = match self {
            Rule::Tool(_) => serde_json::json!({}),
            Rule::Command { words, .. } => serde_json::json!({ "command": words.join(" ") }),
            Rule::Files { dir, .. } => {
                serde_json::json!({ "file_path": dir.join("file").to_string_lossy() })
            }
            Rule::Host { host, .. } => serde_json::json!({ "url": format!("https://{host}/") }),
        };
        let tool = match self {
            Rule::Tool(tool) => tool,
            Rule::Command { tool, .. } | Rule::Files { tool, .. } | Rule::Host { tool, .. } => tool,
        };
        Rule::for_request(tool, &input).as_ref() == Some(self)
    }

    /// How the approval box names it: `cargo test`, `psql`,
    /// `Edit in this folder`, `Write in C:\\code\\src`, `WebFetch of docs.rs`.
    pub fn label(&self) -> String {
        match self {
            Rule::Tool(tool) => tool.clone(),
            Rule::Command { words, .. } => words.join(" "),
            Rule::Files { tool, dir } if dir.as_os_str().is_empty() => {
                format!("{tool} in this folder")
            }
            Rule::Files { tool, dir } => format!("{tool} in {}", dir.display()),
            Rule::Host { tool, host } => format!("{tool} of {host}"),
        }
    }

    /// True if this rule allows the request.
    pub fn allows(&self, tool: &str, input: &Value) -> bool {
        if CHECKPOINTS.contains(&tool) {
            return false;
        }
        match self {
            // A rule kept from before file tools, WebFetch and MCP tools
            // had scopes covers none of them.
            Rule::Tool(t) => {
                t == tool
                    && !FILE_TOOLS.contains(&tool)
                    && tool != "WebFetch"
                    && !tool.starts_with("mcp__")
            }
            Rule::Files { tool: t, dir } => {
                t == tool
                    && file_path(input).is_some_and(|path| {
                        path.has_root() == dir.has_root() && path.starts_with(dir)
                    })
            }
            Rule::Host { tool: t, host: h } => t == tool && host(input).as_ref() == Some(h),
            Rule::Command { tool: t, words } => {
                if t != tool {
                    return false;
                }
                let Some(command) = input["command"].as_str() else {
                    return false;
                };
                if compound(command) || !words.first().is_some_and(|w| whole_program(tool, w)) {
                    return false;
                }
                let mut given = command.split_whitespace();
                words.iter().all(|w| given.next() == Some(w.as_str()))
            }
        }
    }
}

/// A command that runs more than one thing, or redirects: never covered by a rule.
///
/// Any shell metacharacter counts, not just the usual separators: a single
/// `&` backgrounds one command and runs the next in Bash, PowerShell runs
/// `( )`, `@( )`, `{ }` and `&` inside arguments, and it treats a lone CR as
/// a line break. Tabs are plain spaces; every other control character counts.
fn compound(command: &str) -> bool {
    command.chars().any(|c| {
        matches!(
            c,
            '&' | '|' | ';' | '<' | '>' | '(' | ')' | '{' | '}' | '`' | '\u{2028}' | '\u{2029}'
        ) || (c.is_control() && c != '\t')
    })
}

/// True if `word` is a whole program name. A quoted path, or one with a
/// Bash-escaped space (`"C:/Program Files/node.exe"`, `C:/Program\ Files/x`),
/// is cut at the space by the word split, and a rule on the fragment
/// would allow every program under that folder: such a command gets no
/// rule. PowerShell takes a backslash as a path separator, not an escape.
fn whole_program(tool: &str, word: &str) -> bool {
    !word.contains(['"', '\'']) && (tool == "PowerShell" || !word.contains('\\'))
}

/// True for a program that runs whatever its arguments say, and for a
/// leading `NAME=value` environment assignment.
fn runs_other_commands(program: &str) -> bool {
    if program.contains('=') {
        return true;
    }
    WRAPPERS.contains(&program_name(program).as_str())
}

/// The program's name: no folder, lowercase, no `.exe`, `.cmd` or `.bat`
/// (`/usr/bin/git`, `Git`, `git.exe` are all `git`).
fn program_name(program: &str) -> String {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .or_else(|| name.strip_suffix(".bat"))
        .unwrap_or(&name);
    name.to_string()
}

/// The file a file tool writes, if a rule may cover it: no `..`, nothing
/// in a protected folder.
fn file_path(input: &Value) -> Option<PathBuf> {
    let path = input["file_path"]
        .as_str()
        .or_else(|| input["notebook_path"].as_str())?;
    let path = Path::new(path);
    let safe = path.components().all(|c| match c {
        Component::ParentDir => false,
        Component::Normal(name) => !PROTECTED
            .iter()
            .any(|p| name.to_str().is_none_or(|n| n.eq_ignore_ascii_case(p))),
        _ => true,
    });
    (safe && !path.as_os_str().is_empty()).then(|| path.to_path_buf())
}

/// The host of a WebFetch URL, lower-cased, with its port if it has one.
fn host(input: &Value) -> Option<String> {
    let url = input["url"].as_str()?.trim();
    let (scheme, rest) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let authority = rest.split(['/', '?', '#', '\\']).next()?;
    let host = authority.rsplit('@').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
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
    fn only_rules_a_request_could_make_are_well_formed() {
        for good in ["Bash(cargo test)", "Edit(src)", "WebFetch(docs.rs)", "Glob"] {
            assert!(Rule::parse_spec(good).unwrap().well_formed(), "{good}");
        }
        let kept = Rule::for_request("Bash", &json!({"command": "git.exe push -f"})).unwrap();
        assert_eq!(kept.label(), "git.exe push");
        assert!(kept.well_formed());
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
            assert!(!bad.well_formed(), "{bad:?}");
        }
    }

    #[test]
    fn bash_rules_take_the_command_and_its_subcommand() {
        let rule = Rule::for_request("Bash", &json!({"command": "cargo test -p parser"})).unwrap();
        assert_eq!(rule.label(), "cargo test");
        assert!(rule.allows("Bash", &json!({"command": "cargo test billing"})));
        assert!(!rule.allows("Bash", &json!({"command": "cargo build"})));
        assert!(!rule.allows("PowerShell", &json!({"command": "cargo test"})));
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
        assert!(!rule.allows("Write", &file(&at("src/lib.rs"))));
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

    #[test]
    fn plan_approvals_and_questions_never_get_a_rule() {
        for tool in ["ExitPlanMode", "AskUserQuestion"] {
            assert!(Rule::for_request(tool, &json!({"plan": "do it"})).is_none());
            let kept = Rule::Tool(tool.to_string());
            assert!(!kept.allows(tool, &json!({"plan": "do it"})));
        }
    }
}
