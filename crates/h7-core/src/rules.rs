//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`); a compound command gets no
//! rule. A file tool's rule is the folder of the file it was approved
//! for (never `.git`, `.h7`, `.claude` or `.ssh`), WebFetch's is the host,
//! and MCP tools get none. Any other tool's rule is the tool itself.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Programs whose second word is a subcommand worth keeping in a rule.
const SUBCOMMANDS: &[&str] = &[
    "cargo", "git", "npm", "npx", "bun", "bunx", "pnpm", "yarn", "go", "docker", "kubectl", "make",
    "python", "python3", "py", "uv", "pip", "dotnet", "gh", "deno", "node",
];

/// Shell tools: their rule is about the command they run.
const SHELLS: &[&str] = &["Bash", "PowerShell"];

/// Tools that write a file: their rule is about the folder it is in.
const FILE_TOOLS: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit"];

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
        let mut kept = vec![first.clone()];
        if SUBCOMMANDS.contains(&first.as_str())
            && let Some(second) = words.next()
            && plain_word(second)
        {
            kept.push(second.to_string());
        }
        Some(Rule::Command {
            tool: tool.to_string(),
            words: kept,
        })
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
                if compound(command) {
                    return false;
                }
                let mut given = command.split_whitespace();
                words.iter().all(|w| given.next() == Some(w.as_str()))
            }
        }
    }
}

/// A command that runs more than one thing, or redirects: never covered by a rule.
fn compound(command: &str) -> bool {
    ["&&", "||", ";", "|", "`", "$(", ">", "<", "\n"]
        .iter()
        .any(|s| command.contains(s))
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
    fn bash_rules_take_the_command_and_its_subcommand() {
        let rule = Rule::for_request("Bash", &json!({"command": "cargo test -p parser"})).unwrap();
        assert_eq!(rule.label(), "cargo test");
        assert!(rule.allows("Bash", &json!({"command": "cargo test billing"})));
        assert!(!rule.allows("Bash", &json!({"command": "cargo build"})));
        assert!(!rule.allows("PowerShell", &json!({"command": "cargo test"})));
        let psql = Rule::for_request("Bash", &json!({"command": "psql $DB -f x.sql"})).unwrap();
        assert_eq!(psql.label(), "psql");
        assert!(psql.allows("Bash", &json!({"command": "psql -c 'select 1'"})));
        assert_eq!(
            Rule::for_request("Bash", &json!({"command": "cargo --version"}))
                .unwrap()
                .label(),
            "cargo"
        );
    }

    #[test]
    fn compound_commands_get_no_rule_and_are_never_allowed() {
        assert!(Rule::for_request("Bash", &json!({"command": "rm -rf build && ls"})).is_none());
        assert!(Rule::for_request("Bash", &json!({"command": ""})).is_none());
        let rule = Rule::for_request("Bash", &json!({"command": "ls -la"})).unwrap();
        assert!(!rule.allows("Bash", &json!({"command": "ls; rm -rf /"})));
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
}
