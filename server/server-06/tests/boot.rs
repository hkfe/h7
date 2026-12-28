#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server_06::boot::{
    BACKUP_PREFIX, OLD_HOME_MARKERS, back_up_old_home, boot, check_home, is_old_home, registry,
};
use h7_server_06::error::codes;

/// A home as a 0.5 server and the installer leave it.
fn old_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for f in [
        "chats.json",
        "server.lock",
        "config.toml",
        "rules.json",
        "server.log",
    ] {
        std::fs::write(h.join(f), "{}").unwrap();
    }
    std::fs::create_dir_all(h.join("scripts/x")).unwrap();
    for d in ["versions/0.5.0", "bin", "identity/client", ".self-test-ab"] {
        std::fs::create_dir_all(h.join(d)).unwrap();
    }
    for f in ["current", "install.json", "update.lock"] {
        std::fs::write(h.join(f), "x").unwrap();
    }
    home
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn a_05_home_is_backed_up_and_the_installer_entries_stay() {
    let home = old_home();
    let backup = back_up_old_home(home.path(), 42).unwrap();
    assert_eq!(backup, home.path().join(format!("{BACKUP_PREFIX}42")));
    assert_eq!(
        names(&backup),
        [
            "chats.json",
            "config.toml",
            "rules.json",
            "scripts",
            "server.lock",
            "server.log"
        ]
    );
    assert!(backup.join("scripts/x").is_dir());
    assert_eq!(
        names(home.path()),
        [
            ".self-test-ab",
            "backup-0.5-42",
            "bin",
            "current",
            "identity",
            "install.json",
            "update.lock",
            "versions"
        ]
    );
    // Nothing of 0.5 is left: the home is not old any more, and a second
    // check moves nothing.
    assert!(!is_old_home(home.path()).unwrap());
    assert_eq!(check_home(home.path()).unwrap(), None);
}

#[test]
fn a_second_backup_in_the_same_second_gets_its_own_folder() {
    let home = old_home();
    let first = back_up_old_home(home.path(), 7).unwrap();
    std::fs::write(home.path().join(OLD_HOME_MARKERS[0]), "{}").unwrap();
    let second = back_up_old_home(home.path(), 7).unwrap();
    assert_ne!(first, second);
    assert_eq!(names(&second), [OLD_HOME_MARKERS[0]]);
    assert!(first.join(OLD_HOME_MARKERS[0]).is_file());
}

#[test]
fn every_marker_makes_a_home_old_and_a_fresh_one_is_left_alone() {
    for marker in OLD_HOME_MARKERS {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(marker), "{}").unwrap();
        assert!(is_old_home(home.path()).unwrap());
    }
    let fresh = tempfile::tempdir().unwrap();
    std::fs::write(fresh.path().join("config.toml"), "").unwrap();
    assert_eq!(check_home(fresh.path()).unwrap(), None);
    assert_eq!(names(fresh.path()), ["config.toml"]);
}

#[test]
fn the_registry_holds_builtin_schema_and_binary_codes() {
    let reg = registry().unwrap();
    for code in [
        codes::SERVER_USAGE,
        codes::SERVER_START,
        codes::SERVER_OLD_HOME,
        codes::PAIR_INVALID,
        codes::SERVER_UNENCODABLE,
        codes::BUG_REPORT,
    ] {
        assert!(reg.get(code).is_some(), "{code}");
    }
    // Every schema code (h7_services_api::error_specs::SPECS) is there too.
    for spec in h7_services_api::error_specs::SPECS {
        assert!(reg.get(spec.code).is_some(), "{}", spec.code);
    }
}

#[test]
fn boot_makes_the_layout_and_reads_config() {
    let home = tempfile::tempdir().unwrap();
    let booted = boot(home.path(), false).unwrap();
    assert_eq!(booted.home, home.path());
    assert_eq!(booted.log_dir, home.path().join("logs"));
    assert!(booted.log_dir.is_dir());
    assert!(booted.guard.is_none());
    assert!(booted.config.limits().log_files > 0);
}

#[test]
fn a_bad_config_is_the_config_code() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(
        home.path().join("config.toml"),
        "[limits]\nmailbox = \"lots\"\n",
    )
    .unwrap();
    let err = boot(home.path(), false).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/config_invalid");
}

#[test]
fn a_05_home_boots_after_its_backup() {
    let home = old_home();
    let booted = boot(home.path(), false).unwrap();
    assert!(booted.log_dir.is_dir());
    let backups: Vec<String> = names(home.path())
        .into_iter()
        .filter(|n| n.starts_with(BACKUP_PREFIX))
        .collect();
    assert_eq!(backups.len(), 1);
    // The 0.5 config.toml went into the backup: 0.6 read none.
    assert!(!home.path().join("config.toml").exists());
}
