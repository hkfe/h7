//! Every first-party plugin's own tests (`h7-plugins/plugins-source/<name>/tests/*.luau`), run
//! the way a plugin author runs them: `h7 plugin test --yes <folder>`, a throwaway home and the
//! fake backend. H7 ships none of these plugins; they are optional installs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;
use std::process::Command;

#[test]
fn first_party_plugin_tests_pass() {
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../h7-plugins/plugins-source");
    let Ok(entries) = std::fs::read_dir(&sources) else {
        return;
    };
    let mut dirs: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("tests").is_dir())
        .collect();
    dirs.sort();
    for dir in dirs {
        let home = tempfile::tempdir().unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_h7"))
            .args(["plugin", "test", "--yes"])
            .arg(&dir)
            .env("H7_HOME", home.path())
            .env_remove("H7_DISABLE_PLUGINS")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        println!("{}: {}", dir.display(), stdout.lines().last().unwrap_or(""));
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success(),
            "h7 plugin test {}:\n{stdout}\n{stderr}",
            dir.display()
        );
        assert!(stdout.contains(" passed, 0 failed"), "{stdout}");
    }
}
