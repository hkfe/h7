//! The `/` commands a client can show: H7's own, then the user's Claude
//! commands and skills and the ones the CLI reported. When two share a
//! name, both are listed and only the one that runs has `runs: true`;
//! the Claude command one of H7's shadows is listed as `claude:name`,
//! which reaches it.

use std::collections::{HashMap, HashSet};

use h7_core::{Kind, SlashCommand, Source as From, with_cli_commands};
use h7_protocol::{Command, Source};

/// `h7` (built-ins and scripts, in the order they are resolved) followed by
/// Claude's commands; `cli` is what the running CLI reported.
pub fn list(h7: Vec<Command>, found: &[SlashCommand], cli: &[String]) -> Vec<Command> {
    let mut all = h7;
    all.extend(with_cli_commands(found, cli).iter().map(claude_command));
    let mut best: HashMap<String, u8> = HashMap::new();
    for command in &all {
        let rank = rank(command);
        best.entry(command.name.clone())
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
    }
    for command in &mut all {
        command.runs = best.get(&command.name) == Some(&rank(command));
    }
    with_claude_names(&mut all, &best);
    all
}

/// The prefix of the name that reaches a Claude command H7's side shadows.
const CLAUDE_PREFIX: &str = "claude:";

/// Sources H7 runs itself (ranks 0 and 1); the others are Claude Code's.
const H7_SIDE: [Source; 2] = [Source::H7, Source::Script];

/// Gives the Claude command that Claude would run for a name H7's side
/// takes a `claude:name` of its own, which runs it: picked or typed, it is
/// sent to Claude as `/name`. Claude Code's own commands under an H7
/// built-in are left shadowed: those built-ins stand in for them on
/// purpose, as they do not work in a chat H7 drives. Claude plugins'
/// commands have a `plugin:` name already, and a name that is taken is
/// not given twice.
fn with_claude_names(all: &mut [Command], best: &HashMap<String, u8>) {
    let taken: HashSet<String> = all.iter().map(|c| c.name.clone()).collect();
    // What Claude would run for each name: its first by rank.
    let mut claude_best: HashMap<String, u8> = HashMap::new();
    for command in all.iter().filter(|c| !H7_SIDE.contains(&c.source)) {
        let rank = rank(command);
        claude_best
            .entry(command.name.clone())
            .and_modify(|r| *r = (*r).min(rank))
            .or_insert(rank);
    }
    for command in all.iter_mut() {
        let Some(&first) = best.get(&command.name) else {
            continue;
        };
        let qualified = format!("{CLAUDE_PREFIX}{}", command.name);
        let reached = first <= 1
            && claude_best.get(&command.name) == Some(&rank(command))
            && command.source != Source::Plugin
            && !(command.source == Source::Claude && first == 0)
            && !taken.contains(&qualified);
        if reached {
            // Once: two of Claude's of one rank (folders) get one name.
            claude_best.remove(&command.name);
            command.name = qualified;
            command.runs = true;
        }
    }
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
                ("claude:review", Source::User, None, true),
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

    fn summary(all: &[Command]) -> Vec<(&str, Source, bool)> {
        all.iter()
            .map(|c| (c.name.as_str(), c.source, c.runs))
            .collect()
    }

    fn h7(name: &str, source: Source) -> Command {
        Command {
            name: name.into(),
            description: String::new(),
            source,
            detail: None,
            runs: true,
        }
    }

    // #684: a plugin's /usage took the name of Claude Code's, which could
    // not be reached. It is listed as /claude:usage, which runs it.
    #[test]
    fn a_claude_command_under_a_script_gets_a_claude_name_that_runs_it() {
        let found = [
            slash("review", From::User, Kind::Command),
            slash("review", From::Project, Kind::Command),
        ];
        let all = list(
            vec![h7("usage", Source::Script), h7("review", Source::Script)],
            &found,
            &["usage".into(), "review".into()],
        );
        assert_eq!(
            summary(&all),
            [
                ("usage", Source::Script, true),
                ("review", Source::Script, true),
                // Claude runs the user's /review, so only that one is reached.
                ("claude:review", Source::User, true),
                ("review", Source::Project, false),
                ("claude:usage", Source::Claude, true),
            ]
        );
    }

    #[test]
    fn claudes_own_command_under_an_h7_built_in_stays_shadowed() {
        let found = [slash("model", From::User, Kind::Skill)];
        let all = list(
            vec![h7("clear", Source::H7), h7("model", Source::H7)],
            &found,
            &["clear".into()],
        );
        assert_eq!(
            summary(&all),
            [
                ("clear", Source::H7, true),
                ("model", Source::H7, true),
                // The user's own skill still works in Claude.
                ("claude:model", Source::Skill, true),
                ("clear", Source::Claude, false),
            ]
        );
    }

    #[test]
    fn a_claude_name_already_taken_is_not_given_twice() {
        let all = list(
            vec![h7("usage", Source::Script)],
            &[],
            &["usage".into(), "claude:usage".into()],
        );
        assert_eq!(
            summary(&all),
            [
                ("usage", Source::Script, true),
                ("usage", Source::Claude, false),
                ("claude:usage", Source::Plugin, true),
            ]
        );
    }
}
