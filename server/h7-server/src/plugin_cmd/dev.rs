//! `h7-server plugin dev` and `h7-server plugin play` (`h7 plugin dev`,
//! `h7 plugin play`, design spec 13.3 and 15.8).
//!
//! `plugin dev <dir>` loads a plugin folder from where its author works on
//! it into this H7 home: it goes into `[plugins] dev` in `config.toml`,
//! and the global runtime loads it after the installed plugins, replacing
//! one of the same name. The folder is checked at once and again on every
//! save, and the problems are printed with their file and line; the server
//! reloads the plugin on its own when a file changes. `--once` adds and
//! checks without watching, and `--off` takes the folder out.
//!
//! `plugin play [dir]` makes a playground: a new H7 home whose `claude` is
//! `fake-claude`, with the plugin loaded as a dev folder, and a chat folder
//! holding one scenario (`devtools/fake-claude/scenarios`). It prints where
//! both are (`--json` for `h7 plugin play`, which opens the TUI there).
//!
//! A dev plugin can never hold `manage` (spec 15.8): such a folder is
//! refused here, and the scripts drop `manage` when one loads (its
//! plugin.toml may gain it later). A dev plugin is never trusted or
//! granted by its name: its answers are kept for its folder only.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, SystemTime};

use h7_protocol::transport;

/// How often `plugin dev` looks for saved files (as the server does).
const WATCH: Duration = Duration::from_millis(500);

/// The most files of a dev folder watched, and how deep.
const WATCH_FILES: usize = 2000;
const WATCH_DEPTH: usize = 6;

/// The scenario `plugin play` runs without `--scenario`.
pub const DEFAULT_SCENARIO: &str = "tools";

/// Files of a scenario copied into the chat folder.
const SCENARIO_FILES: &[&str] = &["fake-claude.jsonl", "fake-claude.chaos.json"];

const DEV_USAGE: &str = "usage: h7-server plugin dev <dir> [--once | --off]";
const PLAY_USAGE: &str =
    "usage: h7-server plugin play [dir] [--scenario <name>] [--in <dir>] [--json] | --list";

/// `plugins.dev` in `home`'s config.toml: `None` when the file cannot be
/// read (the last list stays), else the folders, maybe none.
pub(crate) fn dev_in(home: &Path) -> Option<Vec<PathBuf>> {
    let listed = h7_core::config::get(home, &["plugins", "dev"]).ok()?;
    let listed = listed.as_ref().and_then(|d| d.as_array());
    Some(
        (listed.into_iter().flatten())
            .filter_map(|v| v.as_str().map(PathBuf::from))
            .collect(),
    )
}

/// `h7-server plugin dev ...`.
pub fn dev(args: &[OsString]) -> ExitCode {
    let mut dir = None;
    let (mut once, mut off) = (false, false);
    for arg in args {
        match arg.to_str() {
            Some("--once") => once = true,
            Some("--off") => off = true,
            Some(a) if a.starts_with('-') => return usage(DEV_USAGE),
            _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
            _ => return usage(DEV_USAGE),
        }
    }
    let (Some(dir), false) = (dir, once && off) else {
        return usage(DEV_USAGE);
    };
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => return fail(format!("cannot use the H7 home: {e}")),
    };
    if off {
        return match take_out(&home, &dir) {
            Ok(dir) => {
                println!("{} is no longer loaded", dir.display());
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    let dir = match plugin_folder(&dir) {
        Ok(dir) => dir,
        Err(e) => return fail(e),
    };
    if let Err(e) = set_dev(&home, &dir, true) {
        return fail(e);
    }
    if turned_off(&home, &dir) {
        println!(
            "{}: added from {} (dev), but plugins.disabled in config.toml turns it off: it does not load until you take it out of that list",
            name_of(&dir),
            dir.display()
        );
    } else {
        println!(
            "{}: loaded from {} (dev, unverified); the server reloads it when you save",
            name_of(&dir),
            dir.display()
        );
    }
    let errors = print_check(&dir);
    if once {
        return if errors {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        };
    }
    println!("watching for changes; Ctrl+C stops watching (h7 plugin dev --off <dir> unloads it)");
    let mut seen = stamps(&dir);
    loop {
        std::thread::sleep(WATCH);
        let now = stamps(&dir);
        if now == seen {
            continue;
        }
        seen = now;
        if h7_manifest::code_dir(&dir).is_none() {
            println!("{}: init.luau is gone: it does not load", name_of(&dir));
            continue;
        }
        println!("{}: saved, checking", name_of(&dir));
        print_check(&dir);
    }
}

/// `h7-server plugin play ...`.
pub fn play(args: &[OsString]) -> ExitCode {
    let mut dir = None;
    let mut scenario = DEFAULT_SCENARIO.to_string();
    let mut parent = None;
    let (mut json, mut list) = (false, false);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") => json = true,
            Some("--list") => list = true,
            Some("--scenario") => match args.next().and_then(|s| s.to_str()) {
                Some(name) => scenario = name.to_string(),
                None => return usage(PLAY_USAGE),
            },
            Some("--in") => match args.next() {
                Some(path) => parent = Some(PathBuf::from(path)),
                None => return usage(PLAY_USAGE),
            },
            Some("--record") => {
                eprintln!(
                    "h7-server: plugin play --record is not ready yet: it needs a terminal recorder to write the GIF and the text capture"
                );
                return ExitCode::from(2);
            }
            Some(a) if a.starts_with('-') => return usage(PLAY_USAGE),
            _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
            _ => return usage(PLAY_USAGE),
        }
    }
    let Some(scenarios) = scenarios_dir() else {
        return fail(
            "the playground's scenarios were not found: set H7_SCENARIOS to devtools/fake-claude/scenarios"
                .to_string(),
        );
    };
    if list {
        for (name, about) in scenario_list(&scenarios) {
            println!("{name:<12} {about}");
        }
        return ExitCode::SUCCESS;
    }
    let Some(fake) = fake_claude() else {
        return fail(
            "the playground needs fake-claude: build it (cargo build -p fake-claude) or set H7_FAKE_CLAUDE"
                .to_string(),
        );
    };
    let dir = match plugin_folder(&dir.unwrap_or_else(|| PathBuf::from("."))) {
        Ok(dir) => dir,
        Err(e) => return fail(e),
    };
    let parent = parent.unwrap_or_else(crate::self_test_dir);
    match make_playground(&parent, &dir, &scenarios, &scenario, &fake) {
        Ok(ground) => {
            if json {
                let shown = serde_json::json!({
                    "home": ground.home,
                    "folder": ground.folder,
                    "root": ground.root,
                    "claude": ground.claude,
                    "plugin": dir,
                    "scenario": scenario,
                });
                println!("{shown}");
            } else {
                println!("playground for {} ({scenario}):", name_of(&dir));
                println!("  home    {}", ground.home.display());
                println!("  claude  {}", ground.claude.display());
                println!("  folder  {}", ground.folder.display());
                println!(
                    "open it: set H7_HOME to the home and CLAUDE_CONFIG_DIR to claude, and run h7 in the folder"
                );
            }
            print_check(&dir);
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// Where a playground is.
#[derive(Debug)]
pub struct Playground {
    /// The folder it all is in: deleting it deletes the playground.
    pub root: PathBuf,
    /// Its H7 home.
    pub home: PathBuf,
    /// The chat folder, where fake-claude reads the scenario.
    pub folder: PathBuf,
    /// Its Claude config folder (`CLAUDE_CONFIG_DIR`), empty: the chat
    /// list and `h7.history` never see the user's own chats.
    pub claude: PathBuf,
}

/// Makes a playground in a new folder of `parent`: a home whose `claude`
/// is `fake` and that loads `plugin` as a dev folder, and a chat folder
/// with scenario `scenario` from `scenarios`, and an empty Claude config
/// folder.
pub fn make_playground(
    parent: &Path,
    plugin: &Path,
    scenarios: &Path,
    scenario: &str,
    fake: &Path,
) -> Result<Playground, String> {
    let source = scenario_dir(scenarios, scenario).ok_or_else(|| {
        let names: Vec<String> = (scenario_list(scenarios).into_iter())
            .map(|(name, _)| name)
            .collect();
        format!("no scenario {scenario:?} (there are {})", names.join(", "))
    })?;
    let nanos = (SystemTime::now().duration_since(SystemTime::UNIX_EPOCH))
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let root = parent.join(format!("h7-play-{}-{nanos:08x}", std::process::id()));
    crate::private_dir(&root).map_err(|e| format!("cannot make {}: {e}", root.display()))?;
    let home = transport::canonical_home(&root.join("home"))
        .map_err(|e| format!("cannot make the playground's home: {e}"))?;
    let folder = root.join("chat");
    fs::create_dir_all(&folder).map_err(|e| format!("cannot make {}: {e}", folder.display()))?;
    let claude = root.join("claude");
    fs::create_dir_all(&claude).map_err(|e| format!("cannot make {}: {e}", claude.display()))?;
    for file in SCENARIO_FILES {
        let from = source.join(file);
        if from.is_file() {
            fs::copy(&from, folder.join(file))
                .map_err(|e| format!("cannot copy {}: {e}", from.display()))?;
        }
    }
    let config = format!(
        "claude = {}\n\n[plugins]\ndev = [{}]\n",
        toml_string(&fake.to_string_lossy()),
        toml_string(&plugin.to_string_lossy())
    );
    fs::write(home.join("config.toml"), config)
        .map_err(|e| format!("cannot write the playground's config.toml: {e}"))?;
    Ok(Playground {
        root,
        home,
        folder,
        claude,
    })
}

/// `text` as a TOML string.
fn toml_string(text: &str) -> String {
    toml::Value::String(text.to_string()).to_string()
}

/// The scenario folder `name` in `scenarios`, if it is one: a plain name
/// with a `fake-claude.jsonl`.
fn scenario_dir(scenarios: &Path, name: &str) -> Option<PathBuf> {
    let plain = !name.is_empty()
        && (name.chars()).all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
    let dir = scenarios.join(name);
    (plain && dir.join("fake-claude.jsonl").is_file()).then_some(dir)
}

/// Every scenario in `scenarios`, by name, with its `about.txt` line.
pub fn scenario_list(scenarios: &Path) -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = (fs::read_dir(scenarios).into_iter().flatten())
        .filter_map(|e| e.ok())
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .filter(|name| scenario_dir(scenarios, name).is_some())
        .map(|name| {
            let about = fs::read_to_string(scenarios.join(&name).join("about.txt"))
                .ok()
                .and_then(|t| t.lines().next().map(str::to_owned))
                .unwrap_or_default();
            (name, about)
        })
        .collect();
    found.sort();
    found
}

/// The scenarios: `H7_SCENARIOS`, else `scenarios` next to this program
/// (a release archive and `scripts/build` put them there), else, in a
/// build from the sources, the checkout's `devtools/fake-claude/scenarios`:
/// found above the program, or where this crate was built from (a target
/// folder outside the checkout).
fn scenarios_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("H7_SCENARIOS").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let here = program_dir();
    let next_to = here.as_ref().map(|here| here.join("scenarios"));
    let above = (here.iter())
        .flat_map(|here| here.ancestors().take(6))
        .map(|d| d.join("devtools").join("fake-claude").join("scenarios"));
    (next_to.into_iter())
        .chain(above)
        .chain([checkout
            .join("devtools")
            .join("fake-claude")
            .join("scenarios")])
        .find(|d| d.is_dir())
}

/// fake-claude: `H7_FAKE_CLAUDE`, else next to this program (a release
/// archive, `scripts/build` and a cargo build put it there).
fn fake_claude() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("H7_FAKE_CLAUDE").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(path));
    }
    let fake = program_dir()?.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    fake.is_file().then_some(fake)
}

/// The folder this program is in, links resolved: Homebrew runs it
/// through a link in its `bin`, and the playground's files are next to
/// the program itself.
fn program_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = resolved(&exe).unwrap_or(exe);
    exe.parent().map(Path::to_path_buf)
}

/// `dir`, resolved, if it is a plugin folder a dev or play run may load:
/// it has a `src/init.luau` (spec 13.1, what `h7 plugin migrate` writes)
/// or today's `init.luau`, and does not ask for `manage`.
fn plugin_folder(dir: &Path) -> Result<PathBuf, String> {
    let dir = resolved(dir).map_err(|e| format!("cannot open {}: {e}", dir.display()))?;
    if h7_manifest::code_dir(&dir).is_none() {
        return Err(format!(
            "{} is not a plugin folder: it has no src/init.luau (or init.luau)",
            dir.display()
        ));
    }
    if asks_manage(&dir) {
        return Err(format!(
            "{}: a dev plugin can never hold manage (it installs and removes plugins); install it from the registry",
            name_of(&dir)
        ));
    }
    Ok(dir)
}

/// Whether the plugin in `dir` asks for `manage`: in `[permissions]`, or
/// as a scope of the Plugins service (`[services.plugins] scopes`).
fn asks_manage(dir: &Path) -> bool {
    if let Ok(m) = h7_manifest::parse_dir(dir)
        && m.permissions.has("manage")
    {
        return true;
    }
    let Ok(text) = fs::read_to_string(dir.join("plugin.toml")) else {
        return false;
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return false;
    };
    let listed = |v: Option<&toml::Value>| {
        (v.and_then(toml::Value::as_array).into_iter().flatten())
            .any(|s| s.as_str() == Some("manage"))
    };
    let services = table.get("services");
    let plugins = services.and_then(|s| s.get("plugins"));
    listed(plugins.and_then(|p| p.get("scopes")))
        || listed(table.get("permissions"))
        || (table.get("permissions"))
            .and_then(toml::Value::as_table)
            .is_some_and(|p| p.contains_key("manage"))
}

/// `dir` made absolute and resolved, without Windows' `\\?\` prefix.
pub(super) fn resolved(dir: &Path) -> std::io::Result<PathBuf> {
    let full = fs::canonicalize(dir)?;
    let text = full.to_string_lossy();
    Ok(match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => PathBuf::from(format!(r"\\{rest}")),
        None => match text.strip_prefix(r"\\?\") {
            Some(rest) => PathBuf::from(rest),
            None => full,
        },
    })
}

/// Takes `dir` out of `plugins.dev` in `home`'s config.toml: the folder
/// taken out. A folder that is gone can still be taken out (a relative
/// path is made absolute from here); one that is not listed is an error.
pub(crate) fn take_out(home: &Path, dir: &Path) -> Result<PathBuf, String> {
    let dir = resolved(dir)
        .or_else(|_| std::path::absolute(dir))
        .unwrap_or_else(|_| dir.to_path_buf());
    if set_dev(home, &dir, false)? {
        Ok(dir)
    } else {
        Err(format!(
            "{} is not in plugins.dev in config.toml: nothing was taken out",
            dir.display()
        ))
    }
}

/// Adds `dir` to `plugins.dev` in `home`'s config.toml, or takes it out;
/// whether the list changed.
fn set_dev(home: &Path, dir: &Path, on: bool) -> Result<bool, String> {
    let same =
        |a: &str, b: &str| h7_core::folder_key(Path::new(a)) == h7_core::folder_key(Path::new(b));
    h7_core::config::set_dev(home, &dir.to_string_lossy(), on, same)
        .map_err(|e| format!("cannot change config.toml: {e}"))
}

/// Prints `dir`'s check problems, or that it is fine; whether one is an
/// error. A problem with a manifest key and no place of its own is in
/// `plugin.toml`.
fn print_check(dir: &Path) -> bool {
    let problems = h7_manifest::check_dir(dir);
    for problem in &problems {
        let file = if problem.at.is_none() && !problem.key.is_empty() {
            "plugin.toml: "
        } else {
            ""
        };
        println!("  {file}{problem}");
    }
    if problems.is_empty() {
        println!("  check: ok");
    }
    (problems.iter()).any(|p| p.level == h7_manifest::Level::Error)
}

/// Whether `plugins.disabled` in `home`'s config.toml names `dir`'s
/// plugin, so the server skips it (as the loader does: with or without
/// `.luau`).
fn turned_off(home: &Path, dir: &Path) -> bool {
    let name = name_of(dir);
    crate::plugins::disabled_in(home)
        .unwrap_or_default()
        .iter()
        .any(|d| d.strip_suffix(".luau").unwrap_or(d) == name)
}

/// The plugin's name: its folder's.
fn name_of(dir: &Path) -> String {
    (dir.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Each `.luau` file and `plugin.toml` under `dir` (not hidden, not in
/// hidden folders) and its change time and size: what the server reloads
/// for when one is saved, added or removed. Editor swap and backup files
/// and other files are skipped, and do not count toward the cap.
fn stamps(dir: &Path) -> BTreeMap<PathBuf, (Option<SystemTime>, u64)> {
    let mut found = BTreeMap::new();
    let mut todo = vec![(dir.to_path_buf(), 0)];
    while let Some((at, depth)) = todo.pop() {
        for entry in fs::read_dir(&at).into_iter().flatten().flatten() {
            if found.len() >= WATCH_FILES {
                return found;
            }
            let path = entry.path();
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                if !hidden && depth < WATCH_DEPTH {
                    todo.push((path, depth + 1));
                }
            } else if !hidden && watched(&path) {
                found.insert(path, (meta.modified().ok(), meta.len()));
            }
        }
    }
    found
}

/// Whether a change to `path` reloads the plugin: a `.luau` file or the
/// `plugin.toml`.
fn watched(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "luau")
        || path.file_name().is_some_and(|n| n == "plugin.toml")
}

pub(super) fn usage(text: &str) -> ExitCode {
    eprintln!("{text}");
    ExitCode::from(2)
}

pub(super) fn fail(e: String) -> ExitCode {
    eprintln!("h7-server: {e}");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests;
