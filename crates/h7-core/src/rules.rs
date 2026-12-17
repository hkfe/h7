//! "Yes, and don't ask again this session": rules that allow later tool
//! calls like one the user approved, for the rest of the session.
//!
//! A shell command's rule is its program, plus the subcommand for tools
//! that have them (`cargo test`, `git push`); a compound command gets no
//! rule. Any other tool's rule is the tool itself (`Edit`, `WebFetch`).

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
        if command.is_empty() || compound(tool, command) {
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
                if compound(tool, command) {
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
/// A single `&` also starts a second command (`a & b` in Bash, and in
/// PowerShell 7). PowerShell has more ways: a `(...)` or `@(...)` argument
/// is run as a pipeline, a lone carriage return ends a statement, and a
/// `$variable` or `{ script block }` can be invoked, so those are refused too.
fn compound(tool: &str, command: &str) -> bool {
    let shared = ["&", "||", ";", "|", "`", "$(", ">", "<", "\n"];
    if shared.iter().any(|s| command.contains(s)) {
        return true;
    }
    tool == "PowerShell"
        && ["(", ")", "@", "{", "}", "$", "\r"]
            .iter()
            .any(|s| command.contains(s))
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
    fn a_single_ampersand_is_compound() {
        let rule = Rule::for_request("Bash", &json!({"command": "cargo test"})).unwrap();
        assert!(!rule.allows("Bash", &json!({"command": "cargo test & rm -rf ~"})));
        assert!(Rule::for_request("Bash", &json!({"command": "cargo test & rm -rf ~"})).is_none());
    }

    #[test]
    fn powershell_subexpressions_and_carriage_returns_are_compound() {
        let rule =
            Rule::for_request("PowerShell", &json!({"command": "cargo test -p parser"})).unwrap();
        assert_eq!(rule.label(), "cargo test");
        assert!(rule.allows("PowerShell", &json!({"command": "cargo test billing"})));
        for bad in [
            "cargo test (Remove-Item -Recurse -Force $HOME\\Documents)",
            "cargo test (Remove-Item -Recurse -Force C:\\src)",
            "cargo test @(Remove-Item C:\\src)",
            "cargo test\rRemove-Item -Recurse -Force C:\\src",
            "cargo test & Remove-Item C:\\src",
            "cargo test $x",
            "cargo test {Remove-Item C:\\src}",
        ] {
            assert!(
                !rule.allows("PowerShell", &json!({"command": bad})),
                "{bad}"
            );
            assert!(
                Rule::for_request("PowerShell", &json!({"command": bad})).is_none(),
                "{bad}"
            );
        }
    }

    #[test]
    fn other_tools_are_allowed_by_name() {
        let rule = Rule::for_request("Edit", &json!({"file_path": "a.rs"})).unwrap();
        assert_eq!(rule.label(), "Edit");
        assert!(rule.allows("Edit", &json!({"file_path": "b.rs"})));
        assert!(!rule.allows("Write", &json!({})));
    }
}
