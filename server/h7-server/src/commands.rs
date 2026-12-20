//! The `/` commands a client can show: H7's own, then the user's Claude
//! commands and skills and the ones the CLI reported. When two share a
//! name, both are listed and only the one that runs has `runs: true`.
//! For a client with `commands.claude`, the Claude command a plugin's
//! shadows is listed as `claude:name`, and a message `/claude:name ...`
//! goes to Claude as `/name ...`.

use std::collections::{HashMap, HashSet};

use h7_core::{Kind, SlashCommand, Source as From, with_cli_commands};
use h7_protocol::{Command, Source};

/// `h7` (built-ins and scripts, in the order they are resolved) followed by
/// Claude's commands; `cli` is what the running CLI reported. With
/// `claude_names`, a Claude command H7's side shadows gets a `claude:` name.
pub fn list(
    h7: Vec<Command>,
    found: &[SlashCommand],
    cli: &[String],
    claude_names: bool,
) -> Vec<Command> {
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
    if claude_names {
        with_claude_names(&mut all, &best);
    }
    all
}

/// The prefix of the name that reaches a Claude command H7's side shadows.
const CLAUDE_PREFIX: &str = "claude:";

/// `name` after a `claude:` in any case (`Claude:usage` gives `usage`).
fn strip_claude(name: &str) -> Option<&str> {
    let (head, rest) = name.split_at_checked(CLAUDE_PREFIX.len())?;
    head.eq_ignore_ascii_case(CLAUDE_PREFIX).then_some(rest)
}

/// Whether `text` starts `/claude:`, in any case.
pub fn is_claude_text(text: &str) -> bool {
    text.strip_prefix('/').and_then(strip_claude).is_some()
}

/// Sources H7 runs itself (ranks 0 and 1); the others are Claude Code's.
const H7_SIDE: [Source; 2] = [Source::H7, Source::Script];

/// Gives the Claude command that Claude would run for a name H7's side
/// takes a `claude:name` of its own, with `sends` set to the name Claude
/// gets. Not given:
///
/// - under an H7 built-in (`/help`, `/quit`, `/version`, `/plugin`): the
///   built-in stands in for Claude's own command on purpose, and the CLI's
///   list does not say whether a name is Claude's own or a skill's, so a
///   `claude:` name could run Claude's;
/// - when the name is taken: the row then keeps its name and `runs:
///   false`, with `sends` set to that same name. Picked, a client sends it
///   to Claude as typed; typed, the name runs H7's.
///
/// A Claude plugin's command (`tools:lint`) gets one too when a script
/// takes its exact name. A plugin's command (an installed default one too,
/// such as `/clear`) is the user's choice, not a stand-in: Claude's
/// command under it gets a row only when the CLI reported it or it is on
/// disk, so the list never offers Claude's interactive-only commands. The
/// list is what is offered, not what is allowed: [`to_claude`] sends a
/// typed `/claude:clear` on all the same.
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
        let winner = first == 1 && claude_best.get(&command.name) == Some(&rank(command));
        if !winner {
            continue;
        }
        // Once: two of Claude's of one rank (folders) get one name.
        claude_best.remove(&command.name);
        let qualified = format!("{CLAUDE_PREFIX}{}", command.name);
        if taken.contains(&qualified) {
            // Its `claude:` name is a real command's: the row keeps its
            // name and does not run when typed, but `sends` its name, so
            // a client sends it to Claude as typed when it is picked.
            command.sends = Some(command.name.clone());
        } else {
            command.sends = Some(std::mem::replace(&mut command.name, qualified));
            command.runs = true;
        }
    }
}

/// What a message `/claude:name rest` sends Claude: `/name rest`. `None`
/// when `text` is not one, or `claude:name` is a real command (a skill of
/// that name, a script's, a Claude plugin's), which gets it as typed.
/// `claude:` is read in any case (`/Claude:usage`); a real command's name
/// is matched as typed.
/// Resolved when sent, not from the list a client holds, so it works
/// before the CLI has reported its commands and after scripts reload. Any
/// name but a built-in's is sent, whether the list gave it a row or not
/// (`/claude:clear` under a script's `/clear` sends `/clear`). A Claude
/// plugin named `claude` is known only from the CLI's list: before the CLI
/// reports it, its `/claude:lint` is sent as `/lint`, and as typed after.
/// An error when `name` is an H7 built-in's, which stands in for Claude's
/// on purpose.
pub fn to_claude(
    text: &str,
    h7: &[Command],
    found: &[SlashCommand],
    cli: &[String],
) -> Result<Option<String>, String> {
    let Some(rest) = text.strip_prefix('/') else {
        return Ok(None);
    };
    let (name, args) = rest.split_at(rest.find(char::is_whitespace).unwrap_or(rest.len()));
    let Some(claude) = strip_claude(name) else {
        return Ok(None);
    };
    let real = found.iter().any(|c| c.name == name)
        || cli.iter().any(|n| n == name)
        || h7.iter().any(|c| c.name == name);
    if claude.is_empty() || real {
        return Ok(None);
    }
    if h7
        .iter()
        .any(|c| c.source == Source::H7 && c.name == claude)
    {
        return Err(format!(
            "/{name}: H7's /{claude} stands in for Claude's, which is not sent"
        ));
    }
    Ok(Some(format!("/{claude}{args}")))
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
        sends: None,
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
            sends: None,
        }];
        let found = [
            slash("review", From::User, Kind::Command),
            slash("tidy", From::Project, Kind::Skill),
        ];
        let all = list(
            h7,
            &found,
            &["review".into(), "compact".into(), "x:y".into()],
            true,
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
        let all = list(Vec::new(), &found, &["commit".into()], true);
        let summary: Vec<_> = all
            .iter()
            .map(|c| (c.name.as_str(), c.source, c.detail.as_deref(), c.runs))
            .collect();
        assert_eq!(summary, [("commit", Source::User, Some("git"), true)]);
    }

    fn summary(all: &[Command]) -> Vec<(&str, Source, bool, Option<&str>)> {
        all.iter()
            .map(|c| (c.name.as_str(), c.source, c.runs, c.sends.as_deref()))
            .collect()
    }

    fn h7(name: &str, source: Source) -> Command {
        Command {
            name: name.into(),
            description: String::new(),
            source,
            detail: None,
            runs: true,
            sends: None,
        }
    }

    // #684: a plugin's /usage took the name of Claude Code's, which could
    // not be reached. It is listed as /claude:usage, which sends /usage.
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
            true,
        );
        assert_eq!(
            summary(&all),
            [
                ("usage", Source::Script, true, None),
                ("review", Source::Script, true, None),
                // Claude runs the user's /review, so only that one is reached.
                ("claude:review", Source::User, true, Some("review")),
                ("review", Source::Project, false, None),
                ("claude:usage", Source::Claude, true, Some("usage")),
            ]
        );
    }

    #[test]
    fn without_the_capability_no_claude_names_are_given() {
        let all = list(
            vec![h7("usage", Source::Script)],
            &[],
            &["usage".into()],
            false,
        );
        assert_eq!(
            summary(&all),
            [
                ("usage", Source::Script, true, None),
                ("usage", Source::Claude, false, None),
            ]
        );
    }

    // H7's built-ins are /help, /quit, /version and /plugin. The CLI's list
    // has skills too, so whether Claude would run a skill or its own command
    // of a built-in's name is not known: none gets a claude: name.
    #[test]
    fn nothing_under_an_h7_built_in_gets_a_claude_name() {
        let found = [slash("version", From::User, Kind::Skill)];
        let all = list(
            vec![h7("help", Source::H7), h7("version", Source::H7)],
            &found,
            &["help".into(), "version".into()],
            true,
        );
        assert_eq!(
            summary(&all),
            [
                ("help", Source::H7, true, None),
                ("version", Source::H7, true, None),
                ("version", Source::Skill, false, None),
                ("help", Source::Claude, false, None),
            ]
        );
    }

    // A script may take a Claude plugin's exact name: that one is reached
    // by its claude: name too.
    #[test]
    fn a_claude_plugin_command_under_a_script_gets_a_claude_name() {
        let all = list(
            vec![h7("tools:lint", Source::Script)],
            &[],
            &["tools:lint".into()],
            true,
        );
        assert_eq!(
            summary(&all),
            [
                ("tools:lint", Source::Script, true, None),
                (
                    "claude:tools:lint",
                    Source::Plugin,
                    true,
                    Some("tools:lint")
                ),
            ]
        );
        assert_eq!(
            to_claude(
                "/claude:tools:lint x",
                &[h7("tools:lint", Source::Script)],
                &[],
                &[]
            ),
            Ok(Some("/tools:lint x".into()))
        );
    }

    #[test]
    fn a_claude_name_already_taken_is_not_given_twice() {
        let all = list(
            vec![h7("usage", Source::Script)],
            &[],
            &["usage".into(), "claude:usage".into()],
            true,
        );
        assert_eq!(
            summary(&all),
            [
                ("usage", Source::Script, true, None),
                // Picked, it is sent to Claude as typed.
                ("usage", Source::Claude, false, Some("usage")),
                ("claude:usage", Source::Plugin, true, None),
            ]
        );
    }

    #[test]
    fn a_claude_name_sends_the_plain_name_to_claude() {
        let h7 = [
            h7("usage", Source::Script),
            h7("help", Source::H7),
            h7("clear", Source::Script),
        ];
        let send = |text: &str, found: &[SlashCommand], cli: &[&str]| {
            let cli: Vec<String> = cli.iter().map(|s| s.to_string()).collect();
            to_claude(text, &h7, found, &cli)
        };
        // Not a claude: name.
        assert_eq!(send("/usage 3", &[], &["usage"]), Ok(None));
        assert_eq!(send("hello /claude:usage", &[], &[]), Ok(None));
        assert_eq!(send("/claude:", &[], &[]), Ok(None));
        // Claude's /usage, with its arguments as typed.
        assert_eq!(
            send("/claude:usage 3 days", &[], &["usage"]),
            Ok(Some("/usage 3 days".into()))
        );
        // Before the CLI reported its commands, and for one nothing shadows.
        assert_eq!(
            send("/claude:review\nmore", &[], &[]),
            Ok(Some("/review\nmore".into()))
        );
        // A real command of that name gets it as typed.
        let lint = [slash("claude:lint", From::User, Kind::Skill)];
        assert_eq!(send("/claude:lint x", &lint, &[]), Ok(None));
        assert_eq!(send("/claude:lint x", &[], &["claude:lint"]), Ok(None));
        // A built-in's name is refused, a skill of that name on disk too.
        let help = [slash("help", From::User, Kind::Skill)];
        assert!(send("/claude:help", &help, &[]).is_err());
        assert!(send("/claude:help", &[], &["help"]).is_err());
        // A name the list gives no row is sent all the same: Claude's
        // /clear under a script's, reported by nothing.
        assert_eq!(send("/claude:clear", &[], &[]), Ok(Some("/clear".into())));
        // A Claude plugin named `claude`: unknown before the CLI reports
        // it, so the first send is `/lint`; the CLI's list makes it real.
        assert_eq!(send("/claude:lint", &[], &[]), Ok(Some("/lint".into())));
        assert_eq!(send("/claude:lint", &[], &["claude:lint"]), Ok(None));
        // `claude:` in any case, with arguments or no row; a real
        // command's name is matched as typed.
        assert_eq!(
            send("/Claude:usage 3", &[], &["usage"]),
            Ok(Some("/usage 3".into()))
        );
        assert_eq!(send("/CLAUDE:review", &[], &[]), Ok(Some("/review".into())));
        assert_eq!(
            send("/Claude:lint x", &lint, &[]),
            Ok(Some("/lint x".into()))
        );
        assert!(send("/Claude:help", &[], &[]).is_err());
        assert!(is_claude_text("/Claude:usage"));
        assert!(!is_claude_text("/claude"));
        assert!(!is_claude_text("/usage"));
    }
}
