#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server::boot::{
    BACKUP_PREFIX, HOME_MARKER, NEW_HOME_ENTRIES, OLD_HOME_MARKERS, back_up_old_home, boot,
    check_home, is_new_home, is_old_home, registry,
};
use h7_server::error::codes;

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
    assert_eq!(names(fresh.path()), ["config.toml", HOME_MARKER]);
}

/// A 0.6 home that a 0.5 server then ran in: the 0.6 files, and the 0.5
/// files written beside them.
fn downgraded_home(marked: bool) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    for d in [
        "store/logs",
        "imports",
        "logs",
        "threads",
        "plugins/x",
        "identity/client",
        "versions/0.6.0",
        "scripts/x",
        "plugin-data/x",
    ] {
        std::fs::create_dir_all(h.join(d)).unwrap();
    }
    for f in [
        "config.toml",
        "secrets.toml",
        "node.toml",
        "clients.toml",
        "workspaces.toml",
        "plugins/x/settings.toml",
        "threads/rules.json",
        "imports/0.5-backup-0.5-1.json",
        "chats.json",
        "server.lock",
        "threads.json",
        "rules.json",
        "transcript-ab12.json",
        "server.log",
    ] {
        std::fs::write(h.join(f), "{}").unwrap();
    }
    if marked {
        std::fs::write(h.join(HOME_MARKER), "").unwrap();
    }
    home
}

#[test]
fn a_06_home_moves_only_the_05_files_whether_marked_or_not() {
    for marked in [true, false] {
        let home = downgraded_home(marked);
        assert!(is_new_home(home.path()).unwrap());
        let backup = check_home(home.path()).unwrap().expect("a backup");
        assert_eq!(
            names(&backup),
            [
                "chats.json",
                "plugin-data",
                "rules.json",
                "scripts",
                "server.lock",
                "server.log",
                "threads.json",
                "transcript-ab12.json"
            ],
            "marked: {marked}"
        );
        let backup_name = backup.file_name().unwrap().to_string_lossy().into_owned();
        let mut kept = vec![
            backup_name.as_str(),
            "clients.toml",
            "config.toml",
            HOME_MARKER,
            "identity",
            "imports",
            "logs",
            "node.toml",
            "plugins",
            "secrets.toml",
            "store",
            "threads",
            "versions",
            "workspaces.toml",
        ];
        kept.sort();
        assert_eq!(names(home.path()), kept, "marked: {marked}");
        assert!(home.path().join("plugins/x/settings.toml").is_file());
        assert!(home.path().join("threads/rules.json").is_file());
        assert!(home.path().join("imports/0.5-backup-0.5-1.json").is_file());
        // Done: the next start moves nothing.
        assert_eq!(check_home(home.path()).unwrap(), None);
    }
}

#[test]
fn every_06_entry_makes_a_home_new() {
    for entry in NEW_HOME_ENTRIES {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(entry), "").unwrap();
        assert!(is_new_home(home.path()).unwrap(), "{entry}");
    }
    let installer_only = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(installer_only.path().join("identity")).unwrap();
    assert!(!is_new_home(installer_only.path()).unwrap());
}

#[test]
fn a_05_home_becomes_a_06_home_at_its_first_start() {
    let home = old_home();
    let backup = check_home(home.path()).unwrap().expect("a backup");
    assert!(!backup.join(HOME_MARKER).exists());
    assert!(home.path().join(HOME_MARKER).is_file());
    // 0.5 runs again and writes its files: only those move this time.
    std::fs::write(home.path().join("chats.json"), "{}").unwrap();
    std::fs::write(home.path().join("config.toml"), "").unwrap();
    std::fs::create_dir_all(home.path().join("logs")).unwrap();
    let second = check_home(home.path()).unwrap().expect("a second backup");
    assert_eq!(names(&second), ["chats.json"]);
    assert!(home.path().join("config.toml").is_file());
    assert!(home.path().join("logs").is_dir());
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
    // Every code the services declare is there too.
    for e in h7_services_api::registry::ERRORS {
        assert!(reg.by_text(e.code).is_some(), "{}", e.code);
    }
    assert_eq!(reg.len(), h7_errors::BUILTIN.len());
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
