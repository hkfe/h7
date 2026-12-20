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
h7.command("leak", "x", function(args, ctx) h7.fail("bad_login", { message = "password=hunter2" }) end)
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
    assert_eq!(stats.entries["call"].count, 5, "{stats:?}");
    assert_eq!(stats.entries.len(), 1, "{stats:?}");
    assert_eq!(stats.errors, 1);
    assert_eq!(stats.overruns, 1);
    // What an error says is never kept, only where it was.
    assert!(
        stats.log.contains(&"error: costly.luau".to_string()),
        "{stats:?}"
    );
    assert!(
        !stats.log.iter().any(|l| l.contains("it broke")),
        "{stats:?}"
    );
    assert!(
        stats.log.iter().any(|l| l.starts_with("overrun:")),
        "{stats:?}"
    );
    assert!(scripts.run_command("leak", "", None));
    scripts.take_output();
    let stats = scripts.stats(&id()).unwrap();
    assert_eq!(
        stats.log.back().unwrap(),
        "error: costly.luau (costly/bad_login)"
    );
    assert!(
        !stats.log.iter().any(|l| l.contains("hunter2")),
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
    assert_eq!(again.errors, 2);
    assert_eq!(again.entries["call"].count, 6);
    let other = Scripts::load_with(setup());
    assert_eq!(other.stats(&id()).unwrap().errors, 2);
}

/// A plugin's load time is its own: one it requires is counted for that
/// one. One that fails to load counts an error.
#[test]
fn each_plugin_gets_its_own_load() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.luau"), "h7.require('b')").unwrap();
    fs::write(dir.path().join("b.luau"), "return {}").unwrap();
    fs::write(dir.path().join("c.luau"), "error('no')").unwrap();
    let scripts = Scripts::load_with(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    let of = |name: &str| {
        scripts
            .stats(&PluginId {
                name: name.into(),
                origin: Origin::Home,
            })
            .unwrap()
    };
    assert!(of("a").load.is_some());
    assert!(of("b").load.is_some());
    assert_eq!(of("c").errors, 1);
    assert_eq!(of("c").log.back().unwrap(), "error: c.luau did not load");
}
