//! The registry's discord plugin: what it shows on Discord for a session,
//! by the privacy settings, sent only when it changes. A fake presence
//! stands in for Discord.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{Activity, PresenceAccess, Scripts, SessionInfo, Setup, UiPiece};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe.parent().and_then(|d| d.parent()).expect("target dir");
    let path = dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

fn plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/discord")
}

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    session: Session,
    core: Arc<Core>,
    shown: Arc<Mutex<Vec<Option<Activity>>>>,
    record: Arc<Mutex<SessionInfo>>,
}

impl World {
    fn new(discord: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts").join("discord");
        fs::create_dir_all(&scripts).unwrap();
        for entry in fs::read_dir(plugin()).unwrap() {
            let path = entry.unwrap().path();
            fs::copy(&path, scripts.join(path.file_name().unwrap())).unwrap();
        }
        let fake = fake_claude().to_string_lossy().replace('\\', "\\\\");
        fs::write(
            home.join("config.toml"),
            format!("claude = \"{fake}\"\n\n[discord]\n{discord}\n"),
        )
        .unwrap();
        let chat = temp.path().join("secret-project");
        fs::create_dir_all(&chat).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures/text.jsonl");
        fs::copy(fixture, chat.join("fake-claude.jsonl")).unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        let session = core.open(Open::New(chat.clone())).unwrap();
        let record = SessionInfo {
            session_id: "s1".into(),
            rev: 1,
            chat_id: None,
            aliases: Vec::new(),
            title: "Fix the payroll leak".into(),
            name: None,
            pinned: false,
            cwd: session.status().cwd.to_string_lossy().into_owned(),
            model: Some("claude-opus-4-5".into()),
            mode: "default".into(),
            effort: None,
            busy: false,
            waiting: false,
            attached_clients: 1,
            background: None,
        };
        World {
            _temp: temp,
            home,
            session,
            core,
            shown: Arc::default(),
            record: Arc::new(Mutex::new(record)),
        }
    }

    fn scripts(&self) -> Scripts {
        let (shown, record) = (Arc::clone(&self.shown), Arc::clone(&self.record));
        Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(move || vec![record.lock().unwrap().clone()])),
            presence: Some(PresenceAccess {
                allowed: Arc::new(|p: &str| p == "discord"),
                allow: Arc::new(|_: &str| {}),
                set: Arc::new(move |a| shown.lock().unwrap().push(a)),
                status: Arc::new(|| ("connected".into(), "connected to Discord".into())),
            }),
            ..Setup::default()
        })
    }

    fn shown(&self) -> Vec<Activity> {
        (self.shown.lock().unwrap().iter())
            .map(|a| a.clone().expect("an activity, not a clear"))
            .collect()
    }
}

fn errors(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts
        .take_output()
        .into_iter()
        .map(|u| u.piece)
        .filter(|p| matches!(p, UiPiece::Notice { .. }))
        .collect()
}

fn opened() -> serde_json::Value {
    serde_json::json!({"kind": "opened", "cwd": "x"})
}

#[test]
fn by_default_it_shows_neither_the_title_nor_the_folder_but_the_model() {
    let world = World::new("");
    let mut scripts = world.scripts();
    scripts.dispatch(&opened(), Some(&world.session));
    assert_eq!(errors(&mut scripts), []);
    let shown = world.shown();
    assert_eq!(shown.len(), 1, "{shown:?}");
    let a = &shown[0];
    assert_eq!(a.details.as_deref(), Some("Idle"));
    assert_eq!(a.state, None);
    assert_eq!(a.large_image.as_deref(), Some("h7"));
    assert_eq!(a.large_text.as_deref(), Some("h7.dev · Opus"));
    // No model art unless the app has it.
    assert_eq!(a.small_image, None);
    assert!(a.start.is_some());
    let text = format!("{shown:?}");
    assert!(!text.contains("payroll"), "{text}");
    assert!(!text.contains("secret-project"), "{text}");
}

#[test]
fn the_privacy_settings_choose_what_shows() {
    let world = World::new(
        "show_title = true\nshow_folder = true\nshow_model = false\nmodel_images = [\"opus\"]",
    );
    let mut scripts = world.scripts();
    scripts.dispatch(&opened(), Some(&world.session));
    let a = &world.shown()[0];
    assert_eq!(
        a.details.as_deref(),
        Some("Fix the payroll leak · secret-project")
    );
    assert_eq!(a.large_text.as_deref(), Some("h7.dev"));
    assert_eq!(a.small_image, None);

    let world = World::new("model_images = [\"opus\", \"sonnet\"]");
    let mut scripts = world.scripts();
    scripts.dispatch(&opened(), Some(&world.session));
    let a = &world.shown()[0];
    assert_eq!(a.small_image.as_deref(), Some("opus"));
    assert_eq!(a.small_text.as_deref(), Some("Opus"));
}

#[test]
fn it_says_working_or_waiting_and_sends_only_what_changed() {
    let world = World::new("");
    let mut scripts = world.scripts();
    scripts.dispatch(&opened(), Some(&world.session));
    // The same again: nothing new is sent.
    scripts.dispatch(&opened(), Some(&world.session));
    assert_eq!(world.shown().len(), 1);

    world.record.lock().unwrap().busy = true;
    let user = serde_json::json!({"kind": "user", "text": "go"});
    scripts.dispatch(&user, Some(&world.session));
    let shown = world.shown();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert_eq!(shown[1].details.as_deref(), Some("In a chat"));
    assert_eq!(shown[1].state.as_deref(), Some("Working"));

    world.record.lock().unwrap().waiting = true;
    let status = serde_json::json!({"kind": "approval_needed"});
    scripts.dispatch(&status, Some(&world.session));
    let shown = world.shown();
    assert_eq!(shown[2].state.as_deref(), Some("Waiting for approval"));
    assert_eq!(errors(&mut scripts), []);
}
