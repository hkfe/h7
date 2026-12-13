//! The `/` menu: H7's built-ins, the user's Claude commands and skills,
//! the commands the CLI reported, and script commands.

use h7_core::{Kind, SlashCommand, Source};

/// H7's own commands. Every other `/x` goes to Claude as typed.
pub const BUILTINS: &[(&str, &str)] = &[
    ("clear", "Start a new chat in this folder"),
    ("model", "Switch the model: /model <name>"),
    (
        "mode",
        "Switch the permission mode: /mode <default|acceptEdits|plan>",
    ),
    ("resume", "Open another chat"),
    ("rename", "Name this chat in H7: /rename <name>"),
    (
        "pin",
        "Pin this chat to the top of the chat list (/unpin to undo)",
    ),
    ("help", "Keys and commands"),
    ("quit", "Leave H7"),
];

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub description: String,
}

/// All entries, without duplicates (the first source wins), in this order:
/// built-ins, scripts, the user's commands and skills, the CLI's list.
pub fn entries(
    commands: &[SlashCommand],
    cli: &[String],
    scripts: &[(String, String)],
) -> Vec<Entry> {
    let mut all: Vec<Entry> = Vec::new();
    let mut add = |name: &str, description: String| {
        if !all.iter().any(|e| e.name == name) {
            all.push(Entry {
                name: name.to_string(),
                description,
            });
        }
    };
    for (name, description) in BUILTINS {
        add(name, description.to_string());
    }
    for (name, description) in scripts {
        add(name, format!("{description} (script)"));
    }
    for command in commands {
        let source = match (command.source, command.kind) {
            (Source::User, Kind::Command) => "user command",
            (Source::Project, Kind::Command) => "project command",
            (Source::User, Kind::Skill) => "user skill",
            (Source::Project, Kind::Skill) => "project skill",
        };
        add(&command.name, format!("{} ({source})", command.description));
    }
    for name in cli {
        add(name, "Claude Code".to_string());
    }
    all
}

/// The word being typed when the input is a bare `/word`, else `None`.
pub fn query(input: &str) -> Option<&str> {
    let word = input.strip_prefix('/')?;
    (!word.contains(char::is_whitespace)).then_some(word)
}

/// Entries whose name starts with the query, then those containing it.
pub fn filter<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let query = query.to_lowercase();
    let mut starts: Vec<&Entry> = Vec::new();
    let mut contains: Vec<&Entry> = Vec::new();
    for entry in entries {
        let name = entry.name.to_lowercase();
        if name.starts_with(&query) {
            starts.push(entry);
        } else if name.contains(&query) {
            contains.push(entry);
        }
    }
    starts.extend(contains);
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str, kind: Kind) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: "does things".into(),
            source: Source::Project,
            kind,
        }
    }

    #[test]
    fn entries_merge_sources_without_duplicates() {
        let commands = [
            command("deploy", Kind::Command),
            command("tidy", Kind::Skill),
        ];
        let cli = [
            "compact".to_string(),
            "deploy".to_string(),
            "clear".to_string(),
        ];
        let scripts = [("hello".to_string(), "Say hello".to_string())];
        let all = entries(&commands, &cli, &scripts);
        let names: Vec<_> = all.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(
            names[BUILTINS.len()..],
            ["hello", "deploy", "tidy", "compact"]
        );
        assert_eq!(all.iter().filter(|e| e.name == "clear").count(), 1);
        assert_eq!(
            all[BUILTINS.len() + 1].description,
            "does things (project command)"
        );
    }

    #[test]
    fn the_menu_shows_only_while_typing_the_first_word() {
        assert_eq!(query("/mo"), Some("mo"));
        assert_eq!(query("/"), Some(""));
        assert_eq!(query("/model haiku"), None);
        assert_eq!(query("hello"), None);
    }

    #[test]
    fn filter_puts_prefix_matches_first() {
        let all = entries(&[command("commit-model", Kind::Command)], &[], &[]);
        let names: Vec<_> = filter(&all, "mod").iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["model", "mode", "commit-model"]);
    }
}
