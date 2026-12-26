#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server_06::boot::{OLD_HOME_MARKERS, boot, check_home, registry};
use h7_server_06::error::codes;

#[test]
fn a_05_home_is_refused() {
    for marker in OLD_HOME_MARKERS {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(home.path().join(marker), "{}").unwrap();
        let err = check_home(home.path()).unwrap_err();
        assert_eq!(h7_errors::Coded::code(&err), "h7/server_old_home");
        let rendered = h7_errors::H7Error::from(err).render();
        assert!(rendered.contains("H7_HOME"), "{rendered}");
    }
    let fresh = tempfile::tempdir().unwrap();
    check_home(fresh.path()).unwrap();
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
fn a_refused_05_home_gets_no_logs_folder() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(OLD_HOME_MARKERS[0]), "{}").unwrap();
    let err = boot(home.path(), false).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_old_home");
    assert!(
        !home.path().join("logs").exists(),
        "boot must not touch a 0.5 home"
    );
}
