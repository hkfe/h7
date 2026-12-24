//! `h7-server plugin new`, `check`, `dev`, `play`, `pack` and `publish`
//! (`h7 plugin new`, `h7 plugin check` and so on; spec §13.3 and §15.8).
//! `new` and `check` need neither Python nor a running server.
//!
//!     h7-server plugin new <name> [--with ui,tools,storage] [--dir PATH]
//!     h7-server plugin check [--fix] [--no-fetch] [dir...]
//!     h7-server plugin dev <dir> [--once | --off]
//!     h7-server plugin play [dir] [--scenario <name>] [--in <dir>] [--json] | --list
//!     h7-server plugin pack [dir] [--out <dir>] [--json]
//!     h7-server plugin publish [dir] (--repo <checkout> | --dry-run [--out <dir>])
//!
//! `h7-server plugin consent` is the install prompt for what the install
//! handler fetches (`plugin_cmd/consent.rs`). `h7-server plugin install`
//! and `update` install from the signed index (`pkg/commands.rs`).
//!
//! `h7-server plugin-check [dir...]` is the same check without options,
//! for the install handler (`tools/h7pkg`). `dev` and `play` live in
//! `plugin_cmd/dev.rs`, `pack` and `publish` in `plugin_cmd/pack.rs`.

mod check;
mod consent;
mod dev;
mod new;
mod pack;

#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use h7_protocol::transport;

pub(crate) use consent::consent;
pub(crate) use dev::{dev, dev_in, play};
pub(crate) use pack::{pack, publish};

pub(crate) const USAGE: &str = "usage: h7-server plugin new <name> [--with ui,tools,storage] [--dir PATH]\n       \
                                h7-server plugin check [--fix] [--no-fetch] [dir...]\n       \
                                h7-server plugin dev <dir> [--once | --off]\n       \
                                h7-server plugin play [dir] [--scenario <name>] [--in <dir>] [--json] | --list\n       \
                                h7-server plugin pack [dir] [--out <dir>] [--json]\n       \
                                h7-server plugin publish [dir] (--repo <checkout of hkfe/h7> | --dry-run [--out <dir>])\n       \
                                h7-server plugin consent [--ask | --record] [--yes] <name or dir>...\n       \
                                h7-server plugin install <name>... [--yes] [--registry PATH|URL]\n       \
                                h7-server plugin update [name...] [--yes] [--registry PATH|URL]";

/// Runs `plugin <verb> ...` for `new` and `check`; `None` for any other
/// verb, which `main` handles.
pub(crate) fn command(args: &[OsString]) -> Option<ExitCode> {
    let (verb, rest) = args.split_first()?;
    if verb == "new" {
        Some(new_command(rest))
    } else if verb == "check" {
        Some(check_command(rest, true))
    } else {
        None
    }
}

/// `h7-server plugin-check [dir...]`: no options.
pub(crate) fn legacy_check(args: &[OsString]) -> ExitCode {
    check_command(args, false)
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn new_command(args: &[OsString]) -> ExitCode {
    let mut name = None;
    let mut features = new::Features::default();
    let mut parent = PathBuf::from(".");
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--with") => match args.next().and_then(|v| v.to_str()) {
                Some(list) => match new::Features::parse(list) {
                    Ok(f) => {
                        features.ui |= f.ui;
                        features.tools |= f.tools;
                        features.storage |= f.storage;
                    }
                    Err(e) => {
                        eprintln!("h7 plugin new: {e}");
                        return ExitCode::from(2);
                    }
                },
                None => return usage(),
            },
            Some("--dir") => match args.next() {
                Some(dir) => parent = PathBuf::from(dir),
                None => return usage(),
            },
            Some(word) if !word.starts_with('-') && name.is_none() => name = Some(word.to_string()),
            _ => return usage(),
        }
    }
    let Some(name) = name else {
        return usage();
    };
    // The editor settings name the home; making a plugin does not create it.
    let home = transport::resolve_home();
    let home = std::path::absolute(&home).unwrap_or(home);
    match new::create(&name, &parent, features, &home) {
        Ok(dir) => {
            println!("created {}", dir.display());
            println!(
                "next: `h7 plugin check {0}` and `h7 plugin test {0}`",
                dir.display()
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7 plugin new: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Each folder's problems, one line each, and `ok <dir>` for a clean
/// one; exit 1 on an error.
fn check_command(args: &[OsString], options: bool) -> ExitCode {
    let mut fix = false;
    let mut fetch = true;
    let mut dirs: Vec<PathBuf> = Vec::new();
    for arg in args {
        if options && arg == "--fix" {
            fix = true;
        } else if options && arg == "--no-fetch" {
            fetch = false;
        } else if arg.to_string_lossy().starts_with('-') {
            return usage();
        } else {
            dirs.push(arg.into());
        }
    }
    if dirs.is_empty() {
        dirs.push(".".into());
    }
    // A check reads the home's types and tools. It installs the pinned
    // Luau tools and H7's configs into `<home>/tools` on first use (not
    // with `--no-fetch`), and writes the plugin's generated types,
    // `<home>/types/plugins/<name>/`, and H7's own bundle,
    // `<home>/types/h7.d.luau`, when luau-lsp is installed and the bundle
    // is missing.
    let home = transport::resolve_home();
    let home = std::path::absolute(&home).unwrap_or(home);
    let tools: Box<dyn check::Toolbox> = match fetch {
        true => Box::new(check::Fetching::new(&home)),
        false => Box::new(check::Installed { home: home.clone() }),
    };
    let mut failed = false;
    for dir in dirs {
        // `.` is named by the folder it is, as the manifest names it.
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        let checked = check::check(&dir, &home, &*tools, fix);
        print_checked(&dir, &checked);
        failed |= checked.failed();
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn print_checked(dir: &Path, checked: &check::Checked) {
    let shown = dir.display();
    for problem in &checked.problems {
        println!("{shown}: {problem}");
    }
    if checked.problems.is_empty() {
        println!("ok {shown}");
    }
}
