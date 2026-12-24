//! The v1 runtime's support for H7's plugins: every default plugin is a
//! plugin API v2 one now (the v1 runtime skips them), so what is left is
//! what a user's own v1 script still gets: h7-server's motion bridge for
//! `h7.require("motion")`, and its manifest's settings.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use h7_core::Core;
use h7_lua::{Scripts, Setup, UiPiece};

/// h7-server's v1 modules for plugins the v2 runtime runs.
fn bridges() -> Vec<(&'static str, &'static str)> {
    vec![(
        "motion",
        include_str!("../../h7-server/src/bridges/motion.luau"),
    )]
}

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let dir = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
}

struct World {
    _temp: tempfile::TempDir,
    core: Arc<Core>,
}

impl World {
    fn new(config: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        fs::create_dir_all(&home).unwrap();
        let claude = fake_claude().display().to_string();
        fs::write(
            home.join("config.toml"),
            format!("claude = '{claude}'\n{config}"),
        )
        .unwrap();
        let core = Core::new(
            home,
            temp.path().join("claude"),
            std::sync::Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap();
        World {
            _temp: temp,
            core: Arc::new(core),
        }
    }
}

#[test]
fn plugins_require_motion_for_tokens_presets_and_easings() {
    let world = World::new("");
    let bundled = vec![(
        "probe.luau",
        r#"local motion = h7.require("motion")
           h7.command("probe", "", function(_, ctx)
             local a = motion.anim("pulse", {ms = "slow", ["loop"] = false})
             local s = motion.span("x", "agent", "spinner")
             local tr = motion.transition("dissolve", "generation")
             ctx.notify(table.concat({
               a.kind, a.ms, tostring(a["loop"]), a.to,
               s.anim.kind, s.anim.frames[2],
               tr.kind, tr.ms, tr.ease,
               motion.ease("linear", 0.25), motion.ease("standard", 0), motion.ease("standard", 1),
               string.format("%.2f", motion.ease("standard", 0.5)),
               tostring(motion.reduced),
             }, " "))
           end)"#,
    )];
    let mut scripts = Scripts::load_with(Setup {
        bundled,
        bridges: bridges(),
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.run_command("probe", "", None));
    let UiPiece::Notice { text, .. } = &scripts.take_output()[0].piece else {
        panic!("no notice")
    };
    assert_eq!(
        text,
        "pulse 480 false gold spin ⠙ dissolve 330 standard 0.25 0 1 0.78 false"
    );
}

/// A v1 plugin's manifest with settings gives it its `h7.settings`.
#[test]
fn the_harness_reads_the_bundled_manifests() {
    let speed = h7_manifest::parse(
        "schema = 2\nname = \"motion\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[settings.speed]\ntype = \"int\"\ndefault = 3\ntitle = \"Speed\"\n",
        "plugin.toml",
    )
    .unwrap();
    let world = World::new("[plugins.motion]\nspeed = 7\n");
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![(
            "motion.luau",
            "h7.command('speed', 'x', function(_, ctx) ctx.notify(tostring(h7.settings.speed)) end)",
        )],
        manifests: vec![("motion".into(), speed)],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.run_command("speed", "", None));
    let out = scripts.take_output();
    assert!(
        out.iter()
            .any(|ui| matches!(&ui.piece, UiPiece::Notice { text, .. } if text == "7")),
        "{out:?}"
    );
}
