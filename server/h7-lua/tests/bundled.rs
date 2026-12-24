//! H7's default plugins (`plugins/<name>/init.luau`), loaded from
//! their files.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_backend::fake::FakeBackend;
use h7_backend::{Catalog, ModelInfo};
use h7_core::{Approval, Core, Event as CoreEvent, Open, Session, Update};
use h7_lua::{Scripts, SessionInfo, Setup, UiPiece};
use h7_protocol::AnimKind;

const NAMES: &[&str] = &["motion.luau", "themes.luau", "chats.luau", "models.luau"];

fn bundled() -> Vec<(&'static str, &'static str)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    NAMES
        .iter()
        .map(|name| {
            let plugin = name.trim_end_matches(".luau");
            let code = fs::read_to_string(dir.join(plugin).join("init.luau")).unwrap();
            (*name, &*Box::leak(code.into_boxed_str()))
        })
        .collect()
}

/// The manifests of the bundled plugins that have one, read as the
/// registry checker reads them: one that does not parse fails the test.
fn manifests() -> Vec<(String, h7_manifest::Manifest)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    NAMES
        .iter()
        .map(|name| name.trim_end_matches(".luau"))
        .filter(|plugin| dir.join(plugin).join("plugin.toml").is_file())
        .map(|plugin| {
            let manifest = h7_manifest::parse_dir(&dir.join(plugin))
                .unwrap_or_else(|problems| panic!("{plugin}/plugin.toml: {problems:?}"));
            (plugin.to_string(), manifest)
        })
        .collect()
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
    chat: PathBuf,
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
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let core = Core::new(
            home,
            temp.path().join("claude"),
            std::sync::Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap();
        World {
            _temp: temp,
            core: Arc::new(core),
            chat,
        }
    }

    fn scripts(&self) -> Scripts {
        let mut scripts = Scripts::load_with(Setup {
            bundled: bundled(),
            manifests: manifests(),
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(|| {
                let info = |busy, waiting| SessionInfo {
                    session_id: "s".into(),
                    chat_id: None,
                    cwd: "c".into(),
                    model: None,
                    mode: "default".into(),
                    busy,
                    waiting,
                    attached_clients: 1,
                    ..SessionInfo::default()
                };
                vec![info(true, false), info(false, true), info(false, false)]
            })),
            ..Setup::default()
        });
        // Loading shows nothing, not even an error.
        assert_eq!(scripts.take_output(), []);
        scripts
    }

    /// A session that ran `fixture` to the end of its turn, approving what
    /// it asked.
    fn session(&self, fixture: &str) -> Session {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../h7-claude/tests/fixtures")
            .join(fixture);
        self.session_of(&fs::read_to_string(path).unwrap())
    }

    /// A session that ran the stream-json `lines` to the end of its turn.
    fn session_of(&self, lines: &str) -> Session {
        fs::write(self.chat.join("fake-claude.jsonl"), lines).unwrap();
        let session = self.core.open(Open::New(self.chat.clone())).unwrap();
        let updates = session.listen();
        session.send("go").unwrap();
        loop {
            match updates.recv_timeout(Duration::from_secs(10)).unwrap() {
                Update::Event(CoreEvent::ApprovalNeeded { request_id, .. }) => {
                    session.approve(&request_id, Approval::Allow).unwrap();
                }
                Update::Event(CoreEvent::TurnEnded { .. }) => return session,
                _ => {}
            }
        }
    }
}

#[test]
fn the_theme_is_ember() {
    let scripts = World::new("").scripts();
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|u| u.piece).collect();
    let UiPiece::Theme { name, colors } = &lasting[0] else {
        panic!("no theme: {lasting:?}");
    };
    assert_eq!(name, "ember");
    assert_eq!(colors["accent"], "#ff8f40");
    assert_eq!(colors["user_bg"], "#2a1d13");
    assert_eq!(colors["head_bg"], "#3a2214");
    // Tool lines are a step dimmer than the model's text.
    assert_eq!(colors["tool_text"], "#a8a29c");
    assert!(matches!(lasting[1], UiPiece::Motion { .. }));
    let UiPiece::Keys { bindings } = &lasting[2] else {
        panic!("no keys: {lasting:?}");
    };
    // In the plugins' load order, which is not this test's business.
    let mut keys: Vec<(&str, Option<u64>)> = bindings
        .iter()
        .map(|b| (b.key.as_str(), b.after_ms))
        .collect();
    keys.sort();
    // The agents plugin's ctrl+b and ctrl+t, and the saver's idle key, are
    // the plugin API v2's now: the v1 scripts bind none.
    assert_eq!(keys, []);
}

/// The motion piece the bundled scripts keep for clients.
fn motion_piece(scripts: &Scripts) -> UiPiece {
    scripts
        .lasting()
        .into_iter()
        .map(|u| u.piece)
        .find(|p| matches!(p, UiPiece::Motion { .. }))
        .expect("a motion piece")
}

#[test]
fn motion_tells_the_tui_its_tokens_easings_and_presets() {
    let scripts = World::new("").scripts();
    let UiPiece::Motion {
        tokens,
        easings,
        presets,
        reduced,
        fps,
    } = motion_piece(&scripts)
    else {
        unreachable!()
    };
    assert_eq!(
        (tokens["fast"], tokens["normal"], tokens["slow"]),
        (120, 240, 480)
    );
    assert_eq!(easings["standard"], [0.4, 0.0, 0.2, 1.0]);
    assert_eq!(easings["linear"], [0.0, 0.0, 1.0, 1.0]);
    let spinner = &presets["spinner"];
    assert_eq!(spinner.kind, Some(AnimKind::Spin));
    assert_eq!(spinner.ms, Some(80));
    assert_eq!(spinner.frames.as_ref().unwrap()[0], "⠋");
    let sweep = &presets["ember_sweep"];
    assert_eq!(
        (sweep.kind, sweep.ms, sweep.delay_ms),
        (Some(AnimKind::Sweep), Some(2200), Some(3800))
    );
    for name in [
        "flicker",
        "pulse",
        "bead",
        "bead_idle",
        "fade_in",
        "fade_out",
        "tween",
    ] {
        assert!(presets.contains_key(name), "{name}");
    }
    assert!(!reduced);
    assert_eq!(fps, Some(60));
    // `motion.reduced = true` in config.toml.
    let scripts = World::new("[motion]\nreduced = true\n").scripts();
    assert!(matches!(
        motion_piece(&scripts),
        UiPiece::Motion { reduced: true, .. }
    ));
}

#[test]
fn plugins_require_motion_for_tokens_presets_and_easings() {
    let world = World::new("");
    let mut bundled = bundled();
    bundled.push((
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
    ));
    let mut scripts = Scripts::load_with(Setup {
        bundled,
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

// A big window costs no more than 120 by 40 characters of Life: the
// rest repeats them.
#[test]
fn without_motion_the_plugins_that_need_it_say_so_and_the_rest_load() {
    let world = World::new("");
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        manifests: manifests(),
        disabled: vec!["motion".into()],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let notices: Vec<String> = scripts
        .take_output()
        .into_iter()
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    let why = "needs the motion plugin, which is turned off (plugins.disabled in config.toml)";
    // Schema-2 plugins are checked first, then the others as they load.
    let mut notices = notices;
    notices.sort();
    // saver and working, the last v1 scripts that needed it, are plugin
    // API v2 ones now: none is left to say so.
    assert!(notices.is_empty(), "{why}: {notices:?}");
    // The theme still loads.
    assert!(
        scripts
            .lasting()
            .iter()
            .any(|u| matches!(u.piece, UiPiece::Theme { .. }))
    );
}

// Item 10: `/model` asks for the effort after the model; `/model opus
// high` sets both and says when the effort applies.
#[test]
fn model_then_effort_and_both_at_once() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let model_pick = output.last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let output = scripts.take_output();
    let UiPiece::Pick { title, options } = &output.last().unwrap().piece else {
        panic!("no effort pick: {output:?}");
    };
    assert_eq!(title, "effort");
    let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
    // No effort set: the first row keeps the CLI's default, and is where
    // the list starts, so Enter changes nothing.
    assert_eq!(labels, ["default", "low", "medium", "high", "xhigh", "max"]);
    let current: Vec<bool> = options.iter().map(|o| o.current == Some(true)).collect();
    assert_eq!(current, [true, false, false, false, false, false]);
    let effort_pick = output.last().unwrap().ui_id.clone();
    assert!(scripts.reply(&effort_pick, Some(0)));
    assert_eq!(session.status().effort, None);
    assert!(scripts.take_output().is_empty());

    assert!(scripts.run_command("model", "", Some(&session)));
    let model_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let effort_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&effort_pick, Some(4)));
    assert_eq!(session.status().effort.as_deref(), Some("xhigh"));
    let notices: Vec<String> = (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["effort xhigh: from your next message"]);

    // An effort set: the list is the efforts, that one marked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let model_pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&model_pick, Some(0)));
    let output = scripts.take_output();
    let UiPiece::Pick { options, .. } = &output.last().unwrap().piece else {
        panic!("no effort pick: {output:?}");
    };
    let marked: Vec<&str> = (options.iter())
        .filter(|o| o.current == Some(true))
        .map(|o| o.label.as_str())
        .collect();
    assert_eq!(marked, ["xhigh"]);
    // `default` is still there, to leave the effort to the CLI again.
    assert_eq!(options.len(), 6);
    assert_eq!(options[0].label, "default");
    assert!(scripts.reply(&output.last().unwrap().ui_id.clone(), None));

    assert!(scripts.run_command("model", "sonnet low", Some(&session)));
    assert_eq!(session.status().effort.as_deref(), Some("low"));
    // Back to the CLI's own.
    assert!(scripts.run_command("model", "sonnet default", Some(&session)));
    assert_eq!(session.status().effort, None);
    scripts.take_output();
    // The model list dismissed: nothing more is asked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let pick = scripts.take_output().last().unwrap().ui_id.clone();
    assert!(scripts.reply(&pick, None));
    assert!(scripts.take_output().is_empty());

    // A full model id is none of the aliases: picking opus switches to it.
    // (The running CLI answers a switch a moment later.)
    let model_is = |want: &str| {
        (0..250).any(|_| {
            let now = session.status().model.as_deref() == Some(want);
            if !now {
                std::thread::sleep(Duration::from_millis(20));
            }
            now
        })
    };
    assert!(scripts.run_command("model", "claude-opus-5-5", Some(&session)));
    assert!(model_is("claude-opus-5-5"));
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let UiPiece::Pick { options, .. } = &output.last().unwrap().piece else {
        panic!("no model pick: {output:?}");
    };
    assert!(options.iter().all(|o| o.current != Some(true)));
    assert!(scripts.reply(&output.last().unwrap().ui_id.clone(), Some(1)));
    assert!(model_is("opus"), "{:?}", session.status().model);
}

// `/mode` and `/model <model> <effort>` take only names they know: a typo
// would be kept by a chat without a running claude and break its next
// launch. (This chat's claude runs, so a good mode changes when Claude
// confirms it.)
#[test]
fn mode_and_effort_typos_are_refused_and_case_does_not_matter() {
    let world = World::new("");
    let session = world.session("text.jsonl");
    let mut scripts = world.scripts();
    let notices = |scripts: &mut Scripts| -> Vec<String> {
        (scripts.take_output().into_iter())
            .filter_map(|u| match u.piece {
                UiPiece::Notice { text, .. } => Some(text),
                _ => None,
            })
            .collect()
    };
    let mode = session.status().mode;
    assert!(scripts.run_command("mode", "plna", Some(&session)));
    assert_eq!(
        notices(&mut scripts),
        ["mode is one of default, acceptEdits, plan, auto, bypassPermissions"]
    );
    assert_eq!(session.status().mode, mode);
    // Any case: set as `acceptEdits` (Claude confirms it later), no error.
    assert!(scripts.run_command("mode", "AcceptEdits", Some(&session)));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());

    let model = session.status().model;
    assert!(scripts.run_command("model", "sonnet hgih", Some(&session)));
    assert_eq!(
        notices(&mut scripts),
        ["effort is one of default, low, medium, high, xhigh, max, not hgih"]
    );
    assert_eq!(session.status().model, model);
}

/// What a `/model` showed last: its pick's title, labels and descriptions.
fn last_pick(scripts: &mut Scripts) -> Option<(String, Vec<String>, Vec<String>, String)> {
    let output = scripts.take_output();
    let last = output.last()?;
    let UiPiece::Pick { title, options } = &last.piece else {
        return None;
    };
    Some((
        title.clone(),
        options.iter().map(|o| o.label.clone()).collect(),
        options
            .iter()
            .map(|o| o.description.clone().unwrap_or_default())
            .collect(),
        last.ui_id.clone(),
    ))
}

/// A thread on an agent of id `fake` that offers `catalog`.
fn on_agent(world: &World, catalog: Catalog) -> Session {
    let fake = FakeBackend::new("fake").with_catalog(catalog);
    Session::on_backend(Arc::new(fake), world.chat.clone())
}

// `/model` lists the thread's agent's own models (session:catalog()), the
// hidden ones left out, and after one the efforts that model takes; a
// model that takes none is asked none.
#[test]
fn the_model_list_is_the_agents_own() {
    let world = World::new("");
    let model = |id: &str, efforts: &[&str], hidden: bool| ModelInfo {
        id: id.into(),
        name: id.into(),
        description: format!("about {id}"),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        hidden,
        ..ModelInfo::default()
    };
    let session = on_agent(
        &world,
        Catalog {
            models: vec![
                model("big", &["low", "high"], false),
                model("small", &[], false),
                model("secret", &["low"], true),
            ],
            ..Catalog::default()
        },
    );
    let mut scripts = world.scripts();

    assert!(scripts.run_command("model", "", Some(&session)));
    let (title, labels, descriptions, pick) = last_pick(&mut scripts).expect("a model pick");
    assert_eq!(title, "model");
    assert_eq!(labels, ["default", "big", "small"]);
    assert_eq!(descriptions[1], "about big");
    assert!(scripts.reply(&pick, Some(1)));
    assert_eq!(session.status().model.as_deref(), Some("big"));
    let (title, labels, _, pick) = last_pick(&mut scripts).expect("an effort pick");
    assert_eq!(title, "effort");
    assert_eq!(labels, ["default", "low", "high"]);
    assert!(scripts.reply(&pick, Some(2)));
    assert_eq!(session.status().effort.as_deref(), Some("high"));
    scripts.take_output();

    // `small` takes no effort: nothing more is asked.
    assert!(scripts.run_command("model", "", Some(&session)));
    let (_, _, _, pick) = last_pick(&mut scripts).expect("a model pick");
    assert!(scripts.reply(&pick, Some(2)));
    assert_eq!(session.status().model.as_deref(), Some("small"));
    assert!(last_pick(&mut scripts).is_none());

    // A typed effort is checked against the model's own.
    assert!(scripts.run_command("model", "big max", Some(&session)));
    let notices: Vec<String> = (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["effort is one of default, low, high, not max"]);
    assert_eq!(session.status().model.as_deref(), Some("small"));
}

// An agent that lists no models gets no Claude list: `/model` says so,
// and a typed name still sets it.
#[test]
fn an_agent_that_lists_no_models_takes_a_typed_one() {
    let world = World::new("");
    let session = on_agent(&world, Catalog::default());
    let mut scripts = world.scripts();
    assert!(scripts.run_command("model", "", Some(&session)));
    let output = scripts.take_output();
    let notices: Vec<&str> = (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notices, ["fake lists no models: /model <name> sets one"]);
    assert!(
        !output
            .iter()
            .any(|u| matches!(u.piece, UiPiece::Pick { .. }))
    );
    assert!(scripts.run_command("model", "gpt-x", Some(&session)));
    assert_eq!(session.status().model.as_deref(), Some("gpt-x"));
}

/// Every bundled plugin's manifest is read (none fails to parse), and a
/// manifest with settings gives the plugin its `h7.settings`.
#[test]
fn the_harness_reads_the_bundled_manifests() {
    let read = manifests();
    assert!(read.iter().any(|(name, _)| name == "motion"), "{read:?}");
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
