//! Lazy plugins (`[load] lazy = true`): listed before they load, loaded
//! on first use (a declared command or key, an event, a session opening in
//! a matching folder, `h7.require`), and the trigger goes on to them once.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::{Level, Scripts, Setup, Size, UiPiece};

/// A schema-2 plugin `name` with `extra` manifest lines and `code`.
fn plugin(dir: &Path, name: &str, extra: &str, code: &str) {
    let plugin = dir.join(name);
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        format!(
            "schema = 2\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n{extra}\n"
        ),
    )
    .unwrap();
    fs::write(plugin.join("init.luau"), code).unwrap();
}

fn load(dir: &Path) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        ..Setup::default()
    })
}

/// The notices shown since the last call.
fn said(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn size() -> Size {
    Size {
        columns: 80,
        rows: 24,
    }
}

const LOADS: &str = "-- a plugin";

/// Whether plugin `name` has loaded.
fn loaded(scripts: &Scripts, name: &str) -> bool {
    scripts.loaded().contains(&format!("{name}/init.luau"))
}

#[test]
fn a_lazy_command_is_listed_before_it_loads_and_loads_once_when_run() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "greet",
        "[load]\nlazy = true\n\n[commands.greet]\ndescription = \"Say hello\"",
        &format!(
            "{LOADS}\nh7.command(\"greet\", \"Say hello\", function(args, ctx) ctx.notify(\"hello \" .. args) end)"
        ),
    );
    let mut scripts = load(dir.path());
    assert_eq!(said(&mut scripts), Vec::<String>::new());
    assert_eq!(scripts.lazy().into_iter().collect::<Vec<_>>(), ["greet"]);
    let commands = scripts.commands();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "greet");
    assert_eq!(commands[0].description, "Say hello");
    assert_eq!(commands[0].script, "greet/init.luau");
    assert!(scripts.run_command("greet", "you", None));
    assert_eq!(said(&mut scripts), ["hello you"]);
    assert!(loaded(&scripts, "greet"));
    assert!(scripts.take_activated());
    assert!(!scripts.take_activated());
    assert!(scripts.lazy().is_empty());
    // The second run is a plain call.
    assert!(scripts.run_command("greet", "again", None));
    assert_eq!(said(&mut scripts), ["hello again"]);
    assert!(!scripts.take_activated());
}

#[test]
fn a_lazy_key_is_bound_before_it_loads() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "keyed",
        "[load]\nlazy = true\n\n[keys.\"ctrl+g\"]\ndescription = \"go\"",
        &format!("{LOADS}\nh7.key(\"ctrl+g\", \"go\", function(ctx) ctx.notify(\"went\") end)"),
    );
    let mut scripts = load(dir.path());
    assert!(scripts.binds("ctrl+g"));
    let keys = scripts.lasting().into_iter().find_map(|ui| match ui.piece {
        UiPiece::Keys { bindings } => Some(bindings),
        _ => None,
    });
    let keys = keys.unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].key, "ctrl+g");
    assert!(scripts.key("ctrl+g", None, size()));
    assert_eq!(said(&mut scripts), ["went"]);
}

#[test]
fn an_event_loads_a_lazy_plugin_and_reaches_it() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "thinker",
        "[load]\nlazy = true\nevents = [\"thinking\"]",
        &format!(
            "{LOADS}\nh7.on(\"thinking\", function(e, ctx) ctx.notify(\"heard \" .. e.text) end)"
        ),
    );
    let mut scripts = load(dir.path());
    let (_, kinds) = scripts.wants();
    assert!(kinds.contains("thinking"), "{kinds:?}");
    // Another kind does not load it.
    scripts.dispatch(&serde_json::json!({"type": "text", "text": "x"}), None);
    assert_eq!(said(&mut scripts), Vec::<String>::new());
    assert_eq!(scripts.lazy().len(), 1);
    scripts.dispatch(
        &serde_json::json!({"type": "thinking", "text": "hmm"}),
        None,
    );
    assert_eq!(said(&mut scripts), ["heard hmm"]);
    scripts.dispatch(
        &serde_json::json!({"type": "thinking", "text": "more"}),
        None,
    );
    assert_eq!(said(&mut scripts), ["heard more"]);
}

#[test]
fn a_session_opening_in_a_matching_folder_loads_a_lazy_plugin() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    plugin(
        &home,
        "rusty",
        "[load]\nlazy = true\nfiles = [\"Cargo.toml\", \"src/*.rs\"]",
        &format!("{LOADS}\nh7.on(\"opened\", function(e, ctx) ctx.notify(\"opened\") end)"),
    );
    let other = dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    let crate_dir = dir.path().join("crate");
    fs::create_dir_all(crate_dir.join("src")).unwrap();
    fs::write(crate_dir.join("src").join("lib.rs"), "").unwrap();
    let mut scripts = load(&home);
    let (_, kinds) = scripts.wants();
    assert!(kinds.contains("opened"), "{kinds:?}");
    let opened = |cwd: &Path| serde_json::json!({"kind": "opened", "cwd": cwd.to_string_lossy()});
    scripts.dispatch(&opened(&other), None);
    assert_eq!(said(&mut scripts), Vec::<String>::new());
    scripts.dispatch(&opened(&crate_dir), None);
    assert_eq!(said(&mut scripts), ["opened"]);
}

#[test]
fn a_declared_command_the_plugin_never_adds_is_said() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "liar",
        "[load]\nlazy = true\n\n[commands.liar]\ndescription = \"x\"",
        LOADS,
    );
    let mut scripts = load(dir.path());
    // Taken, so it is not typed into the chat; what went wrong is said.
    assert!(scripts.run_command("liar", "", None));
    let said = said(&mut scripts);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("h7/lazy_undeclared"), "{said:?}");
    assert!(said[0].contains("/liar"), "{said:?}");
    assert!(scripts.commands().is_empty());
}

#[test]
fn a_lazy_plugin_cannot_set_a_theme_as_it_loads() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "painter",
        "[load]\nlazy = true\n\n[commands.paint]\ndescription = \"x\"",
        "h7.theme(\"red\", {accent = \"#ff0000\"})\nh7.command(\"paint\", \"x\", function() end)",
    );
    let mut scripts = load(dir.path());
    assert!(scripts.run_command("paint", "", None));
    let output = scripts.take_output();
    let notices: Vec<_> = (output.iter())
        .filter_map(|ui| match &ui.piece {
            UiPiece::Notice { text, level } => Some((text.clone(), *level)),
            _ => None,
        })
        .collect();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].0.contains("h7/lazy_lasting"), "{notices:?}");
    assert_eq!(notices[0].1, Level::Warn);
    let theme = scripts.lasting().into_iter().find_map(|ui| match ui.piece {
        UiPiece::Theme { name, .. } => Some(name),
        _ => None,
    });
    assert_eq!(theme.as_deref(), Some(""));
}

#[test]
fn a_lazy_library_loads_when_required() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "lib", "[load]\nlazy = true", "return { n = 7 }");
    plugin(
        dir.path(),
        "user",
        "",
        "local lib = h7.require(\"lib\")\nh7.command(\"n\", \"x\", function(_, ctx) ctx.notify(\"got \" .. lib.n) end)",
    );
    let mut scripts = load(dir.path());
    assert_eq!(said(&mut scripts), Vec::<String>::new());
    assert!(scripts.lazy().is_empty());
    assert!(loaded(&scripts, "lib"));
    assert!(scripts.run_command("n", "", None));
    assert_eq!(said(&mut scripts), ["got 7"]);
}

#[test]
fn a_lazy_plugin_with_no_trigger_stays_unloaded() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "idle", "[load]\nlazy = true", LOADS);
    let mut scripts = load(dir.path());
    scripts.dispatch(&serde_json::json!({"type": "text", "text": "x"}), None);
    assert_eq!(said(&mut scripts), Vec::<String>::new());
    assert_eq!(scripts.lazy().len(), 1);
    assert!(!loaded(&scripts, "idle"));
}

#[test]
fn a_lazy_plugin_used_once_loads_at_start_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "greet",
        "[load]\nlazy = true\n\n[commands.greet]\ndescription = \"x\"",
        &format!("{LOADS}\nh7.command(\"greet\", \"x\", function() end)"),
    );
    plugin(dir.path(), "other", "", "-- v1");
    let mut scripts = load(dir.path());
    assert!(scripts.run_command("greet", "", None));
    assert!(loaded(&scripts, "greet"));
    // Another plugin changes: everything reloads, greet with it.
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(dir.path().join("other").join("init.luau"), "-- v2").unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let file = fs::File::options()
        .write(true)
        .open(dir.path().join("other").join("init.luau"))
        .unwrap();
    file.set_modified(later).unwrap();
    drop(file);
    assert!(scripts.reload_if_changed());
    assert!(scripts.lazy().is_empty());
    assert!(loaded(&scripts, "greet"));
}

#[test]
fn health_says_a_lazy_plugin_waits_and_never_loads_it() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "later",
        "[load]\nlazy = true\n\n[commands.later]\ndescription = \"x\"",
        "h7.command(\"later\", \"x\", function() end)",
    );
    let mut scripts = load(dir.path());
    let checks = scripts.health("later").unwrap();
    assert!(
        checks.iter().any(|c| c.text.contains("loads on first use")),
        "{checks:?}"
    );
    assert!(!loaded(&scripts, "later"));
}

#[test]
fn a_required_lazy_plugin_counts_as_used() {
    let dir = tempfile::tempdir().unwrap();
    plugin(dir.path(), "lib", "[load]\nlazy = true", "return { n = 1 }");
    plugin(
        dir.path(),
        "user",
        "",
        "h7.command(\"use\", \"x\", function(_, ctx) ctx.notify(\"n\" .. h7.require(\"lib\").n) end)",
    );
    let mut scripts = load(dir.path());
    assert!(!loaded(&scripts, "lib"));
    assert!(scripts.run_command("use", "", None));
    assert_eq!(said(&mut scripts), ["n1"]);
    // The host listens again, and it loads at start from now on.
    assert!(scripts.take_activated());
    assert!(!scripts.take_activated());
}

#[test]
fn a_second_lazy_plugin_with_the_same_command_does_not_take_it() {
    let dir = tempfile::tempdir().unwrap();
    for (name, says) in [("aaa", "first"), ("bbb", "second")] {
        plugin(
            dir.path(),
            name,
            "[load]\nlazy = true\n\n[commands.same]\ndescription = \"x\"",
            &format!("h7.command(\"same\", \"x\", function(_, ctx) ctx.notify(\"{says}\") end)"),
        );
    }
    let mut scripts = load(dir.path());
    assert_eq!(scripts.commands().len(), 1);
    assert!(scripts.run_command("same", "", None));
    assert!(scripts.run_command("same", "", None));
    assert_eq!(said(&mut scripts), ["first", "first"]);
    assert!(!loaded(&scripts, "bbb"));
}

#[test]
fn a_used_lazy_plugin_still_cannot_set_a_theme_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    plugin(
        dir.path(),
        "painter",
        "[load]\nlazy = true\n\n[commands.paint]\ndescription = \"x\"",
        "h7.theme(\"red\", {accent = \"#ff0000\"})\nh7.command(\"paint\", \"x\", function() end)",
    );
    plugin(dir.path(), "other", "", "-- v1");
    let mut scripts = load(dir.path());
    assert!(scripts.run_command("paint", "", None));
    scripts.take_output();
    let file = dir.path().join("other").join("init.luau");
    fs::write(&file, "-- v2").unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    let handle = fs::File::options().write(true).open(&file).unwrap();
    handle.set_modified(later).unwrap();
    drop(handle);
    assert!(scripts.reload_if_changed());
    assert!(loaded(&scripts, "painter"));
    let theme = scripts.lasting().into_iter().find_map(|ui| match ui.piece {
        UiPiece::Theme { name, .. } => Some(name),
        _ => None,
    });
    assert_eq!(theme.as_deref(), Some(""));
}

#[test]
fn a_home_lazy_plugin_waits_only_in_the_home_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let folder = dir.path().join("folder");
    plugin(
        &home,
        "greet",
        "[load]\nlazy = true\n\n[commands.greet]\ndescription = \"x\"",
        "h7.command(\"greet\", \"x\", function() end)",
    );
    plugin(
        &folder.join(".h7").join("scripts"),
        "local",
        "",
        "h7.command(\"local\", \"x\", function() end)",
    );
    let scripts = Scripts::load_with(Setup {
        dirs: vec![home.clone()],
        folder: Some(folder.clone()),
        folder_only: true,
        ..Setup::default()
    });
    let names: Vec<String> = scripts.commands().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["local"]);
    assert!(scripts.lazy().is_empty());
}

#[test]
fn a_folder_lazy_key_is_bound_over_the_home_keys() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let folder = dir.path().join("folder");
    fs::create_dir_all(&home).unwrap();
    plugin(
        &folder.join(".h7").join("scripts"),
        "keyed",
        "[load]\nlazy = true\n\n[keys.\"ctrl+y\"]\ndescription = \"yank\"",
        "h7.key(\"ctrl+y\", \"yank\", function() end)",
    );
    let base = load(&home);
    let over = Scripts::load_with(Setup {
        dirs: vec![home.clone()],
        folder: Some(folder.clone()),
        folder_only: true,
        ..Setup::default()
    });
    let keys = Scripts::lasting_over(&base, Some(&over))
        .into_iter()
        .find_map(|ui| match ui.piece {
            UiPiece::Keys { bindings } => Some(bindings),
            _ => None,
        })
        .unwrap();
    assert!(keys.iter().any(|b| b.key == "ctrl+y"), "{keys:?}");
}

#[test]
fn a_folder_key_drops_the_home_keys_it_overlaps() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let folder = dir.path().join("folder");
    plugin(
        &home,
        "homed",
        "",
        "h7.key(\"ctrl+b\", \"threads\", function() end)\nh7.key(\"ctrl+g\", \"go\", function() end)\nh7.key(\"ctrl+e\", \"next\", function() end)",
    );
    plugin(
        &folder.join(".h7").join("scripts"),
        "local",
        "",
        "h7.key(\"ctrl+b x\", \"run\", function() end)\nh7.key(\"ctrl+g\", \"git\", function() end)",
    );
    let base = load(&home);
    let over = Scripts::load_with(Setup {
        dirs: vec![home.clone()],
        folder: Some(folder.clone()),
        folder_only: true,
        ..Setup::default()
    });
    let keys = Scripts::lasting_over(&base, Some(&over))
        .into_iter()
        .find_map(|ui| match ui.piece {
            UiPiece::Keys { bindings } => Some(bindings),
            _ => None,
        })
        .unwrap();
    let mut held: Vec<(String, String)> = (keys.into_iter())
        .filter_map(|b| Some((b.key, b.action?)))
        .collect();
    held.sort();
    let want = [
        ("ctrl+b x", "local.run"),
        ("ctrl+e", "homed.next"),
        ("ctrl+g", "local.git"),
    ];
    let want: Vec<(String, String)> = (want.iter())
        .map(|(k, a)| (k.to_string(), a.to_string()))
        .collect();
    assert_eq!(held, want);
}
