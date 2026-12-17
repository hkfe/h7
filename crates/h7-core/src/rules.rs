//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`). Only a plain command, one
//! made of plain words and simple quoted strings, gets a rule or is
//! allowed by one: anything that could run a second command (`&`, `;`,
//! `|`, `$(...)`, PowerShell's `(...)` and `@(...)`) or redirect is
//! asked. Any other tool's rule is the tool itself (`Edit`, `WebFetch`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Programs whose second word is a subcommand worth keeping in a rule.
const SUBCOMMANDS: &[&str] = &[
    "cargo", "git", "npm", "npx", "bun", "bunx", "pnpm", "yarn", "go", "docker", "kubectl", "make",
    "python", "python3", "py", "uv", "pip", "dotnet", "gh", "deno", "node",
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
        if command.is_empty() || !plain_command(tool, command) {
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
                if !plain_command(tool, command) {
                    return false;
                }
                let mut given = command.split_whitespace();
                words.iter().all(|w| given.next() == Some(w.as_str()))
            }
        }
    }
}

/// True if the command is one program with plain arguments, the same in
/// Bash and PowerShell: words of `A-Z a-z 0-9 _ . / : = @ % + -`, and
/// quoted strings of printable ASCII with no `$`, backtick, backslash,
/// `(`, `)`, `&`, `{`, `}` or `!`. An allow-list, so nothing that chains,
/// substitutes, groups, expands or redirects (`&`, `;`, `|`, `$(`, `(`,
/// `@(`, `>`, a newline) can ride along with an allowed command.
/// PowerShell also takes a backslash, for Windows paths: unlike Bash's,
/// it escapes nothing there.
fn plain_command(tool: &str, command: &str) -> bool {
    let mut quote: Option<char> = None;
    for c in command.chars() {
        if c == '\\' && tool == "PowerShell" {
            continue;
        }
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {
                let printable = c == ' ' || c.is_ascii_graphic();
                if !printable || "$`\\(){}&!".contains(c) {
                    return false;
                }
            }
            None if c == '\'' || c == '"' => quote = Some(c),
            None => {
                let plain = c == ' ' || c == '\t' || c.is_ascii_alphanumeric();
                if !plain && !"_./:=@%+-".contains(c) {
                    return false;
                }
            }
        }
    }
    quote.is_none()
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
        let psql = Rule::for_request("Bash", &json!({"command": "psql -f x.sql"})).unwrap();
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
    fn chained_or_substituted_commands_are_never_allowed() {
        let git = Rule::for_request("Bash", &json!({"command": "git status"})).unwrap();
        let ps = Rule::for_request("PowerShell", &json!({"command": "git log"})).unwrap();
        for command in [
            "git status & rm -rf ~/Documents",
            "git status &rm -rf ~",
            "git status $(rm -rf ~)",
            "git status `rm -rf ~`",
            "git status \"$(rm -rf ~)\"",
            "git status ${IFS}",
            "git status {a,b}",
            "git status <(rm x)",
            "git status \\; rm x",
            "git status \\' ; rm x ; '",
            "git status \nrm x",
            "git status 'unclosed",
        ] {
            assert!(
                !git.allows("Bash", &json!({"command": command})),
                "{command}"
            );
            assert!(
                Rule::for_request("Bash", &json!({"command": command})).is_none(),
                "{command}"
            );
        }
        for command in [
            "git log (Remove-Item -Recurse -Force $HOME\\Documents)",
            "git log @(Remove-Item x)",
            "git log $(Remove-Item x)",
            "git log & Remove-Item x",
            "git log {Remove-Item x}",
            "git log \"$(Remove-Item x)\"",
            "git log 'x\u{2019}; Remove-Item x; \u{2019}'",
        ] {
            assert!(
                !ps.allows("PowerShell", &json!({"command": command})),
                "{command}"
            );
            assert!(
                Rule::for_request("PowerShell", &json!({"command": command})).is_none(),
                "{command}"
            );
        }
        assert!(ps.allows(
            "PowerShell",
            &json!({"command": "git log -- C:\\Users\\a\\b.rs 'C:\\x y'"})
        ));
        assert!(git.allows(
            "Bash",
            &json!({"command": "git status --short -- src/a.rs"})
        ));
        assert!(ps.allows(
            "PowerShell",
            &json!({"command": "git log -n 5 --format='%h %s'"})
        ));
        assert!(ps.allows(
            "PowerShell",
            &json!({"command": "git log --grep \"fix: a; b | c\""})
        ));
    }

    #[test]
    fn other_tools_are_allowed_by_name() {
        let rule = Rule::for_request("Edit", &json!({"file_path": "a.rs"})).unwrap();
        assert_eq!(rule.label(), "Edit");
        assert!(rule.allows("Edit", &json!({"file_path": "b.rs"})));
        assert!(!rule.allows("Write", &json!({})));
    }
}
