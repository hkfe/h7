//! What each plugin costs: load and entry times, overruns, errors and its
//! last log lines, kept across reloads.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::time::{Duration, SystemTime};

use h7_lua::{Budgets, Origin, PluginId, Scripts, Setup, StatsBook};

const CODE: &str = r#"
h7.command("fine", "x", function(args, ctx) end)
h7.command("boom", "x", function(args, ctx) error("it broke") end)
h7.command("spin", "x", function(args, ctx) while true do end end)
"#;

fn id() -> PluginId {
    PluginId {
        name: "costly".into(),
        origin: Origin::Home,
    }
}

#[test]
fn a_plugins_costs_are_kept_across_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("costly.luau");
    fs::write(&file, CODE).unwrap();
    let book = StatsBook::new();
    let setup = || Setup {
        dirs: vec![dir.path().to_path_buf()],
        stats: Some(book.clone()),
        budgets: Budgets::scaled(200),
        ..Setup::default()
    };
    let mut scripts = Scripts::load_with(setup());
    let stats = scripts.stats(&id()).unwrap();
    assert!(stats.load.is_some());
    assert!(stats.entries.is_empty());

    for _ in 0..3 {
        assert!(scripts.run_command("fine", "", None));
    }
    assert!(scripts.run_command("boom", "", None));
    assert!(scripts.run_command("spin", "", None));
    scripts.take_output();
    let stats = scripts.stats(&id()).unwrap();
    let calls: u64 = stats.entries.values().map(|t| t.count).sum();
    assert_eq!(calls, 5, "{stats:?}");
    assert_eq!(stats.errors, 1);
    assert_eq!(stats.overruns, 1);
    assert!(
        stats.log.iter().any(|l| l.contains("it broke")),
        "{stats:?}"
    );
    assert!(
        stats.log.iter().any(|l| l.starts_with("overrun:")),
        "{stats:?}"
    );

    // A reload (a new runtime on the same book) keeps them.
    fs::write(&file, format!("{CODE}\n-- changed\n")).unwrap();
    let later = SystemTime::now() + Duration::from_secs(2);
    (fs::File::options().write(true).open(&file).unwrap())
        .set_modified(later)
        .unwrap();
    assert!(scripts.reload_if_changed());
    let again = scripts.stats(&id()).unwrap();
    assert_eq!(again.errors, 1);
    let calls: u64 = again.entries.values().map(|t| t.count).sum();
    assert_eq!(calls, 5);
    let other = Scripts::load_with(setup());
    assert_eq!(other.stats(&id()).unwrap().errors, 1);
}
