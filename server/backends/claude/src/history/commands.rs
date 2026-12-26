//! The user's slash commands and skills, and the CLI's own, for the `/`
//! menu.

use std::fs;
use std::path::{Path, PathBuf};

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
    /// Without the slash. A command in a subfolder is named by its file
    /// alone, as Claude Code names it: `git/commit.md` is `commit`.
    pub name: String,
    pub description: String,
    /// The subfolder a command is in (`git`, or `a/b` when nested); Claude
    /// Code shows it only as a label.
    pub folder: Option<String>,
    pub source: Source,
    pub kind: Kind,
}

/// Commands from `commands/**/*.md` and skills from `skills/*/SKILL.md`, in
/// the Claude folder and in the project's `.claude` folders (see
/// [`project_dirs`]), sorted by name. Of two project commands (or skills)
/// with one name, the nearer folder's is kept.
pub fn find_commands(claude_dir: &Path, repo: &Path) -> Vec<SlashCommand> {
    let mut found: Vec<SlashCommand> = Vec::new();
    let project = project_dirs(claude_dir, repo).into_iter();
    let dirs = std::iter::once((claude_dir.to_path_buf(), Source::User))
        .chain(project.map(|dir| (dir, Source::Project)));
    for (dir, source) in dirs {
        let mut here = Vec::new();
        commands_in(&dir.join("commands"), None, source, &mut here);
        skills_in(&dir.join("skills"), source, &mut here);
        here.retain(|c| {
            c.source != Source::Project
                || !found
                    .iter()
                    .any(|f| f.source == Source::Project && f.name == c.name && f.kind == c.kind)
        });
        found.extend(here);
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found
}

/// The `.claude` folders Claude Code reads project commands and skills
/// from: `repo`'s and those of the folders above it, nearest first, up to
/// the repository's root (the first folder with a `.git`), below the home
/// folder. The Claude folder is never one of them: opened in the home
/// folder, `~/.claude` holds the user's commands, not a project's.
fn project_dirs(claude_dir: &Path, repo: &Path) -> Vec<PathBuf> {
    let home = std::env::home_dir();
    let mut dirs = Vec::new();
    for dir in repo.ancestors() {
        // Above `repo`, the home folder's `.claude` is the user's.
        if dir.as_os_str().is_empty() || (dir != repo && home.as_deref() == Some(dir)) {
            break;
        }
        let claude = dir.join(".claude");
        if !same_dir(&claude, claude_dir) {
            dirs.push(claude);
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    dirs
}

/// Whether `a` and `b` are one folder, however they are written.
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (fs::canonicalize(a), fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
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
            folder: None,
            source,
            kind: Kind::Command,
        });
    }
    all
}

fn commands_in(dir: &Path, folder: Option<&str>, source: Source, found: &mut Vec<SlashCommand>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if path.is_dir() {
            let inner = match folder {
                Some(outer) => format!("{outer}/{stem}"),
                None => stem,
            };
            commands_in(&path, Some(&inner), source, found);
        } else if path.extension().is_some_and(|e| e == "md") {
            let text = read_text(&path).unwrap_or_default();
            found.push(SlashCommand {
                name: stem,
                description: description(&text),
                folder: folder.map(String::from),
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
        let Some(text) = read_text(&path.join("SKILL.md")) else {
            continue;
        };
        // A skill only the model may use is not a slash command.
        if frontmatter(&text, "user-invocable").is_some_and(|v| v.eq_ignore_ascii_case("false")) {
            continue;
        }
        let folder = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        found.push(SlashCommand {
            name: frontmatter(&text, "name").unwrap_or(folder),
            description: description(&text),
            folder: None,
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

/// A file's text: UTF-8, or UTF-16 when it starts with that byte order
/// mark (what Windows PowerShell 5.1 writes with `>`), bad bytes replaced
/// and a byte order mark left out. `None` if it cannot be read.
fn read_text(path: &Path) -> Option<String> {
    Some(decode(&fs::read(path).ok()?))
}

/// [`read_text`] of a file's bytes.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| unit(pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    let text = match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    without_bom(&text).to_string()
}

fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// A `key: value` line from the `---` block at the top, unquoted. A YAML
/// block scalar (`key: >` or `key: |`, with `-` or `+`) is the indented
/// lines that follow, joined by spaces.
fn frontmatter(text: &str, key: &str) -> Option<String> {
    let block = without_bom(text).trim_start().strip_prefix("---")?;
    let block = &block[..block.find("\n---")?];
    let mut lines = block.lines();
    while let Some(line) = lines.next() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if k.trim() != key {
            continue;
        }
        let v = v.trim();
        if !is_block_scalar(v) {
            return Some(v.trim_matches(['"', '\'']).to_string());
        }
        let parts: Vec<&str> = lines
            .by_ref()
            .take_while(|l| l.trim().is_empty() || l.starts_with([' ', '\t']))
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        return Some(parts.join(" "));
    }
    None
}

/// `>` or `|`, with an optional chomping (`-`, `+`) or indent digit.
fn is_block_scalar(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some('>' | '|'))
        && chars.all(|c| c == '-' || c == '+' || c.is_ascii_digit())
}

fn body(text: &str) -> &str {
    let text = without_bom(text);
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix("---")
        && let Some(end) = rest.find("\n---")
    {
        return rest[end + 4..].trim_start_matches(['-', '\r', '\n']);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // A BOM hid the frontmatter: the description was `---`.
    #[test]
    fn frontmatter_after_a_byte_order_mark_is_read() {
        let text = "\u{feff}---\nname: tidy-up\ndescription: Tidy\n---\nbody";
        assert_eq!(frontmatter(text, "name").as_deref(), Some("tidy-up"));
        assert_eq!(description(text), "Tidy");
        assert_eq!(description("\u{feff}# Heading\nmore"), "Heading");
    }

    #[test]
    fn a_block_scalar_is_its_indented_lines() {
        let text = "---\ndescription: >-\n  Tidy up\n  the imports\nname: x\n---\n";
        assert_eq!(description(text), "Tidy up the imports");
        assert_eq!(frontmatter(text, "name").as_deref(), Some("x"));
        let text = "---\ndescription: |\n  one\n\n  two\n---\n";
        assert_eq!(description(text), "one two");
    }

    #[test]
    fn a_utf16_file_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        let mut bytes = vec![0xFF, 0xFE];
        for unit in "---\ndescription: Wide\n---\n".encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        fs::write(&path, bytes).unwrap();
        assert_eq!(description(&read_text(&path).unwrap()), "Wide");
    }

    #[test]
    fn a_skill_users_may_not_invoke_is_not_a_command() {
        let dir = tempfile::tempdir().unwrap();
        for (name, extra) in [("shown", ""), ("hidden", "user-invocable: false\n")] {
            let skill = dir.path().join("skills").join(name);
            fs::create_dir_all(&skill).unwrap();
            let text = format!("---\nname: {name}\n{extra}description: d\n---\n");
            fs::write(skill.join("SKILL.md"), text).unwrap();
        }
        let mut found = Vec::new();
        skills_in(&dir.path().join("skills"), Source::User, &mut found);
        let names: Vec<_> = found.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["shown"]);
    }

    // A relative folder's ancestors end in "": that is the process's own
    // folder, never a project of `repo`'s.
    #[test]
    fn a_relative_repo_does_not_reach_the_current_folder() {
        let dirs = project_dirs(Path::new("/no/such/claude"), Path::new("rel/x"));
        assert_eq!(
            dirs,
            [PathBuf::from("rel/x/.claude"), PathBuf::from("rel/.claude")]
        );
    }

    // The Claude folder is left out even when it does not exist, written
    // the same way.
    #[test]
    fn the_claude_folder_is_never_a_project_folder() {
        let repo = Path::new("/no/such/repo");
        let dirs = project_dirs(&repo.join(".claude"), repo);
        assert!(!dirs.contains(&repo.join(".claude")));
        assert_eq!(dirs.first(), Some(&PathBuf::from("/no/such/.claude")));
    }

    // Above `repo`, the walk stops at the home folder; nothing is written
    // there, only looked at.
    #[test]
    fn the_walk_stops_below_the_home_folder() {
        let Some(home) = std::env::home_dir().filter(|h| h.is_absolute()) else {
            return;
        };
        let repo = home.join("h7-mutants-no-such-folder");
        assert_eq!(
            project_dirs(Path::new("/no/such/claude"), &repo),
            [repo.join(".claude")]
        );
    }

    #[test]
    fn block_scalars_take_chomping_and_indent_marks() {
        for value in [">", "|", ">-", "|+", "|2", ">+1"] {
            assert!(is_block_scalar(value), "{value}");
        }
        for value in ["", "5", ">x", "a|", "-"] {
            assert!(!is_block_scalar(value), "{value}");
        }
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::{cases, text};
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        fn frontmatter_and_body_never_panic(s in text(), key in "name|description|user-invocable") {
            let _ = frontmatter(&s, &key);
            let _ = description(&s);
            let rest = body(&s);
            prop_assert!(s.ends_with(rest));
        }

        #[test]
        fn frontmatter_of_any_string_never_panics(s in any::<String>()) {
            let _ = frontmatter(&s, "name");
            let _ = description(&s);
        }

        #[test]
        fn a_written_value_reads_back(
            value in "[a-zA-Z0-9.,:;!?()/-][^\r\n\"']{0,19}",
            before in prop::collection::vec("[a-z]{1,8}: [a-z ]{0,10}", 0..3),
        ) {
            let value = value.trim().to_string();
            let text = format!("---\n{}\ndescription: {value}\n---\nbody", before.join("\n"));
            prop_assert_eq!(frontmatter(&text, "description"), Some(value));
        }

        #[test]
        fn any_bytes_decode(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            let _ = decode(&bytes);
        }

        // UTF-8, and UTF-16 either way round after its byte order mark,
        // read as the text written.
        #[test]
        fn text_decodes_in_each_encoding(s in any::<String>()) {
            let want = without_bom(&s);
            prop_assert_eq!(decode(s.as_bytes()), want);
            let mut le = vec![0xFF, 0xFE];
            let mut be = vec![0xFE, 0xFF];
            for unit in s.encode_utf16() {
                le.extend_from_slice(&unit.to_le_bytes());
                be.extend_from_slice(&unit.to_be_bytes());
            }
            prop_assert_eq!(decode(&le), want);
            prop_assert_eq!(decode(&be), want);
        }
    }
}
