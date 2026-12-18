//! A plugin's settings: declared in its `plugin.toml`, read from
//! `config.toml` as `h7.settings`, and kept up to date when the file
//! changes (`settings_changed`, or a reload for `reload = true` keys).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use h7_core::Core;
use h7_lua::{Scripts, Setup, UiPiece};

const MANIFEST: &str = r#"schema = 2
name = "greeter"
version = "1.0.0"
description = "Greets"

[h7]
api = "^1"

[settings.greeting]
type = "string"
default = "hi"
title = "Greeting"

[settings.count]
type = "int"
default = 2
min = 0
title = "Count"

[settings.nick]
type = "string"
optional = true
default = ""
title = "Nickname"

[settings.every_s]
type = "float"
default = 1
reload = true
title = "Every"
"#;

const CODE: &str = r#"
h7.command("show", "Show the settings", function(args, ctx)
    ctx.notify(string.format("%s x%d nick=%s every=%s", h7.settings.greeting, h7.settings.count,
        tostring(h7.settings.nick), tostring(h7.settings.every_s)))
end)
h7.command("poke", "Write a setting", function(args, ctx)
    local ok, err = pcall(function() h7.settings.greeting = "no" end)
    ctx.notify(tostring(ok) .. " " .. tostring(err))
end)
h7.command("peek", "Read other config", function(args, ctx)
    ctx.notify(tostring(h7.config("plugins.greeter.count")) .. " " .. tostring(h7.config("other.secret")))
end)
h7.on("settings_changed", function(event, ctx)
    ctx.notify("changed " .. table.concat(event.keys, ","))
end)
"#;

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    core: Arc<Core>,
}

impl World {
    fn new(config: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let plugin = home.join("scripts").join("greeter");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("plugin.toml"), MANIFEST).unwrap();
        fs::write(plugin.join("init.luau"), CODE).unwrap();
        fs::write(home.join("config.toml"), config).unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        World {
            _temp: temp,
            home,
            core,
        }
    }

    fn scripts(&self) -> Scripts {
        Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            ..Setup::default()
        })
    }

    /// Writes config.toml with a later change time.
    fn config(&self, text: &str) {
        let path = self.home.join("config.toml");
        let before = fs::metadata(&path).and_then(|m| m.modified()).ok();
        fs::write(&path, text).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        let later = before.unwrap_or(SystemTime::now()) + Duration::from_secs(2);
        file.set_modified(later).unwrap();
    }
}

fn texts(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn run(scripts: &mut Scripts, command: &str) -> Vec<String> {
    texts(scripts);
    assert!(scripts.run_command(command, "", None), "{command}");
    texts(scripts)
}

#[test]
fn settings_read_from_the_plugins_table_the_legacy_one_and_the_defaults() {
    let world =
        World::new("[plugins.greeter]\ncount = 5\nnick = \"\"\n\n[greeter]\ngreeting = \"yo\"\n");
    let mut scripts = world.scripts();
    let loaded = texts(&mut scripts);
    // The legacy table is read, and said.
    assert!(
        loaded.iter().any(|t| t.contains("h7/legacy_setting")),
        "{loaded:?}"
    );
    // An optional text setting set to "" reads nil.
    assert_eq!(run(&mut scripts, "show"), ["yo x5 nick=nil every=1"]);
}

#[test]
fn an_invalid_value_is_the_default_and_is_said() {
    let world = World::new("[plugins.greeter]\ncount = -3\nbogus = 1\n");
    let mut scripts = world.scripts();
    let loaded = texts(&mut scripts);
    assert!(
        loaded.iter().any(|t| t.contains("h7/setting_invalid")),
        "{loaded:?}"
    );
    assert_eq!(run(&mut scripts, "show"), ["hi x2 nick=nil every=1"]);
}

#[test]
fn settings_are_read_only() {
    let world = World::new("");
    let mut scripts = world.scripts();
    let out = run(&mut scripts, "poke");
    assert!(out[0].starts_with("false "), "{out:?}");
    assert!(out[0].contains("read-only"), "{out:?}");
}

#[test]
fn a_schema_2_plugin_reads_only_its_own_config() {
    let world = World::new("[plugins.greeter]\ncount = 4\n\n[other]\nsecret = \"x\"\n");
    let mut scripts = world.scripts();
    let out = run(&mut scripts, "peek");
    assert!(out.iter().any(|t| t == "4 nil"), "{out:?}");
    assert!(
        out.iter().any(|t| t.contains("h7/config_private")),
        "{out:?}"
    );
    // Said once.
    let again = run(&mut scripts, "peek");
    assert_eq!(again, ["4 nil"]);
}

#[test]
fn a_change_raises_settings_changed_and_a_reload_key_reloads() {
    let world = World::new("[plugins.greeter]\ncount = 1\n");
    let mut scripts = world.scripts();
    texts(&mut scripts);
    assert!(!scripts.settings_if_changed());

    world.config("[plugins.greeter]\ncount = 3\ngreeting = \"hey\"\n");
    assert!(!scripts.settings_if_changed());
    assert_eq!(texts(&mut scripts), ["changed greeting,count"]);
    assert_eq!(run(&mut scripts, "show"), ["hey x3 nick=nil every=1"]);

    // The same values written differently: nothing.
    world.config("[plugins.greeter]\ngreeting = 'hey'\ncount = 3\n");
    assert!(!scripts.settings_if_changed());
    assert!(texts(&mut scripts).is_empty());

    // A reload = true key: the plugin loads again with the new value.
    world.config("[plugins.greeter]\ncount = 3\ngreeting = \"hey\"\nevery_s = 5\n");
    assert!(scripts.settings_if_changed());
    assert_eq!(run(&mut scripts, "show"), ["hey x3 nick=nil every=5"]);
}
