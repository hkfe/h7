//! H7's default plugins (`plugins/<name>/init.luau`), loaded from
//! their files.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use h7_core::{Approval, Core, Event as CoreEvent, Open, Session, Update};
use h7_lua::{Scripts, SessionInfo, Setup, Size, UiPiece};
use h7_protocol::{AnimKind, Span, Style, Transition, TransitionKind};

// motion, themes, chats, models, git, thinking and autotitle are v2
// plugins: the v1 runtime skips them, and the plugins that still
// `h7.require("motion")` get h7-server's bridge, as the server gives it.
const NAMES: &[&str] = &["working.luau", "saver.luau"];

/// h7-server's v1 modules for plugins the v2 runtime runs.
fn bridges() -> Vec<(&'static str, &'static str)> {
    vec![(
        "motion",
        include_str!("../../h7-server/src/bridges/motion.luau"),
    )]
}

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
            bridges: bridges(),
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

fn plain(line: &[Span]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

fn size() -> Size {
    Size {
        columns: 60,
        rows: 12,
    }
}

#[test]
fn the_bundled_scripts_keep_only_the_screensavers_key() {
    // The theme and the motion spec come from the v2 themes and motion:
    // no v1 script sets them.
    let scripts = World::new("").scripts();
    let lasting: Vec<UiPiece> = scripts.lasting().into_iter().map(|u| u.piece).collect();
    for piece in &lasting {
        match piece {
            UiPiece::Theme { name, colors } => {
                assert!(name.is_empty() && colors.is_empty(), "{piece:?}")
            }
            UiPiece::Motion {
                tokens, presets, ..
            } => {
                assert!(tokens.is_empty() && presets.is_empty(), "{piece:?}")
            }
            _ => {}
        }
    }
    let Some(UiPiece::Keys { bindings }) =
        lasting.iter().find(|p| matches!(p, UiPiece::Keys { .. }))
    else {
        panic!("no keys: {lasting:?}");
    };
    let keys: Vec<(&str, Option<u64>)> = bindings
        .iter()
        .map(|b| (b.key.as_str(), b.after_ms))
        .collect();
    // The agents plugin's ctrl+b and ctrl+t are the plugin API v2's now.
    assert_eq!(keys, [("idle", Some(300000))]);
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

#[test]
fn the_screensaver_fills_the_window_and_moves() {
    let mut scripts = World::new("").scripts();
    assert!(scripts.key("idle", None, size()));
    let output = scripts.take_output();
    let UiPiece::Screen {
        key,
        lines,
        tick_ms,
        ..
    } = &output[0].piece
    else {
        panic!("no screen: {output:?}");
    };
    assert_eq!((key.as_str(), *tick_ms), ("saver", Some(330)));
    // The TUI dissolves each generation into the next, over a generation.
    let UiPiece::Screen { transition, .. } = &output[0].piece else {
        unreachable!()
    };
    assert_eq!(
        transition.as_ref(),
        Some(&Transition {
            kind: TransitionKind::Dissolve,
            ms: 330,
            ease: Some("linear".into()),
            first_only: None,
        })
    );
    assert_eq!(lines.len(), 12);
    for line in lines {
        let row = plain(line);
        assert_eq!(row.chars().count(), 60, "{row:?}");
        assert!(row.chars().all(|c| c == ' '
            || ('\u{2800}'..='\u{28ff}').contains(&c)
            || "*h7·sessionrunigwatyk 0123456789".contains(c)));
    }
    let caption = "* h7 · 3 sessions · 1 running · 1 waiting · any key";
    let middle = plain(&lines[6]);
    let at = middle.find(caption).expect("caption in the middle row");
    let before = middle[..at].chars().count();
    assert!(before.abs_diff(60 - before - caption.chars().count()) <= 1);
    assert!(middle[..at].ends_with("   "));
    let first = lines.clone();
    assert!(scripts.view_key("saver", "tick", None, size()));
    let UiPiece::Screen { lines, .. } = &scripts.take_output()[0].piece else {
        panic!("no next generation");
    };
    assert_ne!(*lines, first, "a generation changes the dots");
    assert!(scripts.view_key("saver", "x", None, size()));
    assert_eq!(
        scripts.take_output()[0].piece,
        UiPiece::Close {
            key: "saver".into()
        }
    );
}

// A big window costs no more than 120 by 40 characters of Life: the
// rest repeats them.
#[test]
fn the_screensaver_works_out_at_most_120_by_40_and_repeats_it() {
    let mut scripts = World::new("").scripts();
    let big = Size {
        columns: 400,
        rows: 120,
    };
    for at in [None, Some("tick")] {
        match at {
            None => assert!(scripts.key("idle", None, big)),
            Some(key) => assert!(scripts.view_key("saver", key, None, big)),
        }
        let output = scripts.take_output();
        let UiPiece::Screen { lines, .. } = &output[0].piece else {
            panic!("no screen: {output:?}");
        };
        assert_eq!(lines.len(), 120);
        let rows: Vec<Vec<char>> = lines.iter().map(|l| plain(l).chars().collect()).collect();
        assert!(rows.iter().all(|r| r.len() == 400));
        // Away from the caption (rows 59 to 61): down every 40, across
        // every 120.
        for r in (40..120).filter(|r| !(59..=61).contains(r)) {
            assert_eq!(rows[r], rows[r % 40], "row {r}");
        }
        for (r, row) in rows.iter().enumerate().take(40) {
            for (c, (a, b)) in row.iter().zip(&row[120..]).enumerate() {
                assert_eq!(a, b, "row {r} column {c}");
            }
        }
        assert!(rows.iter().flatten().any(|c| *c != ' '), "no dots");
    }
}

// parity: P-MOTION-03
// The caption's star is sparkle's old effect, the motion `twinkle`
// preset (status's `✓ N done` has it too: h7-server tests/agents.rs);
// under reduced motion it is a still `*`.
#[test]
fn the_screensavers_star_twinkles_unless_motion_is_reduced() {
    for (config, twinkles) in [("", true), ("[motion]\nreduced = true\n", false)] {
        let mut scripts = World::new(config).scripts();
        assert!(scripts.key("idle", None, size()));
        let UiPiece::Screen { lines, .. } = &scripts.take_output()[0].piece else {
            panic!("no screen");
        };
        let star = (lines[6].iter())
            .find(|s| s.text == "*")
            .unwrap_or_else(|| panic!("no star in {:?}", plain(&lines[6])));
        let style = star.style.as_ref().expect("a styled star");
        assert_eq!(style.fg.as_deref(), Some("gold"));
        let anim = style.anim.as_ref();
        assert_eq!(anim.is_some(), twinkles, "{config:?}: {anim:?}");
        if let Some(anim) = anim {
            assert_eq!(anim.kind, Some(AnimKind::Spin));
            let frames: Vec<&str> = (anim.frames.iter().flatten()).map(String::as_str).collect();
            assert_eq!(frames, ["·", "+", "×", "*", "×", "+"]);
        }
    }
}

#[test]
fn reduced_motion_holds_the_screensaver_still() {
    let mut scripts = World::new("[motion]\nreduced = true\n").scripts();
    assert!(scripts.key("idle", None, size()));
    let UiPiece::Screen { tick_ms, .. } = &scripts.take_output()[0].piece else {
        panic!("no screen");
    };
    assert_eq!(*tick_ms, None);
}

/// The working words the bundled scripts keep for clients.
fn words_piece(scripts: &Scripts) -> (Vec<String>, Option<u64>, Option<Style>) {
    scripts
        .lasting()
        .into_iter()
        .find_map(|u| match u.piece {
            UiPiece::Words {
                words,
                every_ms,
                style,
            } => Some((words, every_ms, style)),
            _ => None,
        })
        .expect("a words piece")
}

#[test]
fn working_words_take_thinkings_place_and_fade_in() {
    let (words, every_ms, style) = words_piece(&World::new("").scripts());
    assert!(words.len() >= 20, "{words:?}");
    assert!(words.contains(&"Pondering".to_string()));
    assert!(!words.contains(&"Thinking".to_string()));
    assert_eq!(every_ms, Some(4000));
    let anim = style.and_then(|s| s.anim).expect("an anim");
    assert_eq!(anim.kind, Some(AnimKind::Fade));
}

#[test]
fn working_words_come_from_config_toml() {
    // Replaced, then one a turn.
    let config = "[plugins.working]\nwords = [\"Plotting\", \"Scheming\"]\nevery_s = 0\n";
    let (words, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(words, ["Plotting", "Scheming"]);
    assert_eq!(every_ms, None);
    // Below zero, as before: one a turn; and no upper bound.
    let config = "[plugins.working]\nevery_s = -1\n";
    let (_, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(every_ms, None);
    let config = "[plugins.working]\nevery_s = 7200\n";
    let (_, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(every_ms, Some(7_200_000));
    // Extended, every 2.5s.
    let config = "[plugins.working]\nextra_words = [\"Yak-shaving\"]\nevery_s = 2.5\n";
    let (words, every_ms, _) = words_piece(&World::new(config).scripts());
    assert_eq!(words.last().map(String::as_str), Some("Yak-shaving"));
    assert!(words.contains(&"Pondering".to_string()));
    assert_eq!(every_ms, Some(2500));
    // One word for a list; the old [working] table still counts.
    let config = "[working]\nwords = \"Plotting\"\n";
    let world = World::new(config);
    let mut scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        bridges: bridges(),
        manifests: manifests(),
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let notes = format!("{:?}", scripts.take_output());
    assert!(
        notes.contains("h7/legacy_setting: words is read from [working]"),
        "{notes}"
    );
    let (words, every_ms, _) = words_piece(&scripts);
    assert_eq!(words, ["Plotting"]);
    assert_eq!(every_ms, Some(4000));
}

#[test]
fn without_the_working_plugin_the_client_keeps_its_own_word() {
    let world = World::new("");
    let scripts = Scripts::load_with(Setup {
        bundled: bundled(),
        bridges: bridges(),
        manifests: manifests(),
        disabled: vec!["working".into()],
        core: Some(Arc::clone(&world.core)),
        ..Setup::default()
    });
    let (words, every_ms, style) = words_piece(&scripts);
    assert!(words.is_empty());
    assert_eq!((every_ms, style), (None, None));
}

/// Every bundled plugin's manifest is read (none fails to parse), and a
/// manifest with settings gives the plugin its `h7.settings`.
#[test]
fn the_harness_reads_the_bundled_manifests() {
    let read = manifests();
    assert!(read.iter().any(|(name, _)| name == "saver"), "{read:?}");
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
