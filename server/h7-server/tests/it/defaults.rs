#![allow(clippy::expect_used, clippy::unwrap_used)]

//! The default plugins: which ones a home gets, and which it never gets.

use std::fs;
use std::path::Path;

use h7_plugins_host::packages::lockfile;
use h7_server::defaults::{Embedded, Outcome, install, reset};
use h7_server::plugin_cmd::this_h7;

const FITS_1: &[(&str, &[u8])] = &[
    ("CHANGELOG.md", b"## 1.0.0\n"),
    ("README.md", b"# fits\n"),
    (
        "plugin.toml",
        b"schema = 4\nname = \"fits\"\nversion = \"1.0.0\"\ndescription = \"a default\"\n\
          [services]\nplugins = \"^1.0\"\n[load]\neager = true\n",
    ),
    ("src/init.luau", b"--!strict\nreturn nil\n"),
];

const FITS_2: &[(&str, &[u8])] = &[
    ("CHANGELOG.md", b"## 2.0.0\n"),
    ("README.md", b"# fits\n"),
    (
        "plugin.toml",
        b"schema = 4\nname = \"fits\"\nversion = \"2.0.0\"\ndescription = \"a default\"\n\
          [services]\nplugins = \"^1.0\"\n[load]\neager = true\n",
    ),
    ("src/init.luau", b"--!strict\nreturn 2\n"),
];

/// Asks for a service only H7 0.5 had.
const OLD: &[(&str, &[u8])] = &[
    (
        "plugin.toml",
        b"schema = 3\nname = \"old\"\nversion = \"1.0.0\"\ndescription = \"a default\"\n\
          [services]\nsessions = \"^2.0\"\n",
    ),
    ("src/init.luau", b"--!strict\nreturn nil\n"),
];

fn fits(files: &'static [(&'static str, &'static [u8])]) -> Embedded {
    Embedded {
        name: "fits",
        files,
    }
}

fn lock(home: &Path) -> lockfile::Lock {
    lockfile::read(home).unwrap()
}

#[test]
fn a_default_this_h7_can_start_is_installed_and_recorded_as_a_default() {
    let home = tempfile::tempdir().unwrap();
    let done = install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    assert_eq!(
        done,
        [(
            "fits".to_string(),
            Outcome::Installed {
                version: "1.0.0".into()
            }
        )]
    );
    let dir = home.path().join("plugins").join("fits");
    assert_eq!(
        fs::read(dir.join("src").join("init.luau")).unwrap(),
        b"--!strict\nreturn nil\n"
    );
    let entry = &lock(home.path()).plugins["fits"];
    assert_eq!(entry.source, lockfile::FROM_DEFAULTS);
    assert_eq!(entry.version, "1.0.0");
    // A second start changes nothing.
    let again = install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    assert_eq!(again, [("fits".to_string(), Outcome::Current)]);
}

#[test]
fn a_default_no_longer_shipped_stays_as_the_person_has_it() {
    // A plugin that stops being a default (registry.toml drops `default`)
    // is not embedded in the next H7: its installed copy and lock entry
    // stay, and no start removes or replaces them.
    let home = tempfile::tempdir().unwrap();
    install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    let done = install(home.path(), &[], &this_h7()).unwrap();
    assert!(done.is_empty());
    let dir = home.path().join("plugins").join("fits");
    assert!(dir.join("plugin.toml").exists());
    let entry = &lock(home.path()).plugins["fits"];
    assert_eq!(entry.source, lockfile::FROM_DEFAULTS);
    assert_eq!(entry.version, "1.0.0");
}

#[test]
fn a_default_this_h7_cannot_start_is_held_and_nothing_is_written() {
    let home = tempfile::tempdir().unwrap();
    let old = Embedded {
        name: "old",
        files: OLD,
    };
    let done = install(home.path(), &[old], &this_h7()).unwrap();
    let Outcome::Held { why } = &done[0].1 else {
        panic!("{done:?}");
    };
    assert!(why.iter().any(|w| w.contains("sessions")), "{why:?}");
    assert!(!home.path().join("plugins").join("old").exists());
    assert!(lock(home.path()).plugins.is_empty());
}

#[test]
fn a_newer_default_replaces_the_one_this_h7_installed() {
    let home = tempfile::tempdir().unwrap();
    install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    let done = install(home.path(), &[fits(FITS_2)], &this_h7()).unwrap();
    assert_eq!(
        done[0].1,
        Outcome::Updated {
            from: "1.0.0".into(),
            to: "2.0.0".into()
        }
    );
    let init = home.path().join("plugins/fits/src/init.luau");
    assert_eq!(fs::read(init).unwrap(), b"--!strict\nreturn 2\n");
    assert_eq!(lock(home.path()).plugins["fits"].version, "2.0.0");
}

#[test]
fn a_removed_default_and_a_plugin_of_the_persons_own_are_never_touched() {
    // Removed: lock.json lists it.
    let home = tempfile::tempdir().unwrap();
    let mut removed = lock(home.path());
    removed.removed.push("fits".into());
    lockfile::write(home.path(), &removed).unwrap();
    let done = install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    assert_eq!(done[0].1, Outcome::Theirs);
    assert!(!home.path().join("plugins/fits").exists());

    // Their own folder by that name, not in the lock.
    let home = tempfile::tempdir().unwrap();
    let own = home.path().join("plugins/fits");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("mine.txt"), "mine").unwrap();
    let done = install(home.path(), &[fits(FITS_1)], &this_h7()).unwrap();
    assert_eq!(done[0].1, Outcome::Theirs);
    assert_eq!(fs::read_to_string(own.join("mine.txt")).unwrap(), "mine");
    assert!(!own.join("plugin.toml").exists());
}

#[test]
fn reset_brings_back_a_removed_default_and_forgets_its_removal() {
    let home = tempfile::tempdir().unwrap();
    let mut removed = lock(home.path());
    removed.removed = vec!["fits".into(), "other".into()];
    lockfile::write(home.path(), &removed).unwrap();
    let done = reset(home.path(), &[], &[fits(FITS_1)], &this_h7()).unwrap();
    assert_eq!(
        done[0].1,
        Outcome::Installed {
            version: "1.0.0".into()
        }
    );
    assert!(home.path().join("plugins/fits/plugin.toml").is_file());
    // Only the defaults reset are forgotten.
    assert_eq!(lock(home.path()).removed, ["other"]);
}
