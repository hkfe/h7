//! A plugin's settings: declared in its `plugin.toml`, read from
//! `config.toml` as `h7.settings`, and kept up to date when the file
//! changes (`settings_changed`, or a reload for `reload = true` keys).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use h7_core::Core;
use h7_lua::{Scripts, SettingsPoll, Setup, UiPiece};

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
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Same);

    world.config("[plugins.greeter]\ncount = 3\ngreeting = \"hey\"\n");
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Raised);
    assert_eq!(texts(&mut scripts), ["changed greeting,count"]);
    assert_eq!(run(&mut scripts, "show"), ["hey x3 nick=nil every=1"]);

    // The same values written differently: nothing.
    world.config("[plugins.greeter]\ngreeting = 'hey'\ncount = 3\n");
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Same);
    assert!(texts(&mut scripts).is_empty());

    // A reload = true key: the plugin loads again with the new value.
    world.config("[plugins.greeter]\ncount = 3\ngreeting = \"hey\"\nevery_s = 5\n");
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Reloaded);
    assert_eq!(run(&mut scripts, "show"), ["hey x3 nick=nil every=5"]);
}

#[test]
fn a_schema_2_plugin_with_a_wrong_manifest_does_not_load() {
    let world = World::new("");
    let toml = world.home.join("scripts/greeter/plugin.toml");
    fs::write(&toml, MANIFEST.replace("default = 2", "default = \"two\"")).unwrap();
    let mut scripts = world.scripts();
    let said = texts(&mut scripts);
    assert!(said.iter().any(|t| t.contains("not loaded")), "{said:?}");
    assert!(scripts.commands().iter().all(|c| c.name != "show"));

    // Named otherwise than its folder.
    fs::write(
        &toml,
        MANIFEST.replace("name = \"greeter\"", "name = \"other\""),
    )
    .unwrap();
    let mut scripts = world.scripts();
    let said = texts(&mut scripts);
    assert!(
        said.iter().any(|t| t.contains("h7/manifest_invalid")),
        "{said:?}"
    );
    assert!(scripts.commands().iter().all(|c| c.name != "show"));

    // Not TOML: said, and it loads as an old plugin would.
    fs::write(&toml, "schema = = 2").unwrap();
    let mut scripts = world.scripts();
    let said = texts(&mut scripts);
    assert!(
        said.iter().any(|t| t.contains("not valid TOML")),
        "{said:?}"
    );
    assert!(scripts.commands().iter().any(|c| c.name == "show"));
}

#[test]
fn editing_only_plugin_toml_reloads() {
    let world = World::new("");
    let mut scripts = world.scripts();
    assert_eq!(run(&mut scripts, "show"), ["hi x2 nick=nil every=1"]);
    let toml = world.home.join("scripts/greeter/plugin.toml");
    let before = fs::metadata(&toml).unwrap().modified().unwrap();
    fs::write(
        &toml,
        MANIFEST.replace("default = \"hi\"", "default = \"hello\""),
    )
    .unwrap();
    let file = fs::File::options().write(true).open(&toml).unwrap();
    file.set_modified(before + Duration::from_secs(2)).unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(run(&mut scripts, "show"), ["hello x2 nick=nil every=1"]);
}

#[test]
fn a_secret_setting_is_never_read_from_config() {
    let manifest = format!(
        "{MANIFEST}\n[settings.token]\ntype = \"string\"\nsecret = true\noptional = true\ndefault = \"\"\ntitle = \"Token\"\n"
    );
    let world = World::new("[plugins.greeter]\ntoken = \"sentinel-123\"\ncount = 4\n");
    fs::write(world.home.join("scripts/greeter/plugin.toml"), manifest).unwrap();
    fs::write(
        world.home.join("scripts/greeter/init.luau"),
        r#"h7.command("leak", "", function(args, ctx)
            local all = h7.config("plugins.greeter")
            ctx.notify(tostring(h7.settings.token) .. " " .. tostring(h7.config("plugins.greeter.token"))
                .. " " .. tostring(all.token) .. " " .. tostring(all.count))
        end)"#,
    )
    .unwrap();
    let mut scripts = world.scripts();
    let said = texts(&mut scripts);
    assert!(said.iter().all(|t| !t.contains("sentinel")), "{said:?}");
    assert_eq!(run(&mut scripts, "leak"), ["nil nil nil 4"]);
}

#[test]
fn a_value_made_wrong_is_said_though_nothing_changed() {
    let world = World::new("");
    let mut scripts = world.scripts();
    texts(&mut scripts);
    // count stays at its default, 2: no event, but a notice.
    world.config("[plugins.greeter]\ncount = -1\n");
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Raised);
    let said = texts(&mut scripts);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("h7/setting_invalid"), "{said:?}");
    // Said once, not at every change.
    world.config("[plugins.greeter]\ncount = -1\ngreeting = 'x'\n");
    assert_eq!(scripts.settings_if_changed(), SettingsPoll::Raised);
    assert_eq!(texts(&mut scripts), ["changed greeting"]);
}

/// A refused plugin's other files do not load either, for a plugin that
/// requires them.
#[test]
fn a_refused_plugins_other_files_do_not_load() {
    let world = World::new("");
    let plugin = world.home.join("scripts").join("greeter");
    fs::write(
        plugin.join("helper.luau"),
        "return { hi = function() return 'hi' end }",
    )
    .unwrap();
    fs::write(
        plugin.join("plugin.toml"),
        MANIFEST.replace("type = \"int\"", "type = \"nope\""),
    )
    .unwrap();
    fs::write(
        world.home.join("scripts").join("user.luau"),
        r#"local ok, err = pcall(h7.require, "greeter/helper")
h7.command("try", "x", function(args, ctx) ctx.notify(tostring(ok) .. " " .. tostring(err)) end)"#,
    )
    .unwrap();
    let mut scripts = world.scripts();
    texts(&mut scripts);
    let said = run(&mut scripts, "try");
    assert!(said[0].starts_with("false "), "{said:?}");
    assert!(said[0].contains("nope"), "{said:?}");
}

/// A project folder's copy of a plugin uses its own manifest, not the
/// home's one of the same name.
#[test]
fn a_folders_plugin_uses_its_own_manifest() {
    let world = World::new("");
    let project = world.home.parent().unwrap().join("project");
    let theirs = project.join(".h7").join("scripts").join("greeter");
    fs::create_dir_all(&theirs).unwrap();
    fs::write(
        theirs.join("plugin.toml"),
        MANIFEST.replace("default = \"hi\"", "default = \"howdy\""),
    )
    .unwrap();
    fs::write(theirs.join("init.luau"), CODE).unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.home.join("scripts")],
        folder: Some(project.clone()),
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    texts(&mut scripts);
    assert_eq!(run(&mut scripts, "show")[0], "howdy x2 nick=nil every=1");
    // Its manifest gone wrong refuses it, though the home's is fine.
    fs::write(
        theirs.join("plugin.toml"),
        MANIFEST.replace("type = \"int\"", "type = \"nope\""),
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![world.home.join("scripts")],
        folder: Some(project),
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let said = texts(&mut scripts);
    assert!(said.iter().any(|t| t.contains("not loaded")), "{said:?}");
}

/// A schema that is not a number is a new manifest gone wrong, not an
/// old one.
#[test]
fn a_schema_that_is_not_a_number_refuses_the_plugin() {
    let world = World::new("");
    let plugin = world.home.join("scripts").join("greeter");
    fs::write(
        plugin.join("plugin.toml"),
        MANIFEST.replace("schema = 2", "schema = \"2\""),
    )
    .unwrap();
    let mut scripts = world.scripts();
    let said = texts(&mut scripts);
    assert!(said.iter().any(|t| t.contains("not loaded")), "{said:?}");
    assert!(!scripts.run_command("show", "", None));
}
