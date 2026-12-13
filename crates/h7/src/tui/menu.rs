//! The `/` menu: H7's built-ins, script commands, the user's and the
//! project's Claude commands and skills, and the commands the CLI reported
//! (Claude Code's own and plugins'). Every entry says where it comes from;
//! when two share a name, both are listed and the one that runs is marked.

use h7_core::{Kind, SlashCommand, Source};
use h7_lua::ScriptCommand;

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

/// Where an entry comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum Origin {
    H7,
    /// A Luau script, by file name.
    Script(String),
    Skill(Source),
    Command(Source),
}

impl Origin {
    /// The short tag shown at the right of a menu row.
    pub fn tag(&self) -> String {
        match self {
            Origin::Script(file) => format!("script · {file}"),
            Origin::Skill(Source::User) => "skill · user".into(),
            Origin::Skill(Source::Project) => "skill · project".into(),
            _ => self.group().into(),
        }
    }

    /// The group `/help` lists it under.
    pub fn group(&self) -> &'static str {
        match self {
            Origin::H7 => "h7",
            Origin::Script(_) => "script",
            Origin::Skill(Source::User | Source::Project) => "skill",
            Origin::Skill(Source::Claude) | Origin::Command(Source::Claude) => "claude",
            Origin::Skill(Source::Plugin) | Origin::Command(Source::Plugin) => "plugin",
            Origin::Command(Source::User) => "user",
            Origin::Command(Source::Project) => "project",
        }
    }

    /// The order H7 believes a name is resolved in: H7 handles its own
    /// commands, then scripts; the rest goes to Claude Code, where its own
    /// commands come first, then skills, then commands (the user's before
    /// the project's), then plugins'.
    fn rank(&self) -> u8 {
        match self {
            Origin::H7 => 0,
            Origin::Script(_) => 1,
            Origin::Command(Source::Claude) | Origin::Skill(Source::Claude) => 2,
            Origin::Skill(Source::User) => 3,
            Origin::Skill(Source::Project) => 4,
            Origin::Command(Source::User) => 5,
            Origin::Command(Source::Project) => 6,
            Origin::Command(Source::Plugin) | Origin::Skill(Source::Plugin) => 7,
        }
    }
}

/// The help groups, in the order `/help` lists them.
pub const GROUPS: &[&str] = &[
    "h7", "script", "skill", "user", "project", "plugin", "claude",
];

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub description: String,
    pub origin: Origin,
    /// When another entry has the same name: whether this one runs.
    pub runs: Option<bool>,
}

impl Entry {
    /// The tag with, for a shared name, whether this one runs.
    pub fn tag(&self) -> String {
        match self.runs {
            None => self.origin.tag(),
            Some(true) => format!("{} · runs", self.origin.tag()),
            Some(false) => format!("{} · shadowed", self.origin.tag()),
        }
    }
}

/// All entries, in the order a name is resolved in. `commands` are the
/// user's and the CLI's, as `h7_core::with_cli_commands` gives them.
pub fn entries(commands: &[SlashCommand], scripts: &[ScriptCommand]) -> Vec<Entry> {
    let mut all: Vec<Entry> = BUILTINS
        .iter()
        .map(|(name, description)| Entry {
            name: name.to_string(),
            description: description.to_string(),
            origin: Origin::H7,
            runs: None,
        })
        .collect();
    all.extend(scripts.iter().map(|c| Entry {
        name: c.name.clone(),
        description: c.description.clone(),
        origin: Origin::Script(c.script.clone()),
        runs: None,
    }));
    all.extend(commands.iter().map(|c| Entry {
        name: c.name.clone(),
        description: c.description.clone(),
        origin: match c.kind {
            Kind::Command => Origin::Command(c.source),
            Kind::Skill => Origin::Skill(c.source),
        },
        runs: None,
    }));
    all.sort_by_key(|e| e.origin.rank());
    for i in 0..all.len() {
        let shared = all.iter().filter(|e| e.name == all[i].name).count() > 1;
        if shared {
            let first = all.iter().position(|e| e.name == all[i].name) == Some(i);
            all[i].runs = Some(first);
        }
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

    fn command(name: &str, source: Source, kind: Kind) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: "does things".into(),
            source,
            kind,
        }
    }

    fn script(name: &str) -> ScriptCommand {
        ScriptCommand {
            name: name.into(),
            description: "Say hello".into(),
            script: "hello.luau".into(),
            builtin: false,
        }
    }

    #[test]
    fn every_entry_says_where_it_comes_from() {
        let commands = [
            command("deploy", Source::Project, Kind::Command),
            command("tidy", Source::User, Kind::Skill),
            command("ship", Source::Project, Kind::Skill),
            command("commit", Source::User, Kind::Command),
            command("compact", Source::Claude, Kind::Command),
            command("acme:lint", Source::Plugin, Kind::Command),
        ];
        let all = entries(&commands, &[script("hello")]);
        let tags: Vec<(String, String)> = all[BUILTINS.len() - 1..]
            .iter()
            .map(|e| (e.name.clone(), e.tag()))
            .collect();
        let expected = [
            ("quit", "h7"),
            ("hello", "script · hello.luau"),
            ("compact", "claude"),
            ("tidy", "skill · user"),
            ("ship", "skill · project"),
            ("commit", "user"),
            ("deploy", "project"),
            ("acme:lint", "plugin"),
        ];
        let expected: Vec<(String, String)> = expected
            .iter()
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        assert_eq!(tags, expected);
    }

    #[test]
    fn a_shared_name_lists_both_and_marks_the_one_that_runs() {
        let commands = [
            command("clear", Source::Claude, Kind::Command),
            command("review", Source::Project, Kind::Command),
            command("review", Source::User, Kind::Skill),
        ];
        let all = entries(&commands, &[]);
        let clear: Vec<String> = all
            .iter()
            .filter(|e| e.name == "clear")
            .map(Entry::tag)
            .collect();
        assert_eq!(clear, ["h7 · runs", "claude · shadowed"]);
        let review: Vec<String> = all
            .iter()
            .filter(|e| e.name == "review")
            .map(Entry::tag)
            .collect();
        assert_eq!(review, ["skill · user · runs", "project · shadowed"]);
        assert_eq!(all.iter().find(|e| e.name == "model").unwrap().runs, None);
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
        let all = entries(&[command("commit-model", Source::User, Kind::Command)], &[]);
        let names: Vec<_> = filter(&all, "mod").iter().map(|e| e.name.clone()).collect();
        assert_eq!(names, ["model", "mode", "commit-model"]);
    }
}
