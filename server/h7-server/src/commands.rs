//! The `/` commands a client can show: H7's own, then the user's Claude
//! commands and skills and the ones the CLI reported. When two share a
//! name, both are listed and only the one that runs has `runs: true`.

use h7_core::{Kind, SlashCommand, Source as From, with_cli_commands};
use h7_protocol::{Command, Source};

/// `h7` (built-ins and scripts, in the order they are resolved) followed by
/// Claude's commands; `cli` is what the running CLI reported.
pub fn list(h7: Vec<Command>, found: &[SlashCommand], cli: &[String]) -> Vec<Command> {
    let mut all = h7;
    all.extend(with_cli_commands(found, cli).iter().map(claude_command));
    let mut best: std::collections::HashMap<String, u8> = Default::default();
    for command in &all {
        let rank = rank(command);
        best.entry(command.name.clone())
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
    }
    for command in &mut all {
        command.runs = best.get(&command.name) == Some(&rank(command));
    }
    all
}

fn claude_command(c: &SlashCommand) -> Command {
    let (source, detail) = match (c.kind, c.source) {
        (Kind::Skill, From::User) => (Source::Skill, Some("user")),
        (Kind::Skill, From::Project) => (Source::Skill, Some("project")),
        (_, From::User) => (Source::User, c.folder.as_deref()),
        (_, From::Project) => (Source::Project, c.folder.as_deref()),
        (_, From::Claude) => (Source::Claude, None),
        (_, From::Plugin) => (Source::Plugin, None),
    };
    Command {
        name: c.name.clone(),
        description: c.description.clone(),
        source,
        detail: detail.map(String::from),
        runs: true,
    }
}

/// The order a name is resolved in: H7 handles its own commands, then
/// scripts'; the rest goes to Claude Code, where its own commands come
/// first, then skills (the user's before the project's), then commands,
/// then plugins'.
fn rank(c: &Command) -> u8 {
    match (c.source, c.detail.as_deref()) {
        (Source::H7, _) => 0,
        (Source::Script, _) => 1,
        (Source::Claude, _) => 2,
        (Source::Skill, Some("user")) => 3,
        (Source::Skill, _) => 4,
        (Source::User, _) => 5,
        (Source::Project, _) => 6,
        (Source::Plugin, _) => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slash(name: &str, source: From, kind: Kind) -> SlashCommand {
        SlashCommand {
            name: name.into(),
            description: String::new(),
            folder: None,
            source,
            kind,
        }
    }

    #[test]
    fn the_command_that_runs_is_marked_when_names_are_shared() {
        let h7 = vec![Command {
            name: "review".into(),
            description: "mine".into(),
            source: Source::Script,
            detail: Some("review.luau".into()),
            runs: true,
        }];
        let found = [
            slash("review", From::User, Kind::Command),
            slash("tidy", From::Project, Kind::Skill),
        ];
        let all = list(
            h7,
            &found,
            &["review".into(), "compact".into(), "x:y".into()],
        );
        let summary: Vec<_> = all
            .iter()
            .map(|c| (c.name.as_str(), c.source, c.detail.as_deref(), c.runs))
            .collect();
        assert_eq!(
            summary,
            [
                ("review", Source::Script, Some("review.luau"), true),
                ("review", Source::User, None, false),
                ("tidy", Source::Skill, Some("project"), true),
                ("compact", Source::Claude, None, true),
                ("x:y", Source::Plugin, None, true),
            ]
        );
    }

    #[test]
    fn a_command_in_a_subfolder_shows_its_folder_and_is_not_listed_twice() {
        let found = [SlashCommand {
            folder: Some("git".into()),
            ..slash("commit", From::User, Kind::Command)
        }];
        let all = list(Vec::new(), &found, &["commit".into()]);
        let summary: Vec<_> = all
            .iter()
            .map(|c| (c.name.as_str(), c.source, c.detail.as_deref(), c.runs))
            .collect();
        assert_eq!(summary, [("commit", Source::User, Some("git"), true)]);
    }
}
