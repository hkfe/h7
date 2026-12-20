//! Problems: `ctx.problem` and `h7.fail`, with the codes a plugin declares
//! in its `plugin.toml` (`[errors.<code>]`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{Level, Scripts, Setup, UiPiece};

const MANIFEST: &str = r#"schema = 2
name = "pipe"
version = "1.0.0"
description = "Talks to a pipe"

[h7]
api = "^1"

[errors.no_client]
level = "error"
message = "{app} is not running."
help = "Start {app}; H7 tries again every 30 s."

[errors.quiet]
level = "info"
message = "Nothing to say."
"#;

const CODE: &str = r#"
h7.command("declared", "x", function(args, ctx)
    local err = ctx.problem("no_client", { app = "Discord" })
    ctx.notify("returned " .. err.code .. " / " .. err.message)
end)
h7.command("prefixed", "x", function(args, ctx)
    ctx.problem("pipe/quiet")
end)
h7.command("undeclared", "x", function(args, ctx)
    ctx.problem("gone", { message = "the pipe went away" })
    ctx.problem("gone", { message = "again" })
end)
h7.command("fail", "x", function(args, ctx)
    local ok, err = pcall(h7.fail, "no_client", { app = "Slack" })
    ctx.notify(tostring(ok) .. " " .. err.code .. " " .. tostring(err))
end)
h7.command("uncaught", "x", function(args, ctx)
    h7.fail("quiet")
end)
h7.command("other", "x", function(args, ctx)
    local ok, err = pcall(ctx.problem, "discord/no_client")
    ctx.notify(tostring(ok) .. " " .. tostring(err))
end)
h7.command("many", "x", function(args, ctx)
    for i = 1, 8 do ctx.problem("code_" .. i) end
end)
h7.command("odd", "x", function(args, ctx)
    ctx.problem("quiet", { message = false })
end)
h7.command("flood", "x", function(args, ctx)
    for i = 1, 8 do ctx.problem("quiet") end
end)
"#;

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    core: Arc<Core>,
}

impl World {
    fn new(manifest: Option<&str>) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let plugin = home.join("scripts").join("pipe");
        fs::create_dir_all(&plugin).unwrap();
        if let Some(manifest) = manifest {
            fs::write(plugin.join("plugin.toml"), manifest).unwrap();
        }
        fs::write(plugin.join("init.luau"), CODE).unwrap();
        fs::write(home.join("config.toml"), "").unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        World {
            _temp: temp,
            home,
            core,
        }
    }

    fn scripts(&self) -> Scripts {
        let mut scripts = Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            ..Setup::default()
        });
        assert_eq!(notices(&mut scripts), []);
        scripts
    }
}

fn notices(scripts: &mut Scripts) -> Vec<(String, Level)> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, level } => Some((text, level)),
            _ => None,
        })
        .collect()
}

fn run(scripts: &mut Scripts, command: &str) -> Vec<(String, Level)> {
    assert!(scripts.run_command(command, "", None), "{command}");
    notices(scripts)
}

#[test]
fn a_declared_problem_shows_the_catalogs_words_with_its_vars() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "declared");
    assert_eq!(
        said,
        [
            (
                "pipe/no_client: Discord is not running. Start Discord; H7 tries again every 30 s."
                    .to_string(),
                Level::Error
            ),
            (
                "returned pipe/no_client / Discord is not running.".to_string(),
                Level::Info
            ),
        ]
    );
    // The plugin's own prefix is fine.
    assert_eq!(
        run(&mut scripts, "prefixed"),
        [("pipe/quiet: Nothing to say.".to_string(), Level::Info)]
    );
    let recorded = scripts.problems("pipe");
    assert_eq!(recorded.len(), 2);
    assert!(recorded.iter().all(|p| p.declared && p.shown));
    assert_eq!(
        recorded[0].help.as_deref(),
        Some("Start Discord; H7 tries again every 30 s.")
    );
}

#[test]
fn an_undeclared_code_still_shows_and_is_said_once() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "undeclared");
    let texts: Vec<&str> = said.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(texts[0], "pipe/gone: the pipe went away");
    assert_eq!(texts.last().unwrap(), &"pipe/gone: again");
    if cfg!(debug_assertions) {
        // A development build: the missing declaration is said, once.
        assert_eq!(texts.len(), 3, "{said:?}");
        assert!(
            texts[1].starts_with("h7/undeclared_code: pipe raised pipe/gone"),
            "{said:?}"
        );
        assert!(texts[1].contains("[errors.gone]"), "{said:?}");
    } else {
        assert_eq!(texts.len(), 2, "{said:?}");
    }
    assert!(scripts.problems("pipe").iter().all(|p| !p.declared));
}

#[test]
fn a_plugin_without_a_manifest_has_no_catalog_and_no_undeclared_notice() {
    let world = World::new(None);
    let mut scripts = world.scripts();
    assert_eq!(
        run(&mut scripts, "undeclared")
            .into_iter()
            .map(|(t, _)| t)
            .collect::<Vec<_>>(),
        ["pipe/gone: the pipe went away", "pipe/gone: again"]
    );
    assert_eq!(
        run(&mut scripts, "prefixed"),
        [("pipe/quiet: pipe/quiet".to_string(), Level::Warn)]
    );
}

#[test]
fn fail_shows_the_problem_and_raises_it() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "fail");
    assert_eq!(said.len(), 2, "{said:?}");
    assert_eq!(
        said[0].0,
        "pipe/no_client: Slack is not running. Start Slack; H7 tries again every 30 s."
    );
    assert_eq!(
        said[1].0,
        "false pipe/no_client pipe/no_client: Slack is not running."
    );
    // Not caught: the command fails with it, shown once.
    assert_eq!(
        run(&mut scripts, "uncaught"),
        [("pipe/quiet: Nothing to say.".to_string(), Level::Info)]
    );
}

#[test]
fn a_plugin_cannot_raise_anothers_code() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "other");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.starts_with("false "), "{said:?}");
    assert!(said[0].0.contains("h7/bad_argument"), "{said:?}");
    assert!(scripts.problems("pipe").is_empty());
}

#[test]
fn a_flood_of_problems_is_held_back_but_recorded() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "flood");
    assert_eq!(said.len(), h7_lua::PROBLEMS_SHOWN, "{said:?}");
    let recorded = scripts.problems("pipe");
    assert_eq!(recorded.len(), 8);
    assert_eq!(
        recorded.iter().filter(|p| p.shown).count(),
        h7_lua::PROBLEMS_SHOWN
    );
    // The limit is shared with h7.fail, and lasts across a reload.
    let init = world.home.join("scripts").join("pipe").join("init.luau");
    fs::write(&init, format!("{CODE}\n-- changed\n")).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    (fs::File::options().write(true).open(&init).unwrap())
        .set_modified(later)
        .unwrap();
    assert!(scripts.reload_if_changed());
    notices(&mut scripts);
    let said = run(&mut scripts, "fail");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.starts_with("false pipe/no_client"), "{said:?}");
    assert_eq!(scripts.problems("pipe").len(), 9);
}

/// Undeclared codes count against the same limit as the problems.
#[test]
fn undeclared_notices_share_the_limit() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    let said = run(&mut scripts, "many");
    assert_eq!(said.len(), h7_lua::PROBLEMS_SHOWN, "{said:?}");
    assert_eq!(scripts.problems("pipe").len(), 8);
}

/// An h7.fail held back by the limit is not shown as an error either.
#[test]
fn a_held_back_fail_is_not_shown_as_an_error() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    run(&mut scripts, "flood");
    assert_eq!(run(&mut scripts, "uncaught"), []);
    assert!(!scripts.problems("pipe").last().unwrap().shown);
}

/// A message that is not text does not replace the catalog's.
#[test]
fn a_message_that_is_not_text_keeps_the_catalogs() {
    let world = World::new(Some(MANIFEST));
    let mut scripts = world.scripts();
    assert_eq!(
        run(&mut scripts, "odd"),
        [("pipe/quiet: Nothing to say.".to_string(), Level::Info)]
    );
}
