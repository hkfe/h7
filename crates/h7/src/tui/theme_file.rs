//! Theme files: `$H7_HOME/themes/<name>.toml`, picked by `theme = "<name>"`
//! in `config.toml`.
//!
//! A file sets any token by name (`fg.user = "#f4f6ff"`). Keys at the top
//! apply to both backgrounds; a `[dark]` or `[light]` table sets them for
//! one. What the file leaves out comes from `extends` (another theme file or
//! a built-in), `ember` when it names none. Values are `#rrggbb` or `#rgb`;
//! `fg.text` and `fg.accent` may also be `"auto"` (the terminal's text
//! colour, the accent of the hour).
//!
//! A file with any mistake (bad TOML, an unknown token, a bad colour, a
//! missing base) is refused whole: the theme on screen stays as it was and
//! the error says why. `Live` keeps that last good theme.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::keys::Keymap;
use super::theme::{EMBER, Palette, Shade, Variant, token_names};

/// How deep `extends` may chain.
const MAX_EXTENDS: usize = 8;

/// The keys of a theme file that are not tokens.
const EXTENDS: &str = "extends";
const VARIANT_TABLES: [(&str, Variant); 2] = [("dark", Variant::Dark), ("light", Variant::Light)];

/// Where theme files live in `home`.
pub fn themes_dir(home: &Path) -> PathBuf {
    home.join("themes")
}

/// The theme `config.toml` picks (its top-level `theme`), `ember` when it
/// picks none or there is no file. Err when the file does not read or
/// `theme` is not a string.
pub fn configured(config: &Path) -> Result<String, String> {
    let text = match std::fs::read_to_string(config) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(EMBER.to_owned());
        }
        Err(error) => return Err(format!("{}: {error}", config.display())),
    };
    let table: toml::Table = text
        .parse()
        .map_err(|error| format!("{}: {error}", config.display()))?;
    match table.get("theme") {
        None => Ok(EMBER.to_owned()),
        Some(toml::Value::String(name)) if !name.trim().is_empty() => Ok(name.trim().to_owned()),
        Some(_) => Err(format!(
            "{}: `theme` is the name of a theme, as a string",
            config.display()
        )),
    }
}

/// The theme called `name`: `<dir>/<name>.toml` if there is one (a file may
/// shadow a built-in), else the built-in of that name.
pub fn load(name: &str, dir: &Path) -> Result<Palette, String> {
    load_chain(name, dir, &mut Vec::new())
}

fn load_chain(name: &str, dir: &Path, seen: &mut Vec<String>) -> Result<Palette, String> {
    if seen.iter().any(|s| s == name) {
        seen.push(name.to_owned());
        return Err(format!(
            "themes extend each other in a loop: {}",
            seen.join(" -> ")
        ));
    }
    if seen.len() >= MAX_EXTENDS {
        return Err(format!("`extends` chains deeper than {MAX_EXTENDS} themes"));
    }
    if !valid_name(name) {
        return Err(format!(
            "`{name}` is not a theme name (letters, digits, - and _)"
        ));
    }
    let path = dir.join(format!("{name}.toml"));
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Palette::builtin(name).ok_or_else(|| match seen.last() {
                Some(child) => format!("theme {child} extends {name}, which does not exist"),
                None => format!("no theme {name} (looked for {})", path.display()),
            });
        }
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    seen.push(name.to_owned());
    parse(name, &text, |base| load_chain(base, dir, seen)).map_err(|error| prefixed(&path, error))
}

fn prefixed(path: &Path, error: String) -> String {
    // A base's error already names its own file.
    if error.contains(".toml") {
        error
    } else {
        format!("{}: {error}", path.display())
    }
}

/// Theme names are file names: kept to a safe set.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// The theme file `text`, called `name`, over the theme `resolve` returns
/// for its `extends` (`ember` when it has none).
pub fn parse(
    name: &str,
    text: &str,
    mut resolve: impl FnMut(&str) -> Result<Palette, String>,
) -> Result<Palette, String> {
    let table: toml::Table = text.parse().map_err(|error: toml::de::Error| {
        error.message().to_owned() + &location(text, error.span())
    })?;
    let base = match table.get(EXTENDS) {
        None => EMBER.to_owned(),
        Some(toml::Value::String(base)) => base.clone(),
        Some(_) => return Err("`extends` is the name of a theme, as a string".to_owned()),
    };
    let mut palette = if base == EMBER && table.get(EXTENDS).is_none() {
        Palette::ember()
    } else {
        resolve(&base)?
    };
    palette.name = name.to_owned();

    let mut shared = Vec::new();
    let mut per_variant: Vec<(Variant, Vec<(String, &toml::Value)>)> = Vec::new();
    for (key, value) in &table {
        if key == EXTENDS {
            continue;
        }
        if let Some((_, variant)) = VARIANT_TABLES.iter().find(|(k, _)| k == key) {
            let toml::Value::Table(inner) = value else {
                return Err(format!("`{key}` is a table of tokens"));
            };
            let mut flat = Vec::new();
            flatten(key, "", inner, &mut flat)?;
            per_variant.push((*variant, flat));
            continue;
        }
        flatten_value("", key, value, &mut shared)?;
    }
    let mut errors = Vec::new();
    for variant in [Variant::Dark, Variant::Light] {
        apply(palette.shade_mut(variant), &shared, "", &mut errors);
    }
    for (variant, flat) in &per_variant {
        let prefix = match variant {
            Variant::Dark => "dark.",
            Variant::Light => "light.",
        };
        apply(palette.shade_mut(*variant), flat, prefix, &mut errors);
    }
    // Each mistake once, though a shared key is applied to both shades.
    let errors: BTreeSet<String> = errors.into_iter().collect();
    if errors.is_empty() {
        Ok(palette)
    } else {
        Err(errors.into_iter().collect::<Vec<_>>().join("; "))
    }
}

/// ` (line N)` for a TOML error's span.
fn location(text: &str, span: Option<std::ops::Range<usize>>) -> String {
    match span {
        Some(span) => {
            let line = text[..span.start.min(text.len())].matches('\n').count() + 1;
            format!(" (line {line})")
        }
        None => String::new(),
    }
}

/// The dotted names and values of a table of tokens (`fg.user = ...` is a
/// table `fg` in TOML).
fn flatten<'a>(
    within: &str,
    prefix: &str,
    table: &'a toml::Table,
    out: &mut Vec<(String, &'a toml::Value)>,
) -> Result<(), String> {
    for (key, value) in table {
        flatten_value(prefix, key, value, out).map_err(|e| {
            if within.is_empty() {
                e
            } else {
                format!("in [{within}]: {e}")
            }
        })?;
    }
    Ok(())
}

fn flatten_value<'a>(
    prefix: &str,
    key: &str,
    value: &'a toml::Value,
    out: &mut Vec<(String, &'a toml::Value)>,
) -> Result<(), String> {
    let name = format!("{prefix}{key}");
    match value {
        toml::Value::Table(inner) => flatten("", &format!("{name}."), inner, out),
        _ => {
            out.push((name, value));
            Ok(())
        }
    }
}

fn apply(
    shade: &mut Shade,
    flat: &[(String, &toml::Value)],
    prefix: &str,
    errors: &mut Vec<String>,
) {
    for (name, value) in flat {
        let result = if shade.get(name).is_none() {
            Err("unknown token".to_owned())
        } else {
            match value {
                toml::Value::String(text) => parse_color(text).and_then(|rgb| {
                    shade
                        .set(name, rgb)
                        .map_err(|_| "cannot be \"auto\"".to_owned())
                }),
                _ => Err("a colour is a string like \"#a3a7b8\"".to_owned()),
            }
        };
        if let Err(error) = result {
            errors.push(format!("`{prefix}{name}`: {error}"));
        }
    }
}

/// `#rrggbb` or `#rgb`; `None` for `auto`.
pub fn parse_color(text: &str) -> Result<Option<[u8; 3]>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let bad = || format!("`{text}` is not a colour (#rrggbb, #rgb or \"auto\")");
    let hex = text.strip_prefix('#').ok_or_else(bad)?;
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let digit = |i: usize| u8::from_str_radix(&hex[i..=i], 16).map_err(|_| bad());
    match hex.len() {
        6 => {
            let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|_| bad());
            Ok(Some([byte(0)?, byte(2)?, byte(4)?]))
        }
        3 => Ok(Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17])),
        _ => Err(bad()),
    }
}

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// Every token of `palette` as a theme file: what `h7 theme dump` prints,
/// for a starting point. It reads back as the same palette.
pub fn dump(palette: &Palette) -> String {
    let mut out = format!(
        "# Theme \"{name}\", every token. Save as $H7_HOME/themes/<name>.toml, set\n\
         # theme = \"<name>\" in config.toml, and delete what you do not change:\n\
         # the rest comes from `extends`. Edits show at once in every open h7.\n\
         extends = \"{EMBER}\"\n",
        name = palette.name
    );
    for (table, variant) in VARIANT_TABLES {
        out.push_str(&format!("\n[{table}]\n"));
        let shade = palette.shade(variant);
        for name in token_names() {
            let value = match shade.get(name) {
                Some(Some(rgb)) => hex(rgb),
                Some(None) | None => "auto".to_owned(),
            };
            out.push_str(&format!("{name} = \"{value}\"\n"));
        }
    }
    out
}

/// One line of `h7 theme list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub builtin: bool,
    /// Why it does not load, if it does not.
    pub error: Option<String>,
}

/// The built-in themes and every `*.toml` in `dir`, by name.
pub fn list(dir: &Path) -> Vec<Listed> {
    let mut names: BTreeSet<String> = BTreeSet::from([EMBER.to_owned()]);
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "toml")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                names.insert(stem.to_owned());
            }
        }
    }
    names
        .into_iter()
        .map(|name| Listed {
            builtin: Palette::builtin(&name).is_some()
                && !dir.join(format!("{name}.toml")).exists(),
            error: load(&name, dir).err(),
            name,
        })
        .collect()
}

/// What a look at the files found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refresh {
    /// The theme is the one already in use.
    Unchanged,
    /// A new theme to draw with.
    Changed(Arc<Palette>),
    /// The files have a mistake: the last good theme stays.
    Failed(String),
}

/// The theme in use and where it comes from; `refresh` reads the files
/// again after they change, keeping the last good theme on a mistake.
#[derive(Debug)]
pub struct Live {
    config: PathBuf,
    dir: PathBuf,
    current: Arc<Palette>,
    /// The last error reported, so the same mistake is said once.
    failed: Option<String>,
    /// The keymap of `[keys]` in `config.toml`, read with the theme: the
    /// same watch serves both.
    keymap: Keymap,
    /// What `[keys]` had wrong when last read.
    keys_failed: Option<String>,
}

impl Live {
    /// Loads the configured theme of `home`. A mistake leaves `ember` in
    /// use and comes back as the second value.
    pub fn new(home: &Path) -> (Live, Option<String>) {
        let mut live = Live {
            // In the profile folder when there is one, like every shareable file.
            config: h7_protocol::paths::shareable_root_of(home).join("config.toml"),
            dir: themes_dir(home),
            current: Arc::new(Palette::ember()),
            failed: None,
            keymap: Keymap::default(),
            keys_failed: None,
        };
        live.refresh_keys();
        let error = match live.refresh() {
            Refresh::Failed(error) => Some(error),
            _ => None,
        };
        (live, error)
    }

    pub fn current(&self) -> &Arc<Palette> {
        &self.current
    }

    /// The keymap in use, and what `[keys]` had wrong.
    pub fn keymap(&self) -> (&Keymap, Option<&str>) {
        (&self.keymap, self.keys_failed.as_deref())
    }

    /// Reads `[keys]` again. Some when the keymap changed or has a new
    /// mistake; then what is new to say, if anything.
    pub fn refresh_keys(&mut self) -> Option<Option<String>> {
        let (keymap, warning) = Keymap::load(&self.config);
        let new_warning = warning
            .clone()
            .filter(|w| self.keys_failed.as_ref() != Some(w));
        let changed = keymap != self.keymap || new_warning.is_some();
        self.keymap = keymap;
        self.keys_failed = warning;
        changed.then_some(new_warning)
    }

    /// The directory of theme files and `config.toml`: what to watch.
    pub fn watched(&self) -> (&Path, &Path) {
        (&self.dir, &self.config)
    }

    /// Reads `config.toml` and the theme it picks again.
    pub fn refresh(&mut self) -> Refresh {
        let loaded = configured(&self.config).and_then(|name| load(&name, &self.dir));
        match loaded {
            Ok(palette) => {
                self.failed = None;
                if *self.current == palette {
                    Refresh::Unchanged
                } else {
                    self.current = Arc::new(palette);
                    Refresh::Changed(Arc::clone(&self.current))
                }
            }
            Err(error) if self.failed.as_ref() == Some(&error) => Refresh::Unchanged,
            Err(error) => {
                self.failed = Some(error.clone());
                Refresh::Failed(error)
            }
        }
    }

    /// Whether a changed `path` can change the theme: `config.toml`, or a
    /// theme file.
    pub fn concerns(&self, path: &Path) -> bool {
        if path == self.config {
            return true;
        }
        path.parent() == Some(self.dir.as_path()) && path.extension().is_some_and(|e| e == "toml")
    }
}

/// What the TUI is told when the theme files or `config.toml` change: the
/// theme to draw with, and why the files were refused if they were (then
/// `palette` is the last good theme); the keymap of `[keys]`, and what in
/// it was ignored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeNews {
    pub palette: Arc<Palette>,
    pub warning: Option<String>,
    pub keys: Keymap,
    pub keys_warning: Option<String>,
}

impl Live {
    /// What `refresh` means for the TUI: `None` when nothing changed.
    pub fn news(&mut self, paths: &BTreeSet<PathBuf>) -> Option<ThemeNews> {
        if !paths.iter().any(|p| self.concerns(p)) {
            return None;
        }
        let theme = self.refresh();
        let keys = if paths.contains(&self.config) {
            self.refresh_keys()
        } else {
            None
        };
        let warning = match theme {
            Refresh::Unchanged if keys.is_none() => return None,
            Refresh::Unchanged | Refresh::Changed(_) => None,
            Refresh::Failed(error) => Some(error),
        };
        Some(ThemeNews {
            palette: Arc::clone(&self.current),
            warning,
            keys: self.keymap.clone(),
            keys_warning: keys.flatten(),
        })
    }
}

/// Watches `live`'s files and publishes each change. The receiver starts
/// with `live`'s theme and `first_warning`. Each TUI watches for itself:
/// theme files are on this machine, and resolving a theme (background,
/// colour depth, the hour's accent) is the client's business, so the
/// server has nothing to add (see docs/design/2026-12-13-hot-reload.md).
/// `None` when the files cannot be watched (the theme then stays as it is).
pub fn watch(
    mut live: Live,
    first_warning: Option<String>,
) -> (
    tokio::sync::watch::Receiver<ThemeNews>,
    Option<h7_server::file_watch::FileWatcher>,
) {
    use h7_server::file_watch::{self, DEBOUNCE, MAX_DELAY};
    let (keymap, keys_warning) = live.keymap();
    let (news_tx, news_rx) = tokio::sync::watch::channel(ThemeNews {
        palette: Arc::clone(live.current()),
        warning: first_warning,
        keys: keymap.clone(),
        keys_warning: keys_warning.map(str::to_owned),
    });
    let (dir, config) = live.watched();
    let home = config.parent().map(Path::to_path_buf).unwrap_or_default();
    let targets = [(dir.to_path_buf(), false), (home, false)];
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let watcher = match file_watch::watch(&targets, tx) {
        Ok(watcher) => watcher,
        Err(_) => return (news_rx, None),
    };
    tokio::spawn(file_watch::debounced(
        rx,
        DEBOUNCE,
        MAX_DELAY,
        move |batch| {
            if let Some(news) = live.news(&batch) {
                news_tx.send_replace(news);
            }
            std::future::ready(())
        },
    ));
    (news_rx, Some(watcher))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_base(base: &str) -> Result<Palette, String> {
        Err(format!("no base {base}"))
    }

    fn write(dir: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{name}.toml")), text).unwrap();
    }

    #[test]
    fn a_token_set_at_the_top_applies_to_both_backgrounds() {
        let p = parse("mine", "fg.user = \"#102030\"\n", no_base).unwrap();
        assert_eq!(p.name, "mine");
        assert_eq!(p.dark.tokens.user, [0x10, 0x20, 0x30]);
        assert_eq!(p.light.tokens.user, [0x10, 0x20, 0x30]);
        // Everything else is ember's.
        let ember = Palette::ember();
        assert_eq!(p.dark.tokens.muted, ember.dark.tokens.muted);
        assert_eq!(p.light.tokens.code, ember.light.tokens.code);
    }

    #[test]
    fn quoted_dotted_keys_and_variant_tables_work() {
        let text = r##"
"fg.dim" = "#abc"
[light]
fg.user = "#000000"
bg.user = "#fafafa"
[dark.diff]
add_bg = "#203020"
"##;
        let p = parse("t", text, no_base).unwrap();
        assert_eq!(p.dark.tokens.dim, [0xaa, 0xbb, 0xcc]);
        assert_eq!(p.light.tokens.dim, [0xaa, 0xbb, 0xcc]);
        assert_eq!(p.light.tokens.user, [0, 0, 0]);
        assert_eq!(p.dark.tokens.user, Palette::ember().dark.tokens.user);
        assert_eq!(p.light.tokens.bg_user, [0xfa, 0xfa, 0xfa]);
        assert_eq!(p.dark.tokens.add_bg, [0x20, 0x30, 0x20]);
    }

    #[test]
    fn the_new_surface_tokens_have_ember_defaults() {
        let ember = Palette::ember();
        assert_eq!(ember.dark.get("bg.user"), Some(Some([0x2a, 0x2d, 0x35])));
        assert!(ember.dark.get("diff.add_bg").is_some());
        assert!(ember.dark.get("diff.del_bg").is_some());
        let p = parse("t", "diff.del_bg = \"#300000\"", no_base).unwrap();
        assert_eq!(p.dark.tokens.del_bg, [0x30, 0, 0]);
    }

    #[test]
    fn text_and_accent_can_be_pinned_or_auto() {
        let p = parse("t", "fg.accent = \"#ff8800\"\nfg.text = \"auto\"", no_base).unwrap();
        assert_eq!(p.dark.accent, Some([0xff, 0x88, 0]));
        assert_eq!(p.dark.text, None);
        let err = parse("t", "fg.user = \"auto\"", no_base).unwrap_err();
        assert!(err.contains("fg.user") && err.contains("auto"), "{err}");
    }

    #[test]
    fn bad_values_refuse_the_whole_file_and_say_why() {
        for (text, says) in [
            ("fg.user = \"red\"", "`red` is not a colour"),
            ("fg.user = \"#12345\"", "not a colour"),
            ("fg.user = 3", "a colour is a string"),
            ("fg.usr = \"#ffffff\"", "`fg.usr`: unknown token"),
            ("[light]\nfg.nope = \"#ffffff\"", "`light.fg.nope`"),
            ("fg.user = ", "line 1"),
            ("extends = 7", "`extends`"),
            ("dark = \"#fff\"", "`dark` is a table"),
        ] {
            let err = parse("t", text, no_base).unwrap_err();
            assert!(err.contains(says), "{text:?}: {err}");
        }
        // Good keys next to a bad one do not apply on their own.
        assert!(parse("t", "fg.dim = \"#000\"\nfg.user = \"x\"", no_base).is_err());
    }

    #[test]
    fn extends_takes_missing_keys_from_the_base() {
        let home = tempfile::tempdir().unwrap();
        let dir = themes_dir(home.path());
        write(&dir, "base", "fg.user = \"#111111\"\nfg.dim = \"#222222\"");
        write(&dir, "child", "extends = \"base\"\nfg.dim = \"#333333\"");
        let p = load("child", &dir).unwrap();
        assert_eq!(p.name, "child");
        assert_eq!(p.dark.tokens.user, [0x11; 3]);
        assert_eq!(p.dark.tokens.dim, [0x33; 3]);
        assert_eq!(p.dark.tokens.code, Palette::ember().dark.tokens.code);

        write(&dir, "orphan", "extends = \"nowhere\"");
        let err = load("orphan", &dir).unwrap_err();
        assert!(err.contains("extends nowhere"), "{err}");

        write(&dir, "a", "extends = \"b\"");
        write(&dir, "b", "extends = \"a\"");
        let err = load("a", &dir).unwrap_err();
        assert!(err.contains("loop") && err.contains("a -> b -> a"), "{err}");

        // A base's mistake fails the child too, naming the base's file.
        write(&dir, "broken", "fg.user = \"?\"");
        write(&dir, "kid", "extends = \"broken\"");
        let err = load("kid", &dir).unwrap_err();
        assert!(err.contains("broken.toml"), "{err}");
    }

    #[test]
    fn names_resolve_to_files_then_built_ins() {
        let home = tempfile::tempdir().unwrap();
        let dir = themes_dir(home.path());
        assert_eq!(load("ember", &dir).unwrap(), Palette::ember());
        assert!(load("nope", &dir).unwrap_err().contains("no theme nope"));
        assert!(
            load("../evil", &dir)
                .unwrap_err()
                .contains("not a theme name")
        );
        // A file may shadow the built-in.
        write(&dir, "ember", "fg.user = \"#010101\"");
        assert_eq!(load("ember", &dir).unwrap().dark.tokens.user, [1, 1, 1]);
    }

    #[test]
    fn the_config_picks_the_theme() {
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        assert_eq!(configured(&config).unwrap(), "ember");
        std::fs::write(&config, "[plugins.x]\na = 1\n").unwrap();
        assert_eq!(configured(&config).unwrap(), "ember");
        std::fs::write(&config, "theme = \"dusk\"\n[plugins.x]\na = 1\n").unwrap();
        assert_eq!(configured(&config).unwrap(), "dusk");
        std::fs::write(&config, "theme = 3").unwrap();
        assert!(configured(&config).is_err());
    }

    #[test]
    fn a_dump_reads_back_as_the_same_theme() {
        let mut p = Palette::ember();
        p.dark.accent = Some([1, 2, 3]);
        p.light.tokens.bg_user = [9, 9, 9];
        let text = dump(&p);
        assert!(text.contains("fg.user = \"#f4f6ff\""), "{text}");
        assert!(text.contains("diff.add_bg"), "{text}");
        assert!(text.contains("fg.marker = \"#82aaff\""), "{text}");
        assert!(text.contains("fg.assistant = \"#c8cbd2\""), "{text}");
        let back = parse(&p.name, &text, |b| {
            Palette::builtin(b).ok_or_else(|| "no".to_owned())
        })
        .unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn list_shows_built_ins_and_files_with_their_errors() {
        let home = tempfile::tempdir().unwrap();
        let dir = themes_dir(home.path());
        write(&dir, "good", "fg.user = \"#ffffff\"");
        write(&dir, "bad", "fg.user = \"nope\"");
        let listed = list(&dir);
        let names: Vec<_> = listed.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["bad", "ember", "good"]);
        assert!(listed[0].error.is_some());
        assert!(listed[1].builtin && listed[1].error.is_none());
        assert!(!listed[2].builtin && listed[2].error.is_none());
    }

    #[test]
    fn live_keeps_the_last_good_theme_and_reports_each_mistake_once() {
        let home = tempfile::tempdir().unwrap();
        let dir = themes_dir(home.path());
        let config = home.path().join("config.toml");
        let (mut live, error) = Live::new(home.path());
        assert_eq!(error, None);
        assert_eq!(**live.current(), Palette::ember());
        assert_eq!(live.refresh(), Refresh::Unchanged);

        write(&dir, "mine", "fg.user = \"#123456\"");
        std::fs::write(&config, "theme = \"mine\"").unwrap();
        let Refresh::Changed(p) = live.refresh() else {
            panic!("the theme should change");
        };
        assert_eq!(p.dark.tokens.user, [0x12, 0x34, 0x56]);

        write(&dir, "mine", "fg.user = \"#zzzzzz\"");
        let Refresh::Failed(error) = live.refresh() else {
            panic!("a bad value should fail");
        };
        assert!(error.contains("#zzzzzz"), "{error}");
        assert_eq!(live.current().dark.tokens.user, [0x12, 0x34, 0x56]);
        // The same mistake is not said again.
        assert_eq!(live.refresh(), Refresh::Unchanged);

        write(&dir, "mine", "fg.user = \"#654321\"");
        assert!(matches!(live.refresh(), Refresh::Changed(_)));
        assert_eq!(live.current().dark.tokens.user, [0x65, 0x43, 0x21]);

        // A broken start keeps ember and says why.
        std::fs::write(&config, "theme = \"gone\"").unwrap();
        let (live, error) = Live::new(home.path());
        assert!(error.unwrap().contains("no theme gone"));
        assert_eq!(**live.current(), Palette::ember());
    }

    #[test]
    fn news_comes_only_from_files_that_matter() {
        let home = tempfile::tempdir().unwrap();
        let dir = themes_dir(home.path());
        let config = home.path().join("config.toml");
        let (mut live, _) = Live::new(home.path());
        write(&dir, "mine", "fg.dim = \"#010203\"");
        std::fs::write(&config, "theme = \"mine\"").unwrap();
        // A batch of unrelated files says nothing, and reads nothing.
        let noise = BTreeSet::from([home.path().join("plugins.json")]);
        assert_eq!(live.news(&noise), None);
        let batch = BTreeSet::from([config.clone(), home.path().join("server.lock")]);
        let news = live.news(&batch).unwrap();
        assert_eq!(news.warning, None);
        assert_eq!(news.palette.dark.tokens.dim, [1, 2, 3]);
        assert_eq!(live.news(&batch), None, "nothing changed since");

        write(&dir, "mine", "fg.dim = 1");
        let news = live.news(&BTreeSet::from([dir.join("mine.toml")])).unwrap();
        assert!(news.warning.unwrap().contains("fg.dim"));
        assert_eq!(
            news.palette.dark.tokens.dim,
            [1, 2, 3],
            "the last good theme"
        );
    }

    #[test]
    fn a_profile_folder_holds_the_config() {
        use crate::tui::keys::Action;
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        // Ignored: with a profile folder, shareable files are read there.
        std::fs::write(home.path().join("config.toml"), "theme = \"gone\"\n").unwrap();
        std::fs::write(
            profile.join("config.toml"),
            "[keys]\n\"ctrl+s\" = \"sessions\"\n",
        )
        .unwrap();
        let (live, error) = Live::new(home.path());
        assert_eq!(error, None);
        assert_eq!(live.keymap().0.get("ctrl+s"), Some(Action::Sessions));
        assert!(live.concerns(&profile.join("config.toml")));
    }

    #[test]
    fn a_keys_change_in_the_config_is_news_too() {
        use crate::tui::keys::Action;
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join("config.toml");
        std::fs::write(&config, "[keys]\n\"ctrl+s\" = \"sessions\"\n").unwrap();
        let (mut live, _) = Live::new(home.path());
        assert_eq!(live.keymap().0.get("ctrl+s"), Some(Action::Sessions));
        let batch = BTreeSet::from([config.clone()]);
        assert_eq!(live.news(&batch), None, "nothing changed since");

        std::fs::write(&config, "[keys]\n\"ctrl+n\" = \"new_session\"\n").unwrap();
        let news = live.news(&batch).unwrap();
        assert_eq!(news.warning, None);
        assert_eq!(news.keys_warning, None);
        assert_eq!(news.keys.get("ctrl+s"), None);
        assert_eq!(news.keys.get("ctrl+n"), Some(Action::NewSession));

        std::fs::write(&config, "[keys]\n\"ctrl+n\" = \"fly\"\n").unwrap();
        let news = live.news(&batch).unwrap();
        assert!(news.keys_warning.unwrap().contains("fly"));
        assert_eq!(news.keys.get("ctrl+n"), None);
        assert_eq!(live.news(&batch), None, "a mistake is said once");
    }

    #[test]
    fn live_cares_about_the_config_and_theme_files_only() {
        let home = tempfile::tempdir().unwrap();
        let (live, _) = Live::new(home.path());
        assert!(live.concerns(&home.path().join("config.toml")));
        assert!(live.concerns(&themes_dir(home.path()).join("x.toml")));
        assert!(!live.concerns(&themes_dir(home.path()).join("x.toml.swp")));
        assert!(!live.concerns(&home.path().join("plugins.json")));
        assert!(!live.concerns(&home.path().join("logs").join("server.log")));
    }
}
