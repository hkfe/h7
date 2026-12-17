//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`); a compound command gets no
//! rule, and neither does a command whose program runs another command
//! or arbitrary code (`timeout`, `env`, `bash`, `python -c`, `git -C`),
//! since that rule would allow anything behind it. Any other tool's rule
//! is the tool itself (`Edit`, `WebFetch`).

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// Any call of this tool.
    Tool(String),
    /// Shell commands whose leading words are these.
    Command { tool: String, words: Vec<String> },
}

impl Rule {
    /// The rule "don't ask again" would add for this request, if any.
    pub fn for_request(tool: &str, input: &Value) -> Option<Rule> {
        if !SHELLS.contains(&tool) {
            return (!tool.is_empty()).then(|| Rule::Tool(tool.to_string()));
        }
        let command = input["command"].as_str()?.trim();
        if command.is_empty() || compound(command) {
            return None;
        }
        let mut words = command.split_whitespace();
        let first = words.next()?.to_string();
        if runs_other_commands(&first) {
            return None;
        }
        let mut kept = vec![first.clone()];
        if SUBCOMMANDS.contains(&first.as_str()) {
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

    /// How the approval box names it: `cargo test`, `psql`, `Edit`.
    pub fn label(&self) -> String {
        match self {
            Rule::Tool(tool) => tool.clone(),
            Rule::Command { words, .. } => words.join(" "),
        }
    }

    /// True if this rule allows the request.
    pub fn allows(&self, tool: &str, input: &Value) -> bool {
        match self {
            Rule::Tool(t) => t == tool,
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

/// True for a program that runs whatever its arguments say, and for a
/// leading `NAME=value` environment assignment.
fn runs_other_commands(program: &str) -> bool {
    if program.contains('=') {
        return true;
    }
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    let name = name.to_ascii_lowercase();
    let name = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .or_else(|| name.strip_suffix(".bat"))
        .unwrap_or(&name);
    WRAPPERS.contains(&name)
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
    fn other_tools_are_allowed_by_name() {
        let rule = Rule::for_request("Edit", &json!({"file_path": "a.rs"})).unwrap();
        assert_eq!(rule.label(), "Edit");
        assert!(rule.allows("Edit", &json!({"file_path": "b.rs"})));
        assert!(!rule.allows("Write", &json!({})));
    }
}
