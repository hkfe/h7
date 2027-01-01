//! `h7-server plugin ...`: the plugin author's commands on this H7's plugin
//! host (spec 12), with no server running.
//!
//! ```text
//! h7-server plugin check [--json] [--strict] [dir...]
//! h7-server plugin pack [dir] [--out <dir>] [--json]
//! h7-server plugin publish [dir] --dry-run [--out <dir>]
//! h7-server plugin new <name> [--dir <parent>]
//! h7-server plugin test [dir] [--json] [-k <text>]
//! h7-server plugin dry-run [dir] [--json]
//! h7-server plugin migrate [dir] [--json]
//! h7-server plugin fork <name> [dir] [--home <dir>]
//! h7-server plugin types [dir]
//! ```
//!
//! `check` is the manifest, layout, lint and docs check of
//! `h7_plugins_host::manifest::check_dir`, plus whether this H7 can start
//! the plugin (its plugin API, H7 version and `[services]`). `pack` and
//! `publish --dry-run` write the registry build exactly as 0.5 did (same
//! layout rules, same bytes), so published hashes stay valid. `test` runs
//! the plugin's specs on the plugin host (`crate::plugin_test`). `dry-run`
//! runs it there dry on a scratch thread and prints the calls it held
//! back (plugin API v3 16.6). `migrate` moves a plugin API 2 folder
//! (`schema = 3`) to plugin API 3. `types` writes the plugin's own Luau
//! types for editors (`types/plugin.d.luau`). `fork` copies an installed
//! plugin into a folder you change (`fork.rs`). Installing, updating,
//! pinning, rolling back and removing are the `plugins` service's
//! (`/plugin` in a client, or `h7 plugin pin <name>` and
//! `h7 plugin rollback <name>`), not commands here.

mod check;
pub mod dry_run;
mod fork;
mod migrate;
mod new;
mod pack;
mod types;

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};

use h7_errors::{Code, Coded};

pub use check::{Checked, check_dirs, fit, to_json as checked_json};
pub use fork::{FORK_FILE, Forked, Upstream, fork, upstream};
pub use migrate::{API3_SINCE, Migrated, migrate};
pub use new::{create, files as new_files};
pub use pack::{Packed, index_entry, pack_dir};
pub use types::{API_FILE, Written as TypesWritten, shipped, write as write_types};

use crate::error::ServerError;
use crate::term::Term;

/// The plugin commands' usage lines, also in `args::USAGE`.
pub const USAGE: &str = "\
  h7-server plugin check [--json] [--strict] [dir...]
                                         check plugin folders: manifest, layout, lints, docs,
                                         and whether this H7 can start them (--strict: a plugin
                                         this H7 cannot start is an error, not a warning)
  h7-server plugin pack [dir] [--out <dir>] [--json]
                                         the registry build of a plugin folder (<sha256>.tar.gz)
  h7-server plugin publish [dir] --dry-run [--out <dir>]
                                         the build and the unsigned marketplace.json CI makes for it
  h7-server plugin new <name> [--dir <parent>]
                                         a new plugin folder that passes plugin check
  h7-server plugin defaults [--json]     the default plugins this H7 ships, and the ones it
                                         holds back because it cannot start them
  h7-server plugin defaults --reset [--home <dir>] [name...]
                                         install removed defaults again (all without names)
  h7-server plugin test [dir] [--json] [-k <text>]
                                         run the plugin's tests/*.spec.luau against a fake H7
                                         (-k: only the cases whose name contains the text)
  h7-server plugin dry-run [dir] [--json]
                                         run the plugin dry on a fake H7's scratch thread and list
                                         the calls it would make that are not reads; none is done
  h7-server plugin migrate [dir] [--json]
                                         move a plugin API 2 folder (schema = 3) to plugin API 3:
                                         rewrites plugin.toml and lists what is left to do
  h7-server plugin fork <name> [dir] [--home <dir>]
                                         copy an installed plugin into a folder (default ./<name>)
                                         and record its upstream in .h7-fork.toml
  h7-server plugin types [dir]           write the plugin's Luau types for editors
                                         (types/plugin.d.luau), beside H7's shipped ones";

/// The plugin codes, each also in `h7_errors::BUILTIN`.
pub mod codes {
    use h7_errors::Code;
    /// A plugin folder has problems that stop it.
    pub const PLUGIN_PROBLEMS: Code = h7_errors::codes::PLUGIN_PROBLEMS;
    /// A plugin folder cannot be packed or made.
    pub const PLUGIN_FOLDER: Code = h7_errors::codes::PLUGIN_FOLDER;
}

/// One `plugin` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginCommand {
    Check {
        dirs: Vec<PathBuf>,
        json: bool,
        strict: bool,
    },
    Pack {
        dir: PathBuf,
        out: Option<PathBuf>,
        json: bool,
    },
    /// `publish --dry-run`: opening the pull request is not in 0.6.
    Publish {
        dir: PathBuf,
        out: Option<PathBuf>,
    },
    New {
        name: String,
        parent: PathBuf,
    },
    Test {
        dir: PathBuf,
        json: bool,
        filter: Option<String>,
    },
    /// Runs a plugin dry on a scratch thread and prints the trace.
    DryRun {
        dir: PathBuf,
        json: bool,
    },
    /// Moves a plugin API 2 folder to plugin API 3.
    Migrate {
        dir: PathBuf,
        json: bool,
    },
    /// Writes the plugin's Luau types (`types/plugin.d.luau`).
    Types {
        dir: PathBuf,
    },
    /// The embedded default plugins, and which ones this H7 holds back.
    Defaults {
        json: bool,
    },
    /// `defaults --reset`: brings removed defaults back.
    ResetDefaults {
        home: Option<PathBuf>,
        names: Vec<String>,
    },
    /// Copies an installed plugin into a folder you change.
    Fork {
        name: String,
        dir: Option<PathBuf>,
        home: Option<PathBuf>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum PluginCmdError {
    #[error("{failed} of {checked} plugin folders have problems that stop them")]
    CheckFailed { failed: usize, checked: usize },
    #[error("{} has problems that stop it:\n  {}", dir.display(), problems.join("\n  "))]
    Problems { dir: PathBuf, problems: Vec<String> },
    #[error("{} cannot be packed:\n  {}", dir.display(), problems.join("\n  "))]
    Layout { dir: PathBuf, problems: Vec<String> },
    #[error("{} does not pack: {why}", dir.display())]
    Build { dir: PathBuf, why: String },
    #[error("cannot read {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("cannot write {}: {source}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error(
        "{name:?} is not a plugin name: start with a lowercase letter and use at most 40 \
         lowercase letters, digits and dashes (not a name H7 keeps, nor a Windows device name)"
    )]
    BadName { name: String },
    #[error("{} is there and is not an empty folder", target.display())]
    Taken { target: PathBuf },
    #[error("{failed} of {total} plugin tests failed")]
    TestsFailed { failed: usize, total: usize },
    #[error("the plugin tests cannot run")]
    Tests(#[from] crate::plugin_test::TestError),
    #[error("{} cannot be migrated: {why}", dir.display())]
    Migrate { dir: PathBuf, why: String },
    #[error("{name} is not installed")]
    NotInstalled { name: String },
    #[error("{} is there and is not an empty folder", target.display())]
    ForkTarget { target: PathBuf },
}

impl PluginCmdError {
    fn read(path: &Path, source: io::Error) -> PluginCmdError {
        PluginCmdError::Read {
            path: path.to_path_buf(),
            source,
        }
    }

    fn write(path: &Path, source: io::Error) -> PluginCmdError {
        PluginCmdError::Write {
            path: path.to_path_buf(),
            source,
        }
    }
}

impl Coded for PluginCmdError {
    fn code(&self) -> Code {
        match self {
            PluginCmdError::CheckFailed { .. }
            | PluginCmdError::Problems { .. }
            | PluginCmdError::TestsFailed { .. }
            | PluginCmdError::Migrate { .. } => codes::PLUGIN_PROBLEMS,
            _ => codes::PLUGIN_FOLDER,
        }
    }

    fn next_step(&self) -> Option<String> {
        Some(match self {
            PluginCmdError::CheckFailed { .. } => {
                "fix the problems listed above, then run h7-server plugin check again".into()
            }
            PluginCmdError::Problems { dir, .. } => {
                format!(
                    "fix them; h7-server plugin check {} lists every problem",
                    dir.display()
                )
            }
            PluginCmdError::Layout { .. } => {
                "move or remove the files named; a plugin folder holds plugin.toml, README.md, \
                 CHANGELOG.md, src/, tests/, assets/, backends/ and models/"
                    .into()
            }
            PluginCmdError::BadName { .. } => "pick a name such as my-plugin".into(),
            PluginCmdError::TestsFailed { .. } => {
                "fix the failing cases above; -k <name> runs only some of them".into()
            }
            PluginCmdError::Tests(crate::plugin_test::TestError::NoSpecs(_)) => {
                "add tests/<name>.spec.luau; docs/plugins/guide/testing.md shows how".into()
            }
            PluginCmdError::Tests(_) => {
                "run h7-server plugin check on the folder, then try again".into()
            }
            PluginCmdError::Taken { .. } => "pick another name, or --dir another folder".into(),
            PluginCmdError::Migrate { .. } => {
                "migrate takes a plugin.toml that reads as TOML and says schema = 3".into()
            }
            PluginCmdError::NotInstalled { name } => {
                format!(
                    "h7 plugin list shows what is installed; h7 plugin install {name} installs it"
                )
            }
            PluginCmdError::ForkTarget { .. } => {
                "give another folder: h7 plugin fork <name> <dir>".into()
            }
            PluginCmdError::Build { .. }
            | PluginCmdError::Read { .. }
            | PluginCmdError::Write { .. } => {
                "check the folder and its files, then try again".into()
            }
        })
    }
}

fn usage(why: impl Into<String>) -> ServerError {
    ServerError::Usage(format!("{}\nusage:\n{USAGE}", why.into()))
}

/// Parses the words after `plugin`.
pub fn parse(words: &[String]) -> Result<PluginCommand, ServerError> {
    let Some((verb, rest)) = words.split_first() else {
        return Err(usage("plugin takes a command"));
    };
    let verb = verb.as_str();
    match verb {
        "check" => {
            let (mut json, mut strict, mut dirs) = (false, false, Vec::new());
            for w in rest {
                match w.as_str() {
                    "--json" => json = true,
                    "--strict" => strict = true,
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin check: unknown flag {flag}")));
                    }
                    dir => dirs.push(PathBuf::from(dir)),
                }
            }
            if dirs.is_empty() {
                dirs.push(PathBuf::from("."));
            }
            Ok(PluginCommand::Check { dirs, json, strict })
        }
        "pack" | "publish" => {
            let (mut dir, mut out, mut json, mut dry) = (None, None, false, false);
            let mut it = rest.iter();
            while let Some(w) = it.next() {
                match w.as_str() {
                    "--json" if verb == "pack" => json = true,
                    "--dry-run" if verb == "publish" => dry = true,
                    "--out" => match it.next() {
                        Some(o) => out = Some(PathBuf::from(o)),
                        None => return Err(usage("--out needs a folder")),
                    },
                    "--repo" if verb == "publish" => {
                        return Err(usage(
                            "plugin publish --repo is not in H7 0.6: open a pull request that \
                             adds plugins/<name>/ to hkfe/h7",
                        ));
                    }
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin {verb}: unknown flag {flag}")));
                    }
                    d if dir.is_none() => dir = Some(PathBuf::from(d)),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let dir = dir.unwrap_or_else(|| PathBuf::from("."));
            if verb == "pack" {
                return Ok(PluginCommand::Pack { dir, out, json });
            }
            if !dry {
                return Err(usage(
                    "plugin publish needs --dry-run: H7 0.6 publishes by pull request",
                ));
            }
            Ok(PluginCommand::Publish { dir, out })
        }
        "new" => {
            let (mut name, mut parent) = (None, PathBuf::from("."));
            let mut it = rest.iter();
            while let Some(w) = it.next() {
                match w.as_str() {
                    "--dir" => match it.next() {
                        Some(d) => parent = PathBuf::from(d),
                        None => return Err(usage("--dir needs a folder")),
                    },
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin new: unknown flag {flag}")));
                    }
                    n if name.is_none() => name = Some(n.to_string()),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let name = name.ok_or_else(|| usage("plugin new takes a name"))?;
            Ok(PluginCommand::New { name, parent })
        }
        "test" => {
            let (mut dir, mut json, mut filter) = (None, false, None);
            let mut it = rest.iter();
            while let Some(w) = it.next() {
                match w.as_str() {
                    "--json" => json = true,
                    "-k" => match it.next() {
                        Some(k) => filter = Some(k.clone()),
                        None => return Err(usage("-k needs the text to match")),
                    },
                    "--update" => {
                        return Err(usage(
                            "plugin test --update is not in H7 0.6: specs have no snapshots",
                        ));
                    }
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin test: unknown flag {flag}")));
                    }
                    d if dir.is_none() => dir = Some(PathBuf::from(d)),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let dir = dir.unwrap_or_else(|| PathBuf::from("."));
            Ok(PluginCommand::Test { dir, json, filter })
        }
        "defaults" => match rest {
            [] => Ok(PluginCommand::Defaults { json: false }),
            [flag] if flag == "--json" => Ok(PluginCommand::Defaults { json: true }),
            [flag, more @ ..] if flag == "--reset" => {
                let mut home = None;
                let mut names = Vec::new();
                let mut words = more.iter();
                while let Some(w) = words.next() {
                    match w.as_str() {
                        "--home" => match words.next() {
                            Some(dir) => home = Some(PathBuf::from(dir)),
                            None => return Err(usage("--home takes a folder")),
                        },
                        flag if flag.starts_with("--") => {
                            return Err(usage(format!("plugin defaults --reset has no {flag}")));
                        }
                        name => names.push(name.to_string()),
                    }
                }
                Ok(PluginCommand::ResetDefaults { home, names })
            }
            _ => Err(usage("plugin defaults takes only --json")),
        },
        "migrate" | "dry-run" => {
            let (mut dir, mut json) = (None, false);
            for w in rest {
                match w.as_str() {
                    "--json" => json = true,
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin {verb}: unknown flag {flag}")));
                    }
                    d if dir.is_none() => dir = Some(PathBuf::from(d)),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let dir = dir.unwrap_or_else(|| PathBuf::from("."));
            if verb == "dry-run" {
                return Ok(PluginCommand::DryRun { dir, json });
            }
            Ok(PluginCommand::Migrate { dir, json })
        }
        "fork" => {
            let (mut name, mut dir, mut home) = (None, None, None);
            let mut it = rest.iter();
            while let Some(w) = it.next() {
                match w.as_str() {
                    "--home" => match it.next() {
                        Some(h) => home = Some(PathBuf::from(h)),
                        None => return Err(usage("--home takes a folder")),
                    },
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin fork: unknown flag {flag}")));
                    }
                    n if name.is_none() => name = Some(n.to_string()),
                    d if dir.is_none() => dir = Some(PathBuf::from(d)),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let name =
                name.ok_or_else(|| usage("plugin fork takes the name of an installed plugin"))?;
            Ok(PluginCommand::Fork { name, dir, home })
        }
        "types" => {
            let mut dir = None;
            for w in rest {
                match w.as_str() {
                    flag if flag.starts_with('-') => {
                        return Err(usage(format!("plugin types: unknown flag {flag}")));
                    }
                    d if dir.is_none() => dir = Some(PathBuf::from(d)),
                    extra => return Err(usage(format!("unexpected argument {extra}"))),
                }
            }
            let dir = dir.unwrap_or_else(|| PathBuf::from("."));
            Ok(PluginCommand::Types { dir })
        }
        old if is_gone(old, false) => Err(usage(format!(
            "plugin {old} is not in H7 0.6 ({})",
            gone(old)
        ))),
        other => Err(usage(format!("unknown plugin command {other}"))),
    }
}

/// One plugin authoring command, here or gone: a row of [`VERBS`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verb {
    /// The word typed: `check` for `h7-server plugin check`, or a whole
    /// command of H7 0.5's server such as `plugin-check`.
    pub name: &'static str,
    /// A command of its own (`h7-server <name>`), not one of `plugin`'s.
    pub top: bool,
    /// Its arguments, as the usage shows them.
    pub args: &'static str,
    /// What it does. For a gone command, what to do instead.
    pub doc: &'static str,
    /// Not in H7 0.6.
    pub gone: bool,
}

const fn here(name: &'static str, args: &'static str, doc: &'static str) -> Verb {
    Verb {
        name,
        top: false,
        args,
        doc,
        gone: false,
    }
}

const fn gone_verb(name: &'static str, top: bool, doc: &'static str) -> Verb {
    Verb {
        name,
        top,
        args: "",
        doc,
        gone: true,
    }
}

const INSTALL: &str =
    "install and update with /plugin in a client; the server asks before it installs";

/// Every plugin authoring command H7 0.6 has, and every 0.5 one it does
/// not. The one table: [`gone`] answers from it, and [`verbs_markdown`]
/// writes it into the plugin guide.
pub const VERBS: &[Verb] = &[
    here(
        "new",
        "<name> [--dir <parent>]",
        "a new plugin folder that passes plugin check",
    ),
    here(
        "check",
        "[--json] [--strict] [dir...]",
        "checks the manifest, layout, docs, scopes and calls, and whether this H7 can start it (--strict: a plugin this H7 cannot start is an error)",
    ),
    here(
        "test",
        "[dir] [--json] [-k <text>]",
        "runs tests/*.spec.luau against a fake H7 (-k: only the cases whose name contains the text)",
    ),
    here(
        "dry-run",
        "[dir] [--json]",
        "runs the plugin dry on a fake H7's scratch thread and lists the calls it would make that are not reads; none is done",
    ),
    here(
        "migrate",
        "[dir] [--json]",
        "moves a plugin API 2 folder (schema = 3) to plugin API 3 and lists what is left to do",
    ),
    here(
        "types",
        "[dir]",
        "writes the plugin's Luau types for editors into types/: its settings, stores, dependency exports, hook points and error codes, and H7's shipped types; check writes them again",
    ),
    here(
        "pack",
        "[dir] [--out <dir>] [--json]",
        "the registry build of a plugin folder",
    ),
    here(
        "publish",
        "[dir] --dry-run [--out <dir>]",
        "the build and the unsigned marketplace.json CI makes for it; you publish by pull request",
    ),
    here(
        "defaults",
        "[--json] | --reset [--home <dir>] [name...]",
        "the default plugins this H7 ships, or installs removed ones again",
    ),
    here(
        "fork",
        "<name> [dir] [--home <dir>]",
        "copies an installed plugin into a folder you change and records its upstream in .h7-fork.toml; h7 plugin fork then runs it as h7 plugin dev does",
    ),
    gone_verb("install", false, INSTALL),
    gone_verb("update", false, INSTALL),
    gone_verb("consent", false, INSTALL),
    gone_verb(
        "dev",
        false,
        "run h7 plugin dev on the folder, or list it under [plugins] dev in config.toml: H7 loads it and reloads it on save",
    ),
    gone_verb(
        "play",
        false,
        "run h7-server plugin test, or load the folder as a dev folder",
    ),
    gone_verb(
        "tools",
        false,
        "H7 0.6 installs no Luau tools; plugin check skips the type, style and lint stages",
    ),
    gone_verb("plugin-check", true, "use h7-server plugin check"),
    gone_verb("plugin-test", true, "use h7-server plugin test"),
    gone_verb("plugin-migrate", true, "use h7-server plugin migrate"),
    gone_verb(
        "seed",
        true,
        "default plugins install when the server starts",
    ),
];

/// Whether `name` is a gone 0.5 command: one of `plugin`'s, or with `top`
/// a command of its own.
pub fn is_gone(name: &str, top: bool) -> bool {
    VERBS
        .iter()
        .any(|v| v.gone && v.top == top && v.name == name)
}

/// Why a 0.5 plugin command is not here, and what to do instead.
pub fn gone(verb: &str) -> &'static str {
    VERBS
        .iter()
        .find(|v| v.gone && v.name == verb)
        .map_or("it ran on the 0.5 server", |v| v.doc)
}

/// The line before [`verbs_markdown`] in the plugin guide
/// (`docs/plugins/guide/first-plugin.md`).
pub const VERBS_BEGIN: &str =
    "<!-- plugin commands: written from VERBS in server/h7-server/src/plugin_cmd/mod.rs -->";
/// The line after it.
pub const VERBS_END: &str = "<!-- end of plugin commands -->";

/// [`VERBS`] as the plugin guide shows them: the commands, then what
/// replaced the 0.5 ones.
pub fn verbs_markdown() -> String {
    let words = |v: &Verb| {
        let cmd = if v.top {
            format!("h7-server {}", v.name)
        } else {
            format!("h7-server plugin {}", v.name)
        };
        if v.args.is_empty() {
            cmd
        } else {
            format!("{cmd} {}", v.args)
        }
    };
    let mut o = String::from("| Command | What it does |\n|---|---|\n");
    for v in VERBS.iter().filter(|v| !v.gone) {
        let _ = writeln!(o, "| `{}` | {} |", words(v).replace('|', "\\|"), v.doc);
    }
    o.push_str("\nThese H7 0.5 commands are gone:\n\n| Command | Instead |\n|---|---|\n");
    for v in VERBS.iter().filter(|v| v.gone) {
        let _ = writeln!(o, "| `{}` | {} |", words(v), v.doc);
    }
    o
}

/// Runs one `plugin` command.
pub fn run(cmd: PluginCommand) -> Result<(), ServerError> {
    let h7 = this_h7();
    // Plain text unless stdout is a terminal (see `crate::term`).
    let t = Term::stdout();
    match cmd {
        PluginCommand::Check { dirs, json, strict } => {
            let checked = check_dirs(&dirs, strict, &h7);
            if json {
                println!("{}", check::to_json(&checked));
            } else {
                for c in &checked {
                    println!("{}", c.render(&t));
                }
                let luau = "the Luau type, style and lint stages (luau-analyze, StyLua, selene) \
                            do not run in H7 0.6";
                if t.rich {
                    println!();
                }
                println!("{}", t.detail(&format!("note: {luau}"), luau));
            }
            let failed = checked.iter().filter(|c| c.failed()).count();
            if failed > 0 {
                return Err(PluginCmdError::CheckFailed {
                    failed,
                    checked: checked.len(),
                }
                .into());
            }
            Ok(())
        }
        PluginCommand::Pack { dir, out, json } => {
            let dir = pack::folder(&dir)?;
            let packed = pack_dir(&dir)?;
            let out = out.unwrap_or_else(|| pack::default_out(&dir));
            let path = out.join(packed.file_name());
            pack::write_file(&path, &packed.build)?;
            if json {
                let shown = serde_json::json!({
                    "name": packed.name,
                    "version": packed.version.to_string(),
                    "sha256": packed.sha256,
                    "path": path,
                    "files": packed.files.iter().map(|(p, _)| p).collect::<Vec<_>>(),
                });
                println!("{shown}");
            } else {
                let plain = format!(
                    "{} {}: {} files, sha256 {}",
                    packed.name,
                    packed.version,
                    packed.files.len(),
                    packed.sha256
                );
                let title = format!("Packed {} {}", packed.name, packed.version);
                let files = format!("{} files", packed.files.len());
                println!("{}", t.ok(&plain, &title, &files));
                if t.rich {
                    println!("{}", t.detail("", &format!("sha256 {}", packed.sha256)));
                }
                let wrote = format!("wrote {}", path.display());
                println!("{}", t.detail(&format!("  {wrote}"), &wrote));
            }
            Ok(())
        }
        PluginCommand::Publish { dir, out } => {
            let dir = pack::folder(&dir)?;
            let packed = pack_dir(&dir)?;
            let out = out.unwrap_or_else(|| {
                pack::default_out(&dir)
                    .join(format!("h7-publish-{}-{}", packed.name, packed.version))
            });
            pack::dry_run(&packed, &out)?;
            let plain = format!(
                "{} {} (sha256 {}): dry run, nothing was published",
                packed.name, packed.version, packed.sha256
            );
            let title = format!("Dry run of {} {}", packed.name, packed.version);
            println!("{}", t.ok(&plain, &title, "nothing was published"));
            if t.rich {
                println!("{}", t.detail("", &format!("sha256 {}", packed.sha256)));
            }
            for wrote in [
                out.join(h7_plugins_host::packages::index::FILE),
                out.join("builds").join(packed.file_name()),
            ] {
                let wrote = format!("wrote {}", wrote.display());
                println!("{}", t.detail(&format!("  {wrote}"), &wrote));
            }
            Ok(())
        }
        PluginCommand::Defaults { json } => {
            let rows: Vec<(String, Vec<String>)> = crate::defaults::EMBEDDED
                .iter()
                .map(|d| (d.name.to_string(), crate::defaults::held_why(d, &h7)))
                .collect();
            if json {
                let shown: Vec<serde_json::Value> = rows
                    .iter()
                    .map(|(name, why)| {
                        serde_json::json!({ "name": name, "ships": why.is_empty(), "held": why })
                    })
                    .collect();
                println!("{}", serde_json::Value::Array(shown));
            } else {
                for (name, why) in &rows {
                    match why.first() {
                        None => println!("{}", t.ok(&format!("{name}: ships"), name, "ships")),
                        Some(first) => {
                            let held = format!("held: {first}");
                            println!("{}", t.warn(&format!("{name}: {held}"), name, &held));
                        }
                    }
                }
            }
            Ok(())
        }
        PluginCommand::ResetDefaults { home, names } => {
            let known: Vec<&str> = crate::defaults::EMBEDDED.iter().map(|d| d.name).collect();
            if let Some(bad) = names.iter().find(|n| !known.contains(&n.as_str())) {
                return Err(usage(format!(
                    "{bad} is not a default plugin of this H7 (h7-server plugin defaults lists them)"
                )));
            }
            let home = crate::boot::resolve_home(home.as_deref());
            let done = crate::defaults::reset(&home, &names, crate::defaults::EMBEDDED, &h7)
                .map_err(|e| PluginCmdError::Write {
                    path: h7_plugins_host::packages::lockfile::plugins_dir(&home),
                    source: e,
                })?;
            for (name, outcome) in &done {
                let said = crate::defaults::describe(outcome);
                let plain = format!("{name}: {said}");
                match outcome {
                    crate::defaults::Outcome::Held { .. } => {
                        println!("{}", t.warn(&plain, name, &said))
                    }
                    _ => println!("{}", t.ok(&plain, name, &said)),
                }
            }
            let restart = "restart H7 (or /plugin reload <name>) to load what was installed";
            if t.rich {
                println!();
            }
            println!("{}", t.detail(restart, restart));
            Ok(())
        }
        PluginCommand::New { name, parent } => {
            let dir = create(&name, &parent)?;
            let created = format!("created {}", dir.display());
            println!(
                "{}",
                t.ok(&created, &format!("Created {}", dir.display()), "")
            );
            let check = format!("h7-server plugin check {}", dir.display());
            if t.rich {
                println!();
            }
            println!("{}", t.next(&format!("next: {check}"), "Next: ", &check));
            Ok(())
        }
        PluginCommand::Migrate { dir, json } => {
            let dir = pack::resolved(&dir).unwrap_or(dir);
            let done = migrate(&dir)?;
            if json {
                let shown = serde_json::json!({
                    "dir": done.dir,
                    "changed": done.changed,
                    "todo": done.todo,
                });
                println!("{shown}");
                return Ok(());
            }
            let shown = done.dir.display().to_string();
            if done.changed.is_empty() {
                println!(
                    "{}",
                    t.ok(
                        &format!("{shown}: nothing to change"),
                        &shown,
                        "nothing to change"
                    )
                );
            } else {
                let n = done.changed.len();
                let said = format!("{n} change{}", if n == 1 { "" } else { "s" });
                println!("{}", t.ok(&format!("{shown}: {said}"), &shown, &said));
            }
            for c in &done.changed {
                println!("{}", t.detail(&format!("  changed: {c}"), c));
            }
            for todo in &done.todo {
                let line = format!("to do: {todo}");
                println!("{}", t.detail(&format!("  {line}"), &line));
            }
            let check = format!("h7-server plugin check --strict {}", done.dir.display());
            if t.rich {
                println!();
            }
            println!("{}", t.next(&format!("next: {check}"), "Next: ", &check));
            Ok(())
        }
        PluginCommand::Fork { name, dir, home } => {
            let home = crate::boot::resolve_home(home.as_deref());
            let dir = dir.unwrap_or_else(|| PathBuf::from(&name));
            let dir = std::path::absolute(&dir).unwrap_or(dir);
            let done = fork(&home, &name, &dir)?;
            let shown = done.dir.display().to_string();
            let said = format!("{} {}", done.upstream.name, done.upstream.version);
            println!(
                "{}",
                t.ok(
                    &format!("forked {said} into {shown}"),
                    &format!("Forked {said}"),
                    &shown
                )
            );
            let recorded = format!(
                "upstream recorded in {}",
                done.dir.join(FORK_FILE).display()
            );
            println!("{}", t.detail(&format!("  {recorded}"), &recorded));
            Ok(())
        }
        PluginCommand::Types { dir } => {
            let dir = pack::folder(&dir)?;
            let m = h7_plugins_host::manifest::parse_dir(&dir).map_err(|problems| {
                PluginCmdError::Problems {
                    dir: dir.clone(),
                    problems: problems.iter().map(ToString::to_string).collect(),
                }
            })?;
            let api = shipped();
            let written = types::write(&dir, &m, api.as_deref())?;
            let wrote = format!("wrote {}", written.plugin.display());
            println!("{}", t.ok(&wrote, &wrote, ""));
            match &written.api {
                Some(api) => {
                    let copied = format!("copied H7's types to {}", api.display());
                    println!("{}", t.detail(&format!("  {copied}"), &copied));
                }
                None => {
                    let none = "this H7 ships no plugin API types (a build from source); in \
                                a checkout, python devtools/docs/examples.py bundle --out \
                                types/h7.d.luau writes them";
                    println!("{}", t.detail(&format!("  note: {none}"), none));
                }
            }
            for p in &written.problems {
                println!("{}", t.detail(&format!("  {p}"), &p.to_string()));
            }
            Ok(())
        }
        PluginCommand::DryRun { dir, json } => {
            let trace = dry_run::trace(&dir)?;
            if json {
                println!("{}", dry_run::to_json(&trace));
            } else {
                print!("{}", dry_run::render(&trace, &t));
            }
            Ok(())
        }
        PluginCommand::Test { dir, json, filter } => {
            let report =
                crate::plugin_test::run(&dir, filter.as_deref()).map_err(PluginCmdError::Tests)?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&report).unwrap_or_else(|_| "{}".into())
                );
            } else {
                print!("{}", report.render(&t));
            }
            if report.failed > 0 {
                return Err(PluginCmdError::TestsFailed {
                    failed: report.failed,
                    total: report.tests.len(),
                }
                .into());
            }
            Ok(())
        }
    }
}

/// This binary's H7 version.
pub fn this_h7() -> semver::Version {
    // The workspace version is always semver; Cargo refuses anything else.
    semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(semver::Version::new(0, 0, 0))
}
