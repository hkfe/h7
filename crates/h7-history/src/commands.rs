//! The user's slash commands and skills, and the CLI's own, for the `/`
//! menu.

use std::fs;
use std::path::Path;

/// Where a slash command comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// From `~/.claude`.
    User,
    /// From the project's `.claude`.
    Project,
    /// Claude Code's own (`/compact`, `/review`, ...).
    Claude,
    /// A Claude Code plugin's (`plugin:command`).
    Plugin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Command,
    Skill,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommand {
    /// Without the slash; commands in subfolders are `folder:name`.
    pub name: String,
    pub description: String,
    pub source: Source,
    pub kind: Kind,
}

/// Commands from `commands/**/*.md` and skills from `skills/*/SKILL.md`, in
/// the Claude folder and in `<repo>/.claude`, sorted by name.
pub fn find_commands(claude_dir: &Path, repo: &Path) -> Vec<SlashCommand> {
    let mut found = Vec::new();
    for (dir, source) in [
        (claude_dir.to_path_buf(), Source::User),
        (repo.join(".claude"), Source::Project),
    ] {
        commands_in(&dir.join("commands"), "", source, &mut found);
        skills_in(&dir.join("skills"), source, &mut found);
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// `found` and the commands the CLI reported (by name only) that are not
/// among them: those named `plugin:command` are a plugin's, the others
/// Claude Code's own.
pub fn with_cli_commands(found: &[SlashCommand], cli: &[String]) -> Vec<SlashCommand> {
    let mut all = found.to_vec();
    for name in cli {
        if all.iter().any(|c| c.name == *name) {
            continue;
        }
        let source = if name.contains(':') {
            Source::Plugin
        } else {
            Source::Claude
        };
        all.push(SlashCommand {
            name: name.clone(),
            description: String::new(),
            source,
            kind: Kind::Command,
        });
    }
    all
}

fn commands_in(dir: &Path, prefix: &str, source: Source, found: &mut Vec<SlashCommand>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if path.is_dir() {
            commands_in(&path, &format!("{prefix}{stem}:"), source, found);
        } else if path.extension().is_some_and(|e| e == "md") {
            let text = fs::read_to_string(&path).unwrap_or_default();
            found.push(SlashCommand {
                name: format!("{prefix}{stem}"),
                description: description(&text),
                source,
                kind: Kind::Command,
            });
        }
    }
}

fn skills_in(dir: &Path, source: Source, found: &mut Vec<SlashCommand>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
        let Ok(text) = fs::read_to_string(path.join("SKILL.md")) else {
            continue;
        };
        let folder = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.push(SlashCommand {
            name: frontmatter(&text, "name").unwrap_or(folder),
            description: description(&text),
            source,
            kind: Kind::Skill,
        });
    }
}

/// The frontmatter `description`, else the first line of the body.
fn description(text: &str) -> String {
    frontmatter(text, "description").unwrap_or_else(|| {
        body(text)
            .lines()
            .map(|l| l.trim().trim_start_matches('#').trim())
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .to_string()
    })
}

/// A `key: value` line from the `---` block at the top, unquoted.
fn frontmatter(text: &str, key: &str) -> Option<String> {
    let block = text.trim_start().strip_prefix("---")?;
    let block = &block[..block.find("\n---")?];
    block.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        (k.trim() == key).then(|| v.trim().trim_matches(['"', '\'']).to_string())
    })
}

fn body(text: &str) -> &str {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches(['-', '\r', '\n']);
    }
    text
}
