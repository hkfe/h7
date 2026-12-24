//! The v1 gate (design spec 20.1, `Setup::v1`): plugin API v1 code does
//! not load, unless the server still allows it (the Official plugins
//! whose ports have not landed). A refused plugin is listed as
//! `needs-migrate`, with `h7/needs_migrate` pointing at `h7 plugin
//! migrate`, and says so in one notice, not again at a reload. Without a
//! gate (tests, `h7 plugin test`) every v1 plugin loads as before.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{Check, ManageAccess, Scripts, Setup, UiPiece};

/// The plugin manager: allowed through the gate, as H7's own is.
const MANAGER: &str = r#"
local function show(t)
  local parts = {}
  for k, v in t do table.insert(parts, tostring(k) .. "=" .. tostring(v)) end
  table.sort(parts)
  return table.concat(parts, " | ")
end
h7.command("ls", "List", function(args, ctx)
  for _, p in h7.plugins.list() do
    ctx.notify(show(p))
  end
end)
h7.command("help", "Help", function(args, ctx)
  local h = h7.plugins.help(args)
  ctx.notify(if h then h.level .. ": " .. h.message .. " / " .. h.help else "none")
end)
"#;

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    core: Arc<Core>,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

impl World {
    /// A home with an allowed v1 manager (`mgr`, schema 2) and the user's
    /// v1 plugins: `oldie` (a folder with no manifest and a module),
    /// `two` (schema 2), `loose.luau` (a loose script) and `fan`, which
    /// requires `oldie`; plus `shiny`, a schema 3 folder this runtime
    /// cannot run (the v2 runtime's).
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts");
        write(
            &scripts.join("mgr/plugin.toml"),
            "schema = 2\nname = \"mgr\"\nversion = \"1.0.0\"\ndescription = \"m\"\n\n\
             [h7]\napi = \"^1\"\n\n[permissions]\nmanage = \"manages your plugins\"\n",
        );
        write(&scripts.join("mgr/init.luau"), MANAGER);
        write(
            &scripts.join("oldie/init.luau"),
            "local m = h7.require('oldie/helper')\nh7.command('oldie', 'Old', function(args, ctx) ctx.notify(m.word) end)\nreturn { word = m.word }\n",
        );
        write(
            &scripts.join("oldie/helper.luau"),
            "return { word = 'old' }\n",
        );
        write(
            &scripts.join("two/plugin.toml"),
            "schema = 2\nname = \"two\"\nversion = \"2.0.0\"\ndescription = \"t\"\n\n[h7]\napi = \"^1\"\n",
        );
        write(
            &scripts.join("two/init.luau"),
            "h7.command('two', 'Two', function(args, ctx) ctx.notify('two ran') end)\n",
        );
        write(
            &scripts.join("loose.luau"),
            "h7.command('loose', 'Loose', function(args, ctx) ctx.notify('loose ran') end)\n",
        );
        write(
            &scripts.join("fan/init.luau"),
            "local o = h7.require('oldie')\nh7.command('fan', 'Fan', function(args, ctx) ctx.notify(o.word) end)\n",
        );
        write(
            &scripts.join("shiny/plugin.toml"),
            "schema = 3\nname = \"shiny\"\nversion = \"0.5.0\"\ndescription = \"s\"\n",
        );
        write(&scripts.join("shiny/src/init.luau"), "return {}\n");
        let core = Arc::new(
            Core::new(
                home.clone(),
                temp.path().join("claude"),
                Arc::new(h7_claude::ClaudeOnly),
            )
            .unwrap(),
        );
        World {
            _temp: temp,
            home,
            core,
        }
    }

    /// The runtime with the gate on (`allowed`: the names that pass), or
    /// off (`None`). Its output so far is left in it.
    fn scripts(&self, allowed: Option<&'static [&'static str]>) -> Scripts {
        let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            manage: Some(ManageAccess {
                allowed: Arc::new(|id| id.name == "mgr"),
                registry: None,
            }),
            v1: allowed.map(|names| -> h7_lua::V1Allowed {
                Rc::new(move |name: &str| names.contains(&name))
            }),
            log: Some(Arc::new(move |line| lines.lock().unwrap().push(line))),
            ..Setup::default()
        })
    }
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn run(scripts: &mut Scripts, name: &str, args: &str) -> Vec<String> {
    assert!(scripts.run_command(name, args, None), "{name} ran");
    notices(scripts)
}

/// The plugins that loaded, by name (`Scripts::loaded` gives files).
fn loaded(scripts: &Scripts) -> Vec<String> {
    (scripts.loaded().into_iter())
        .filter_map(|file| {
            (file.strip_suffix("/init.luau"))
                .or_else(|| file.strip_suffix(".luau").filter(|f| !f.contains('/')))
                .map(str::to_string)
        })
        .collect()
}

/// The `h7.plugins.list()` line of plugin `name`.
fn listed(lines: &[String], name: &str) -> String {
    lines
        .iter()
        .find(|l| l.contains(&format!("name={name} ")))
        .unwrap_or_else(|| panic!("{name} in {lines:?}"))
        .clone()
}

#[test]
fn v1_plugins_do_not_load_and_an_allowed_one_does() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr"]));
    let loaded = loaded(&scripts);
    assert_eq!(loaded, ["mgr"]);
    let commands: Vec<String> = scripts.commands().into_iter().map(|c| c.name).collect();
    assert!(commands.contains(&"ls".to_string()), "{commands:?}");
    for name in ["oldie", "two", "loose", "fan"] {
        assert!(!commands.contains(&name.to_string()), "{commands:?}");
        assert!(!scripts.run_command(name, "", None), "/{name} ran");
    }
}

#[test]
fn each_refused_plugin_says_so_once_with_the_migrate_command() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr"]));
    let said = notices(&mut scripts);
    let scripts_dir = world.home.join("scripts");
    for name in ["oldie", "two", "loose", "fan"] {
        let about: Vec<&String> = (said.iter())
            .filter(|t| t.starts_with(&format!("plugin {name}: not loaded: h7/needs_migrate")))
            .collect();
        assert_eq!(about.len(), 1, "{name}: {said:?}");
    }
    let oldie = said
        .iter()
        .find(|t| t.starts_with("plugin oldie:"))
        .unwrap();
    let dir = scripts_dir.join("oldie");
    assert!(
        oldie.contains(&format!("run `h7 plugin migrate {}`", dir.display())),
        "{oldie}"
    );
    // A loose script goes into a folder first.
    let loose = said
        .iter()
        .find(|t| t.starts_with("plugin loose:"))
        .unwrap();
    let folder = scripts_dir.join("loose");
    assert!(
        loose.contains(&format!(
            "move it to {} and run `h7 plugin migrate {}`",
            folder.join("init.luau").display(),
            folder.display()
        )),
        "{loose}"
    );
    // Nothing else about them: no manifest notes, no "could not load",
    // and nothing about the schema 3 folder's state as needing migrate.
    let others: Vec<&String> = (said.iter())
        .filter(|t| {
            ["oldie", "two", "loose", "fan"]
                .iter()
                .any(|n| t.contains(n))
        })
        .filter(|t| !t.contains("h7/needs_migrate"))
        .collect();
    assert!(others.is_empty(), "{others:?}");
    assert!(
        !said
            .iter()
            .any(|t| t.contains("shiny") && t.contains("needs_migrate")),
        "{said:?}"
    );

    // A reload (a refused plugin's file changed) says nothing again.
    std::thread::sleep(std::time::Duration::from_millis(50));
    write(
        &scripts_dir.join("oldie/init.luau"),
        "h7.command('oldie', 'Old', function() end)\n-- edited\n",
    );
    assert!(scripts.reload_if_changed(), "the edit reloads");
    let again = notices(&mut scripts);
    assert!(
        !again.iter().any(|t| t.contains("h7/needs_migrate")),
        "{again:?}"
    );
    assert!(!loaded(&scripts).contains(&"oldie".to_string()));
}

#[test]
fn the_plugin_list_says_needs_migrate_and_why() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr"]));
    scripts.take_output();
    let lines = run(&mut scripts, "ls", "");
    for name in ["oldie", "two", "loose", "fan"] {
        let line = listed(&lines, name);
        assert!(line.contains("state=needs-migrate"), "{line}");
        assert!(line.contains("why=h7/needs_migrate: "), "{line}");
        assert!(line.contains("h7 plugin migrate "), "{line}");
    }
    // The allowed one loaded; the schema 3 folder is not v1 code.
    assert!(listed(&lines, "mgr").contains("state=loaded"));
    let shiny = listed(&lines, "shiny");
    assert!(!shiny.contains("needs-migrate"), "{shiny}");
    // The catalog explains the code.
    let help = run(&mut scripts, "help", "h7/needs_migrate").join("\n");
    assert!(help.starts_with("error: "), "{help}");
    assert!(help.contains("h7 plugin migrate"), "{help}");
}

#[test]
fn health_names_the_code() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr"]));
    let checks: Vec<Check> = scripts.health("oldie").expect("oldie is known");
    let refused = checks
        .iter()
        .find(|c| c.code.as_deref() == Some("h7/needs_migrate"))
        .unwrap_or_else(|| panic!("{checks:?}"));
    assert!(refused.text.contains("h7 plugin migrate"), "{refused:?}");
}

#[test]
fn without_a_gate_v1_plugins_load_as_before() {
    let world = World::new();
    let mut scripts = world.scripts(None);
    let said = notices(&mut scripts);
    assert!(
        !said.iter().any(|t| t.contains("needs_migrate")),
        "{said:?}"
    );
    let loaded = loaded(&scripts);
    for name in ["mgr", "oldie", "two", "loose", "fan"] {
        assert!(loaded.contains(&name.to_string()), "{name}: {loaded:?}");
    }
    assert_eq!(run(&mut scripts, "fan", ""), ["old"]);
}

#[test]
fn an_allowed_plugin_loads_with_a_v1_plugin_it_requires_allowed_too() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr", "oldie", "fan"]));
    let said = notices(&mut scripts);
    let loaded = loaded(&scripts);
    assert!(
        loaded.contains(&"oldie".to_string()) && loaded.contains(&"fan".to_string()),
        "{loaded:?}"
    );
    assert_eq!(run(&mut scripts, "fan", ""), ["old"]);
    // The others are still refused, each once.
    for name in ["two", "loose"] {
        let n = (said.iter())
            .filter(|t| t.starts_with(&format!("plugin {name}: not loaded: h7/needs_migrate")))
            .count();
        assert_eq!(n, 1, "{name}: {said:?}");
    }
}

#[test]
fn an_allowed_plugin_that_requires_a_refused_one_does_not_load() {
    let world = World::new();
    let mut scripts = world.scripts(Some(&["mgr", "fan"]));
    let said = notices(&mut scripts);
    assert!(!loaded(&scripts).contains(&"fan".to_string()));
    assert!(
        said.iter()
            .any(|t| t.contains("oldie") && t.contains("h7/needs_migrate")),
        "{said:?}"
    );
}
