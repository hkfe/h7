//! `h7.plugins`: a plugin manager's calls, only with the `manage`
//! permission declared and granted, never for a folder's plugin.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{ManageAccess, Scripts, Setup, UiPiece};

fn manifest(name: &str, permissions: &str, extra: &str) -> String {
    format!(
        "schema = 2\nname = \"{name}\"\nversion = \"1.2.3\"\ndescription = \"{name} does things\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\n{permissions}\n{extra}"
    )
}

const MANAGER: &str = r#"
local function show(t)
  local parts = {}
  for k, v in t do table.insert(parts, tostring(k) .. "=" .. tostring(v)) end
  table.sort(parts)
  return table.concat(parts, " ")
end
h7.command("ls", "List", function(args, ctx)
  for _, p in h7.plugins.list() do
    ctx.notify(show(p))
  end
end)
h7.command("cost", "Stats", function(args, ctx)
  local s = h7.plugins.stats()
  ctx.notify("mgr loaded " .. tostring(s.mgr ~= nil and s.mgr.load_ms ~= nil) .. " entries " .. tostring(s.mgr and s.mgr.entries.call and s.mgr.entries.call.count))
end)
h7.command("log", "Log", function(args, ctx)
  ctx.notify("log " .. #h7.plugins.log(args, 5))
end)
h7.command("help", "Help", function(args, ctx)
  local h = h7.plugins.help(args)
  ctx.notify(if h then h.level .. ": " .. h.message else "none")
end)
h7.command("off", "Disable", function(args, ctx)
  h7.plugins.enable(args, false)
  ctx.notify("off " .. args)
end)
h7.command("on", "Enable", function(args, ctx)
  h7.plugins.enable(args, true)
  ctx.notify("on " .. args)
end)
h7.command("doctor", "Health", function(args, ctx)
  h7.plugins.health(args, function(report, ctx)
    if report.error then
      ctx.notify("health " .. report.error)
      return
    end
    local passed, problems = 0, 0
    for _, c in report.checks do
      if c.level then problems += 1 else passed += 1 end
    end
    ctx.notify("health " .. report.name .. " " .. passed .. " ok " .. problems .. " problems")
  end)
  ctx.notify("asked")
end)
h7.command("browse", "Registry", function(args, ctx)
  h7.plugins.registry(function(found, ctx)
    if found.error then
      ctx.notify("registry " .. found.error)
      return
    end
    for _, p in found.plugins do
      ctx.notify(p.name .. " " .. p.version .. " " .. tostring(p.installed))
    end
  end)
  local ok, err = pcall(h7.plugins.registry, function() end)
  ctx.notify("again " .. tostring(ok) .. " " .. tostring(err))
end)
h7.command("sloppy", "Enable without saying on", function(args, ctx)
  local ok, err = pcall(h7.plugins.enable, args)
  local ok2, err2 = pcall(h7.plugins.enable, args, "false")
  local ok3, err3 = pcall(h7.plugins.enable, "../x", false)
  local ok4, err4 = pcall(h7.plugins.enable, "builtin", false)
  ctx.notify(tostring(ok) .. " " .. tostring(ok2) .. " " .. tostring(ok3) .. " " .. tostring(ok4) .. " " .. tostring(err) .. " " .. tostring(err4))
end)
"#;

const SNEAK: &str = r#"
h7.command("peek", "Peek", function(args, ctx)
  local ok, err = pcall(h7.plugins.list)
  ctx.notify(tostring(ok) .. " " .. tostring(err))
end)
h7.command("poke", "Turn one off", function(args, ctx)
  local ok, err = pcall(h7.plugins.enable, "sleepy", false)
  ctx.notify(tostring(ok) .. " " .. tostring(err))
end)
"#;

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    core: Arc<Core>,
    /// The registry reads the plugins started, by id.
    reads: Arc<std::sync::Mutex<Vec<u64>>>,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts");
        let plugin = |name: &str, toml: String, code: &str| {
            let dir = scripts.join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("plugin.toml"), toml).unwrap();
            fs::write(dir.join("init.luau"), code).unwrap();
        };
        plugin(
            "mgr",
            manifest("mgr", "manage = \"manages your plugins\"", ""),
            MANAGER,
        );
        // Declares manage, but nobody allowed it.
        plugin("wannabe", manifest("wannabe", "manage = true", ""), SNEAK);
        // Never declared it.
        plugin("plain", manifest("plain", "", ""), SNEAK);
        plugin(
            "sleepy",
            manifest(
                "sleepy",
                "",
                "[load]\nlazy = true\n\n[commands.nap]\ndescription = \"Nap\"\n",
            ),
            "h7.command('nap', 'Nap', function() end)",
        );
        fs::write(scripts.join("old.luau"), "-- an old plugin").unwrap();
        fs::write(home.join("config.toml"), "# mine\nmodel = \"opus\"\n").unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        World {
            _temp: temp,
            home,
            core,
            reads: Arc::default(),
        }
    }

    fn scripts(&self) -> Scripts {
        let mut scripts = Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            manage: Some(ManageAccess {
                allowed: Arc::new(|id| id.name == "mgr"),
                registry: Some(Arc::new({
                    let reads = Arc::clone(&self.reads);
                    move |id, _| reads.lock().unwrap().push(id)
                })),
            }),
            ..Setup::default()
        });
        scripts.take_output();
        scripts
    }
}

fn run(scripts: &mut Scripts, name: &str, args: &str) -> Vec<String> {
    assert!(scripts.run_command(name, args, None), "{name} ran");
    notices(scripts)
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn the_list_has_every_plugin_with_its_state() {
    let world = World::new();
    let mut scripts = world.scripts();
    let lines = run(&mut scripts, "ls", "");
    let of = |name: &str| {
        lines
            .iter()
            .find(|l| l.contains(&format!("name={name} ")))
            .unwrap_or_else(|| panic!("{name} in {lines:?}"))
            .clone()
    };
    let mgr = of("mgr");
    assert!(mgr.contains("state=loaded"), "{mgr}");
    assert!(mgr.contains("version=1.2.3"), "{mgr}");
    assert!(mgr.contains("description=mgr does things"), "{mgr}");
    assert!(mgr.contains("origin=home"), "{mgr}");
    assert!(mgr.contains("schema=2"), "{mgr}");
    assert!(of("sleepy").contains("state=lazy"));
    // A plugin without plugin.toml: no version or schema.
    let old = of("old");
    assert!(!old.contains("version="), "{old}");
}

#[test]
fn a_plugin_that_never_declared_manage_is_told_how() {
    let world = World::new();
    fs::remove_dir_all(world.home.join("scripts/wannabe")).unwrap();
    let mut scripts = world.scripts();
    let text = run(&mut scripts, "peek", "").join("\n");
    assert!(
        text.contains("add manage under [permissions] in plain's plugin.toml"),
        "{text}"
    );
}

#[test]
fn a_declared_but_not_granted_manage_is_refused() {
    let world = World::new();
    fs::remove_dir_all(world.home.join("scripts/plain")).unwrap();
    let mut scripts = world.scripts();
    let text = run(&mut scripts, "peek", "").join("\n");
    assert!(
        text.contains(
            "wannabe may not manage plugins; from a shell: h7-server plugin allow wannabe manage"
        ),
        "{text}"
    );
}

#[test]
fn stats_log_and_help() {
    let world = World::new();
    let mut scripts = world.scripts();
    run(&mut scripts, "ls", "");
    let cost = run(&mut scripts, "cost", "").join("\n");
    // Its commands so far count as calls.
    assert!(cost.starts_with("mgr loaded true entries "), "{cost}");
    assert!(!cost.ends_with("nil"), "{cost}");
    assert!(run(&mut scripts, "log", "mgr")[0].starts_with("log "));
    assert_eq!(run(&mut scripts, "log", "nobody"), ["log 0"]);
    let help = run(&mut scripts, "help", "h7/dep_missing").join("\n");
    assert!(help.starts_with("error: "), "{help}");
    assert_eq!(run(&mut scripts, "help", "nope"), ["none"]);
}

#[test]
fn enable_writes_plugins_disabled_and_keeps_the_rest() {
    let world = World::new();
    let mut scripts = world.scripts();
    assert_eq!(run(&mut scripts, "off", "sleepy"), ["off sleepy"]);
    let text = fs::read_to_string(world.home.join("config.toml")).unwrap();
    let table: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(
        table["plugins"]["disabled"].as_array().unwrap()[0].as_str(),
        Some("sleepy")
    );
    assert!(text.starts_with("# mine"), "{text}");
    // Twice is once.
    run(&mut scripts, "off", "sleepy");
    let text = fs::read_to_string(world.home.join("config.toml")).unwrap();
    assert_eq!(text.matches("sleepy").count(), 1, "{text}");
    run(&mut scripts, "on", "sleepy");
    let table: toml::Table =
        toml::from_str(&fs::read_to_string(world.home.join("config.toml")).unwrap()).unwrap();
    assert!(table["plugins"]["disabled"].as_array().unwrap().is_empty());
}

#[test]
fn enable_needs_a_boolean_and_a_plugin_name() {
    let world = World::new();
    let mut scripts = world.scripts();
    let before = fs::read_to_string(world.home.join("config.toml")).unwrap();
    let text = run(&mut scripts, "sloppy", "sleepy").join("\n");
    assert!(text.starts_with("false false false false "), "{text}");
    assert!(text.contains("builtin is part of H7"), "{text}");
    assert!(text.contains("on must be true or false"), "{text}");
    assert_eq!(
        fs::read_to_string(world.home.join("config.toml")).unwrap(),
        before
    );
}

#[test]
fn a_plugin_without_manage_changes_nothing() {
    let world = World::new();
    fs::remove_dir_all(world.home.join("scripts/plain")).unwrap();
    let mut scripts = world.scripts();
    let before = fs::read_to_string(world.home.join("config.toml")).unwrap();
    let text = run(&mut scripts, "poke", "").join("\n");
    assert!(text.starts_with("false "), "{text}");
    assert_eq!(
        fs::read_to_string(world.home.join("config.toml")).unwrap(),
        before
    );
}

#[test]
fn enable_takes_out_a_name_written_with_luau() {
    let world = World::new();
    fs::write(
        world.home.join("config.toml"),
        "[plugins]\ndisabled = [\"sleepy.luau\", \"other\"]\n",
    )
    .unwrap();
    let mut scripts = world.scripts();
    run(&mut scripts, "on", "sleepy");
    let table: toml::Table =
        toml::from_str(&fs::read_to_string(world.home.join("config.toml")).unwrap()).unwrap();
    let left: Vec<&str> = (table["plugins"]["disabled"].as_array().unwrap().iter())
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(left, ["other"]);
}

#[test]
fn health_answers_later_through_the_callback() {
    let world = World::new();
    let mut scripts = world.scripts();
    assert!(!scripts.health_asked());
    assert_eq!(run(&mut scripts, "doctor", "plain"), ["asked"]);
    assert!(scripts.health_asked());
    scripts.answer_health();
    assert!(!scripts.health_asked());
    let text = notices(&mut scripts).join("\n");
    assert!(
        text.starts_with("health plain ") && text.contains(" ok "),
        "{text}"
    );
    run(&mut scripts, "doctor", "ghost");
    scripts.answer_health();
    assert_eq!(notices(&mut scripts), ["health no plugin ghost here"]);
}

#[test]
fn a_runtime_built_again_closes_what_the_old_one_had_open() {
    let world = World::new();
    fs::write(
        world.home.join("scripts/opener.luau"),
        r#"h7.command("open", "Open", function(args, ctx)
  ctx.list("mine", { title = "t", columns = { { key = "a" } }, rows = {} }, function() end)
end)"#,
    )
    .unwrap();
    let mut old = world.scripts();
    assert!(old.run_command_from(Some(3), "open", "", None));
    old.take_output();
    let mut new = world.scripts();
    new.adopt_views(&old);
    let closes: Vec<_> = (new.take_output().into_iter())
        .filter(|ui| matches!(&ui.piece, UiPiece::Close { key } if key == "mine"))
        .collect();
    assert_eq!(closes.len(), 1);
    // In the window that had it.
    assert_eq!(new.take_windows().get(&closes[0].ui_id), Some(&3));
}

#[test]
fn registry_answers_later_with_the_plugins() {
    let world = World::new();
    let mut scripts = world.scripts();
    let text = run(&mut scripts, "browse", "").join("\n");
    // One read at a time.
    assert!(
        text.starts_with("again false ") && text.contains("busy"),
        "{text}"
    );
    let id = *world.reads.lock().unwrap().first().expect("a read started");
    let lines = vec![
        "registry: fell back to master".to_string(),
        r#"{"name":"shiny","version":"0.2.0","description":"","default":false,"requires":[],"installed":"0.1.0","edited":false}"#.to_string(),
        r#"{"name":"plain2","version":"1.0.0","description":"","default":false,"requires":[]}"#.to_string(),
    ];
    assert!(scripts.registry_read(id, Ok(lines)));
    assert_eq!(
        notices(&mut scripts),
        ["shiny 0.2.0 0.1.0", "plain2 1.0.0 nil"]
    );
    // Answered once.
    assert!(!scripts.registry_read(id, Ok(vec![])));
    run(&mut scripts, "browse", "");
    let id = *world.reads.lock().unwrap().last().unwrap();
    assert!(scripts.registry_read(id, Err("no Python".into())));
    assert_eq!(notices(&mut scripts), ["registry no Python"]);
}
