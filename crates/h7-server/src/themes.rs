//! The terminal UI's themes as plugins see them (`h7.ui.theme`): the built-in `ember` and the
//! theme files in `<home>/themes`, and the line of `config.toml` that picks one. Drawing a theme
//! is each window's business (`h7::tui::theme_file`); this only names and picks them.

use std::path::Path;

/// The theme every window has, with no file.
pub const BUILTIN: &str = "ember";
/// The most theme files listed.
pub const MAX_THEMES: usize = 200;

/// A theme a plugin can pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeInfo {
    pub name: String,
    /// From the file's first line, `# <name>: <what it is>.`.
    pub description: Option<String>,
    pub builtin: bool,
}

/// Theme names are file names: letters, digits, `-` and `_`, at most 64 (as the window reads them).
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// What a theme file's first line says it is: the text after the first `:` of a `#` comment,
/// without a final full stop.
fn describe(text: &str) -> Option<String> {
    let first = text.lines().next()?.trim();
    let comment = first.strip_prefix('#')?;
    let (_, what) = comment.split_once(':')?;
    let what = what.trim().trim_end_matches('.').trim_end();
    (!what.is_empty()).then(|| what.chars().take(200).collect())
}

/// `ember`, then the theme files of `dir` by name (a file named `ember` shadows the built-in).
pub fn list(dir: &Path) -> Vec<ThemeInfo> {
    let mut files: Vec<ThemeInfo> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
                .filter_map(|e| {
                    let file = e.file_name().into_string().ok()?;
                    let name = file.strip_suffix(".toml")?.to_owned();
                    valid_name(&name).then_some((name, e.path()))
                })
                .take(MAX_THEMES)
                .map(|(name, path)| ThemeInfo {
                    // Only the first line is wanted; a theme file is small.
                    description: std::fs::read_to_string(path)
                        .ok()
                        .and_then(|t| describe(&t)),
                    builtin: false,
                    name,
                })
                .collect()
        })
        .unwrap_or_default();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let shadowed = files.iter().position(|t| t.name == BUILTIN);
    let ember = match shadowed {
        Some(at) => files.remove(at),
        None => ThemeInfo {
            name: BUILTIN.to_owned(),
            description: Some("The built-in theme: its accent follows the hour".to_owned()),
            builtin: true,
        },
    };
    std::iter::once(ember).chain(files).collect()
}

/// True if `name` is a theme there is: `ember` or a file in `dir`.
pub fn exists(dir: &Path, name: &str) -> bool {
    valid_name(name) && (name == BUILTIN || dir.join(format!("{name}.toml")).is_file())
}

/// `text` (a `config.toml`) with its top-level `theme` set to `name`: the line that sets it
/// replaced, else a line added before the first table, else at the end. Comments and every other
/// line are kept, and line endings follow the file's.
pub fn with_theme(text: &str, name: &str) -> String {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let setting = format!("theme = \"{name}\"");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    let mut in_string: Option<&str> = None;
    let mut first_table = None;
    let mut replaced = false;
    for (i, line) in lines.iter_mut().enumerate() {
        if let Some(quote) = in_string {
            if line.matches(quote).count() % 2 == 1 {
                in_string = None;
            }
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.starts_with('[') {
            first_table = Some(i);
            break;
        }
        let key = trimmed.split('=').next().unwrap_or("").trim();
        if trimmed.contains('=') && (key == "theme" || key == "\"theme\"") {
            *line = setting.clone();
            replaced = true;
            break;
        }
        in_string = ["\"\"\"", "'''"]
            .into_iter()
            .find(|q| line.matches(q).count() % 2 == 1);
    }
    if !replaced {
        match first_table {
            Some(at) => {
                lines.insert(at, String::new());
                lines.insert(at, setting);
            }
            None => lines.push(setting),
        }
    }
    let mut out = lines.join(eol);
    out.push_str(eol);
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn names_are_kept_to_file_names() {
        assert!(valid_name("paper") && valid_name("high-contrast_2"));
        for bad in ["", "../x", "a b", "a.toml", &"x".repeat(65)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn the_list_is_ember_then_the_files_with_their_descriptions() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("paper.toml"), "# paper: A light theme.\n").unwrap();
        std::fs::write(dir.path().join("dusk.toml"), "extends = \"ember\"\n").unwrap();
        std::fs::write(dir.path().join("bad name.toml"), "").unwrap();
        std::fs::write(dir.path().join("notes.txt"), "").unwrap();
        std::fs::create_dir(dir.path().join("dir.toml")).unwrap();
        let list = list(dir.path());
        let names: Vec<&str> = list.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["ember", "dusk", "paper"]);
        assert!(list[0].builtin && !list[1].builtin);
        assert_eq!(list[1].description, None);
        assert_eq!(list[2].description.as_deref(), Some("A light theme"));
        assert!(exists(dir.path(), "paper") && exists(dir.path(), "ember"));
        assert!(!exists(dir.path(), "nope") && !exists(dir.path(), "dir"));
        assert_eq!(super::list(&dir.path().join("missing")).len(), 1);
    }

    #[test]
    fn a_file_named_ember_shadows_the_built_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ember.toml"), "# ember: Mine.\n").unwrap();
        let list = list(dir.path());
        assert_eq!(list.len(), 1);
        assert!(!list[0].builtin);
        assert_eq!(list[0].description.as_deref(), Some("Mine"));
    }

    #[test]
    fn setting_the_theme_keeps_every_other_line() {
        assert_eq!(with_theme("", "paper"), "theme = \"paper\"\n");
        assert_eq!(
            with_theme(
                "# mine\ntheme = \"dusk\" # was\n[keys]\na = \"b\"\n",
                "paper"
            ),
            "# mine\ntheme = \"paper\"\n[keys]\na = \"b\"\n"
        );
        assert_eq!(
            with_theme("# mine\n\n[plugins.x]\ntheme = \"no\"\n", "paper"),
            "# mine\n\ntheme = \"paper\"\n\n[plugins.x]\ntheme = \"no\"\n",
            "before the first table, never inside one"
        );
        assert_eq!(
            with_theme("a = 1\r\nb = 2\r\n", "paper"),
            "a = 1\r\nb = 2\r\ntheme = \"paper\"\r\n"
        );
        let multi = "note = \"\"\"\ntheme = \"inside\"\n\"\"\"\n";
        let out = with_theme(multi, "paper");
        assert!(out.starts_with(multi), "{out}");
        let table: toml::Table = out.parse().unwrap();
        assert_eq!(table["theme"].as_str(), Some("paper"));
    }
}
