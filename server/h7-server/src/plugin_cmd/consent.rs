//! `h7-server plugin consent`: the install prompt for the plugins
//! `h7 plugin install` and `h7 plugin update` fetch (`tools/h7pkg`), and
//! the consent record it writes (`plugins_v2/consent.rs`). Without a
//! record, a plugin's services that need the user's consent are left out
//! of its grant.
//!
//!     h7-server plugin consent --ask [--yes] <dir>...
//!     h7-server plugin consent --record <name>...
//!     h7-server plugin consent --check <name>...
//!     h7-server plugin consent [--yes] <name>...
//!
//! `--ask` shows the prompt for plugin folders about to be installed (the
//! handler's downloads, before anything is written) and asks y/N: exit 0
//! to go on, 1 to install nothing. It asks nothing, and exits 0, when the
//! user already agreed to all they declare. `--record` then records the
//! yes for the plugins installed. With neither, it asks about installed
//! plugins and records the yes: how a user grants what an earlier
//! install left out. `--yes` answers yes without asking (scripts).
//! `--check` asks nothing: it says what installed plugins run without,
//! and how to allow it, for an install made with no terminal to ask in.
//!
//! These plugins did not come through the signed index, so they run as
//! unverified and the prompt says so.

use std::ffi::OsString;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use h7_manifest::Manifest;
use h7_protocol::transport;

use crate::pkg::prompt::{self, Kind, Plan};
use crate::plugins_v2::consent;

const USAGE: &str = "usage: h7-server plugin consent --ask [--yes] <dir>...\n       \
                     h7-server plugin consent --record <name>...\n       \
                     h7-server plugin consent --check <name>...\n       \
                     h7-server plugin consent [--yes] <name>...";

/// What the prompt's head says of a plugin with no registry tier.
const LOCAL: &str = "unverified: not from the registry";
const FETCHED: &str = "unverified: its signature is not checked";

enum Mode {
    /// About folders to install.
    Ask,
    /// Record, asking nothing.
    Record,
    /// Say what is left out, asking nothing.
    Check,
    /// About installed plugins, then record.
    Installed,
}

pub(crate) fn consent(args: &[OsString]) -> ExitCode {
    let mut mode = Mode::Installed;
    let mut yes = false;
    let mut names = Vec::new();
    for arg in args {
        match arg.to_str() {
            Some("--ask") if matches!(mode, Mode::Installed) => mode = Mode::Ask,
            Some("--record") if matches!(mode, Mode::Installed) => mode = Mode::Record,
            Some("--check") if matches!(mode, Mode::Installed) => mode = Mode::Check,
            Some("--yes" | "-y") => yes = true,
            Some(a) if a.starts_with('-') => return usage(),
            _ => names.push(PathBuf::from(arg)),
        }
    }
    if names.is_empty() || (yes && matches!(mode, Mode::Record | Mode::Check)) {
        return usage();
    }
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    let installed = |names: &[PathBuf]| -> Result<Vec<PathBuf>, String> {
        (names.iter())
            .map(|n| {
                let name = n.to_string_lossy();
                if !h7_manifest::valid_name(&name) {
                    return Err(format!("{name} is not a plugin name"));
                }
                Ok(crate::seed::plugins_dir(&home).join(&*name))
            })
            .collect()
    };
    let dirs = match mode {
        Mode::Ask => Ok(names),
        Mode::Record | Mode::Check | Mode::Installed => installed(&names),
    };
    let dirs = match dirs {
        Ok(dirs) => dirs,
        Err(e) => {
            eprintln!("h7-server: {e}");
            return ExitCode::from(2);
        }
    };
    let outcome = match mode {
        Mode::Record => record(&home, &dirs),
        Mode::Check => check(&home, &dirs),
        Mode::Ask => ask_terminal(&home, &dirs, false, yes).map(|_| Vec::new()),
        Mode::Installed => ask_terminal(&home, &dirs, true, yes).and_then(|_| record(&home, &dirs)),
    };
    match outcome {
        Ok(lines) => {
            for line in lines {
                println!("{line}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("h7-server: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

/// Shows [`ask`]'s prompt, if any, and reads the answer from the
/// terminal. Ok: go on.
fn ask_terminal(home: &Path, dirs: &[PathBuf], installed: bool, yes: bool) -> Result<(), String> {
    let Some(text) = ask(home, dirs, installed)? else {
        return Ok(());
    };
    let mut out = io::stdout().lock();
    let _ = write!(out, "{text}");
    let nothing = if installed {
        "nothing was recorded"
    } else {
        "nothing was installed"
    };
    if yes {
        let _ = writeln!(out, "Allowed (--yes).");
        return Ok(());
    }
    if !io::stdin().is_terminal() {
        return Err(format!(
            "{nothing}: answer this in a terminal, or pass --yes to allow it"
        ));
    }
    let _ = write!(out, "Allow? [y/N] ");
    let _ = out.flush();
    let mut answer = String::new();
    io::stdin()
        .lock()
        .read_line(&mut answer)
        .map_err(|e| format!("cannot read the answer: {e}"))?;
    match answer.trim().to_ascii_lowercase().as_str() {
        "y" | "yes" => Ok(()),
        _ => Err(format!("{nothing}: you did not allow it")),
    }
}

/// The prompt for plugin folders `dirs`, as text, or None when the user
/// already agreed to everything they declare that needs consent (by
/// name, whatever version that was for). `installed`: the folders are
/// the installed plugins, so nothing shows as an update, and a manifest
/// H7 refuses is an error. A folder that is not a schema 3 plugin asks
/// nothing: v1 plugins have no consent.
pub(super) fn ask(
    home: &Path,
    dirs: &[PathBuf],
    installed: bool,
) -> Result<Option<String>, String> {
    let record = consent::read(home);
    struct Asking {
        manifest: Manifest,
        grants: prompt::Grants,
        old: Option<(Manifest, prompt::Grants)>,
    }
    let mut asking = Vec::new();
    for dir in dirs {
        // A download H7 refuses asks nothing: it never loads.
        let read = match installed {
            true => v2_manifest(dir)?,
            false => v2_manifest(dir).ok().flatten(),
        };
        let Some(manifest) = read else {
            continue;
        };
        let agreed = record.plugins.get(&manifest.name);
        let new = (consent::items(&manifest).into_iter())
            .any(|item| !agreed.is_some_and(|a| a.items.contains(&item)));
        if !new {
            continue;
        }
        let old = match installed {
            true => None,
            false => v2_manifest(&crate::seed::plugins_dir(home).join(&manifest.name))
                .ok()
                .flatten(),
        };
        asking.push(Asking {
            grants: consent::prompt_grants(&manifest),
            old: old.map(|m| {
                let g = consent::prompt_grants(&m);
                (m, g)
            }),
            manifest,
        });
    }
    if asking.is_empty() {
        return Ok(None);
    }
    let plans: Vec<Plan> = (asking.iter())
        .map(|a| Plan {
            name: &a.manifest.name,
            version: &a.manifest.version,
            tier: None,
            grants: &a.grants,
            explicit: true,
            from: a.old.as_ref().map(|(m, g)| (&m.version, Some(g))),
        })
        .collect();
    let kind = match plans.first().is_some_and(|p| p.from.is_some()) {
        true => Kind::Update,
        false => Kind::Install,
    };
    let text = prompt::prompt(kind, &plans).text(false);
    // The last line is the TUI card's keys; this asks y/N instead.
    let mut out: String = (text.lines())
        .filter(|l| !l.trim_start().starts_with("[enter]"))
        .map(|l| format!("{}\n", l.replace(LOCAL, FETCHED)))
        .collect();
    for a in &asking {
        for why in consent::refused(&a.manifest, h7_api::registry::Tier::Unverified) {
            out.push_str(&format!(
                "  {} is left out whatever you answer: {why}\n",
                a.manifest.name
            ));
        }
    }
    Ok(Some(out))
}

/// Records that the user agreed to all that the installed plugins in
/// `dirs` declare. The lines say what was recorded.
pub(super) fn record(home: &Path, dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    for dir in dirs {
        let Some(manifest) = v2_manifest(dir)? else {
            continue;
        };
        if consent::items(&manifest).is_empty() {
            continue;
        }
        consent::record(home, &manifest, |_| true)
            .map_err(|e| format!("cannot write {}: {e}", consent::FILE))?;
        lines.push(format!(
            "recorded your consent for {} {}",
            manifest.name, manifest.version
        ));
    }
    Ok(lines)
}

/// For installed plugins `dirs`, as the server grants them: a line for
/// each that runs without items that need the user's consent, saying how
/// to allow them, and a line for each item its tier may never have.
pub(super) fn check(home: &Path, dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let record = consent::read(home);
    let lock = crate::seed::read_lock(home).unwrap_or_default();
    let mut lines = Vec::new();
    for dir in dirs {
        let Some(manifest) = v2_manifest(dir)? else {
            continue;
        };
        let name = manifest.name.as_str();
        let shipped = crate::seed::default_intact(home, name);
        let tier = crate::plugins_v2::tier_of(&lock, name, shipped);
        let version = manifest.version.to_string();
        let (_, left_out) = consent::grant(&manifest, tier, |item| {
            shipped || record.agreed(name, &version, item)
        })
        .map_err(|e| format!("{name}: [services] {e}"))?;
        // A refused path token reads `item: why`; it cannot be allowed.
        let (never, unasked): (Vec<String>, Vec<String>) =
            left_out.into_iter().partition(|i| i.contains(": "));
        if !unasked.is_empty() {
            lines.push(format!(
                "note: {name} runs without {} until you allow it: run `h7 plugin consent {name}` in a terminal",
                unasked.join(", ")
            ));
        }
        for why in never {
            lines.push(format!("note: {name} runs without {why}"));
        }
    }
    Ok(lines)
}

/// The schema 3 manifest in `dir`; None for a folder with no
/// `plugin.toml` or an older one. A manifest H7 refuses is an error.
fn v2_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    if !dir.join("plugin.toml").is_file() {
        return Ok(None);
    }
    match h7_manifest::parse_dir(dir) {
        Ok(m) if m.schema >= 3 => Ok(Some(m)),
        Ok(_) => Ok(None),
        Err(problems) => Err(format!(
            "{}: {}",
            dir.display(),
            (problems.iter())
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        )),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use h7_api::registry::Tier;

    use super::*;

    /// A schema 3 plugin `name` at `version` in `dir`, with `services`.
    fn folder(dir: &Path, name: &str, version: &str, services: &str) -> PathBuf {
        let dir = dir.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("plugin.toml"),
            format!(
                "schema = 3\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"d\"\n\
                 [services]\nui = \"^2.0\"\n{services}"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/init.luau"), "").unwrap();
        dir
    }

    const SESSIONS: &str =
        "sessions = { version = \"^2.0\", scopes = [\"drive\"], why = \"to steer\" }\n";

    /// The grant the server would make for installed plugin `name` from
    /// the record, as an unverified plugin.
    fn grant(home: &Path, name: &str) -> (h7_api::Grant, Vec<String>) {
        let dir = crate::seed::plugins_dir(home).join(name);
        let manifest = h7_manifest::parse_dir(&dir).unwrap();
        let record = consent::read(home);
        let version = manifest.version.to_string();
        consent::grant(&manifest, Tier::Unverified, |item| {
            record.agreed(name, &version, item)
        })
        .unwrap()
    }

    #[test]
    fn a_download_is_asked_about_then_its_yes_is_recorded_and_granted() {
        let home = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let fetched = folder(downloads.path(), "probe", "0.5.0", SESSIONS);
        let text = ask(home.path(), &[fetched], false).unwrap().unwrap();
        assert!(
            text.starts_with("  Install probe 0.5.0 (unverified: its signature is not checked)?\n"),
            "{text}"
        );
        assert!(
            text.contains("Sessions") && text.contains("why: \"to steer\""),
            "{text}"
        );
        assert!(!text.contains("[enter]"), "{text}");

        // Installed without a record, Sessions is left out of its grant.
        let installed = folder(
            &crate::seed::plugins_dir(home.path()),
            "probe",
            "0.5.0",
            SESSIONS,
        );
        let (made, left_out) = grant(home.path(), "probe");
        assert!(!made.declares("Sessions"));
        assert_eq!(left_out, ["sessions", "sessions:drive"]);

        let lines = record(home.path(), &[installed.clone()]).unwrap();
        assert_eq!(lines, ["recorded your consent for probe 0.5.0"]);
        let (made, left_out) = grant(home.path(), "probe");
        assert!(made.has("Sessions", "drive"), "{left_out:?}");
        assert!(left_out.is_empty(), "{left_out:?}");
        // Asked again, there is nothing left to ask.
        assert_eq!(ask(home.path(), &[installed], true).unwrap(), None);
    }

    #[test]
    fn an_update_asks_only_when_it_adds_something_and_keeps_the_grant() {
        let home = tempfile::tempdir().unwrap();
        let scripts = crate::seed::plugins_dir(home.path());
        let installed = folder(&scripts, "probe", "0.5.0", SESSIONS);
        record(home.path(), &[installed]).unwrap();

        // The same services at a new version: nothing to ask, and the
        // record moves to it once it is installed.
        let downloads = tempfile::tempdir().unwrap();
        let same = folder(downloads.path(), "probe", "0.6.0", SESSIONS);
        assert_eq!(ask(home.path(), &[same], false).unwrap(), None);
        let installed = folder(&scripts, "probe", "0.6.0", SESSIONS);
        record(home.path(), &[installed]).unwrap();
        assert!(grant(home.path(), "probe").0.has("Sessions", "drive"));

        // A new service: asked, as an update that adds it.
        let more = format!("{SESSIONS}notify = \"^2.0\"\n");
        let added = folder(&downloads.path().join("next"), "probe", "0.7.0", &more);
        let text = ask(home.path(), &[added], false).unwrap().unwrap();
        assert!(text.starts_with("  Update probe 0.6.0 → 0.7.0"), "{text}");
        assert!(text.contains("+ Notify"), "{text}");
    }

    #[test]
    fn check_says_what_an_installed_plugin_runs_without() {
        let home = tempfile::tempdir().unwrap();
        let scripts = crate::seed::plugins_dir(home.path());
        let probe = folder(&scripts, "probe", "0.5.0", SESSIONS);
        let plain = folder(&scripts, "plain", "1.0.0", "input = \"^2.0\"\n");
        let dirs = [probe.clone(), plain];
        assert_eq!(
            check(home.path(), &dirs).unwrap(),
            [
                "note: probe runs without sessions, sessions:drive until you allow it: \
              run `h7 plugin consent probe` in a terminal"
            ]
        );
        record(home.path(), &[probe]).unwrap();
        assert!(check(home.path(), &dirs).unwrap().is_empty());
    }

    #[test]
    fn basic_services_old_plugins_and_refused_downloads_ask_nothing() {
        let home = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let basic = folder(downloads.path(), "plain", "1.0.0", "input = \"^2.0\"\n");
        let old = downloads.path().join("old");
        fs::create_dir_all(&old).unwrap();
        fs::write(
            old.join("plugin.toml"),
            "name = \"old\"\nversion = \"0.1.0\"\ndescription = \"x\"\n",
        )
        .unwrap();
        let refused = folder(downloads.path(), "bad", "1.0.0", "nope = \"^2.0\"\n");
        let dirs = [basic.clone(), old, refused.clone()];
        assert_eq!(ask(home.path(), &dirs, false).unwrap(), None);
        // Nothing to record for a plugin that needs no consent.
        assert!(record(home.path(), &[basic]).unwrap().is_empty());
        assert!(consent::read(home.path()).plugins.is_empty());
        // About an installed plugin, a manifest H7 refuses is said.
        assert!(
            ask(home.path(), &[refused], true)
                .unwrap_err()
                .contains("bad")
        );
    }

    #[test]
    fn a_home_token_an_unverified_plugin_may_not_use_is_said() {
        let home = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let notes = folder(
            downloads.path(),
            "notes",
            "1.0.0",
            "fs = { version = \"^2.0\", read = [\"$home/notes\"] }\n",
        );
        let text = ask(home.path(), &[notes], false).unwrap().unwrap();
        assert!(
            text.contains("notes is left out whatever you answer: fs(read=$home/notes)"),
            "{text}"
        );
    }
}
