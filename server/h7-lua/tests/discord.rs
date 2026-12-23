//! The registry's discord plugin: one card for every thread H7 holds,
//! drawn from `h7.sessions()` by the privacy settings, and taken away when
//! no window is open and nothing works. A fake presence stands in for
//! Discord.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{Activity, PresenceAccess, Scripts, SessionInfo, Setup, UiPiece};
use serde_json::json;

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe
        .ancestors()
        .find(|d| {
            d.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX))
                .is_file()
        })
        .expect("fake-claude is not built: run `cargo build -p fake-claude`");
    let path = dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

fn plugin() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/discord")
}

struct World {
    _temp: tempfile::TempDir,
    home: PathBuf,
    session: Session,
    core: Arc<Core>,
    /// What the plugin set (`None`: a clear), in order.
    shown: Arc<Mutex<Vec<Option<Activity>>>>,
    /// What `h7.sessions()` lists.
    sessions: Arc<Mutex<Vec<SessionInfo>>>,
    cwd: String,
}

impl World {
    fn new(discord: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts").join("discord");
        fs::create_dir_all(&scripts).unwrap();
        // Its files: its tests/ folder is for `h7 plugin test`.
        for entry in fs::read_dir(plugin()).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                continue;
            }
            fs::copy(&path, scripts.join(path.file_name().unwrap())).unwrap();
        }
        let fake = fake_claude().to_string_lossy().replace('\\', "\\\\");
        fs::write(
            home.join("config.toml"),
            format!("claude = \"{fake}\"\n\n[plugins.discord]\n{discord}\n"),
        )
        .unwrap();
        let chat = temp.path().join("secret-project");
        fs::create_dir_all(&chat).unwrap();
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../h7-claude/tests/fixtures/text.jsonl");
        fs::copy(fixture, chat.join("fake-claude.jsonl")).unwrap();
        let core = Arc::new(
            Core::new(
                home.clone(),
                temp.path().join("claude"),
                std::sync::Arc::new(h7_claude::ClaudeOnly),
            )
            .unwrap(),
        );
        let session = core.open(Open::New(chat.clone())).unwrap();
        let cwd = session.status().cwd.to_string_lossy().into_owned();
        World {
            _temp: temp,
            home,
            session,
            core,
            shown: Arc::default(),
            sessions: Arc::default(),
            cwd,
        }
    }

    /// A session in the chat's folder, shown in `attached` windows.
    fn info(&self, id: &str, attached: u32) -> SessionInfo {
        SessionInfo {
            session_id: id.into(),
            rev: 1,
            title: "Fix the payroll leak".into(),
            name: Some("Fix the payroll leak".into()),
            cwd: self.cwd.clone(),
            model: Some("claude-opus-4-5".into()),
            mode: "default".into(),
            since_ms: Some(1_700_000_000_000),
            attached_clients: attached,
            ..SessionInfo::default()
        }
    }

    fn set_sessions(&self, list: Vec<SessionInfo>) {
        *self.sessions.lock().unwrap() = list;
    }

    fn scripts(&self) -> Scripts {
        let (shown, sessions) = (Arc::clone(&self.shown), Arc::clone(&self.sessions));
        Scripts::load_with(Setup {
            dirs: vec![self.home.join("scripts")],
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(move || sessions.lock().unwrap().clone())),
            presence: Some(PresenceAccess {
                allowed: Arc::new(|p: &h7_lua::PluginId| p.name == "discord"),
                allow: Arc::new(|_: &h7_lua::PluginId| {}),
                set: Arc::new(move |a| shown.lock().unwrap().push(a)),
                status: Arc::new(|| ("connected".into(), "connected to Discord".into())),
                // As H7's Discord provider: 1 to 20 digits.
                check_app_id: Arc::new(|id: &str| {
                    (id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()))
                        .then_some(())
                        .ok_or_else(|| "must be 1 to 20 digits".to_string())
                }),
            }),
            ..Setup::default()
        })
    }

    fn event(&self, scripts: &mut Scripts, kind: &str) {
        scripts.dispatch(&json!({"kind": kind}), Some(&self.session));
        assert_eq!(errors(scripts), []);
    }

    fn sent(&self) -> usize {
        self.shown.lock().unwrap().len()
    }

    /// What shows now.
    fn last(&self) -> Option<Activity> {
        (self.shown.lock().unwrap().last().cloned()).expect("something was sent")
    }

    fn card(&self) -> Activity {
        self.last().expect("an activity, not a clear")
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

#[test]
fn by_default_it_shows_neither_the_title_nor_the_folder_but_the_model() {
    let world = World::new("");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    let a = world.card();
    assert_eq!(a.details.as_deref(), Some("Coding with Claude"));
    assert_eq!(a.state.as_deref(), Some("Idle"));
    assert_eq!(a.large_image.as_deref(), Some("h7"));
    assert_eq!(a.large_text.as_deref(), Some("h7.dev · Opus"));
    // No model art unless the app has it.
    assert_eq!(a.small_image, None);
    // The timer runs from when the session's state began.
    assert_eq!(a.start, Some(1_700_000_000));
    let text = format!("{a:?}");
    assert!(!text.contains("payroll"), "{text}");
    assert!(!text.contains("secret-project"), "{text}");
}

#[test]
fn the_privacy_settings_choose_what_shows() {
    let world = World::new(
        "show_title = true\nshow_folder = true\nshow_model = false\nmodel_images = [\"opus\"]",
    );
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    let a = world.card();
    assert_eq!(
        a.details.as_deref(),
        Some("Working on Fix the payroll leak · secret-project")
    );
    assert_eq!(a.large_text.as_deref(), Some("h7.dev"));
    assert_eq!(a.small_image, None);

    let world = World::new("model_images = [\"opus\", \"sonnet\"]");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    let a = world.card();
    assert_eq!(a.small_image.as_deref(), Some("opus"));
    assert_eq!(a.small_text.as_deref(), Some("Opus"));
}

/// The app id is the plugin's `client_id` setting: core reads no plugin
/// setting for it. Empty: H7's own. A number and spaces around the id
/// work, as they did when the server read it.
#[test]
fn the_client_id_setting_is_the_app_id_the_card_is_shown_with() {
    let valid = [
        ("", None),
        ("client_id = \"\"", None),
        ("client_id = \"1234\"", Some("1234")),
        ("client_id = 5678", Some("5678")),
        ("client_id = \" 1234 \"", Some("1234")),
        // Unicode spaces went too when the server trimmed the id.
        ("client_id = \"\\u00A01234\\u3000\"", Some("1234")),
        ("client_id = \"\\u2009\\u00851234\\uFEFF \"", Some("1234")),
        (
            "client_id = \"12345678901234567890\"",
            Some("12345678901234567890"),
        ),
    ];
    // Not an app id: the setting is invalid, and H7's own is used.
    let invalid = [
        "client_id = \"12a\"",
        "client_id = \"123456789012345678901\"",
        "client_id = \"12\\u00A034\"",
    ];
    for (config, app_id, bad) in
        (valid.iter().map(|&(c, a)| (c, a, false))).chain(invalid.iter().map(|&c| (c, None, true)))
    {
        let world = World::new(config);
        let mut scripts = world.scripts();
        let notes = format!("{:?}", errors(&mut scripts));
        assert_eq!(notes.contains("setting_invalid"), bad, "{config}: {notes}");
        world.set_sessions(vec![world.info("s1", 1)]);
        world.event(&mut scripts, "attached");
        assert_eq!(world.card().app_id.as_deref(), app_id, "{config}");
    }
}

/// The old `[discord] client_id` still counts when [plugins.discord] sets
/// none, and [plugins.discord] wins over it.
#[test]
fn the_old_discord_client_id_is_read_when_the_new_table_sets_none() {
    for (own, app_id) in [("", "5678"), ("client_id = 42", "42")] {
        let world = World::new(own);
        let config = world.home.join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{text}\n[discord]\nclient_id = 5678\n")).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        (fs::File::options().write(true).open(&config).unwrap())
            .set_modified(later)
            .unwrap();
        let mut scripts = world.scripts();
        let notes = format!("{:?}", errors(&mut scripts));
        assert_eq!(
            notes.contains("client_id is read from [discord]"),
            own.is_empty(),
            "{notes}"
        );
        world.set_sessions(vec![world.info("s1", 1)]);
        world.event(&mut scripts, "attached");
        assert_eq!(world.card().app_id.as_deref(), Some(app_id), "{own}");
    }
}

/// The settings live under [plugins.discord] now; the old [discord]
/// still counts for a key the new table does not set, with a note.
#[test]
fn the_settings_are_read_from_plugins_discord_first() {
    let world = World::new("show_title = false\nshow_model = false");
    let config = world.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}\n[discord]\nshow_title = true\nshow_folder = true\n"),
    )
    .unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
    (fs::File::options().write(true).open(&config).unwrap())
        .set_modified(later)
        .unwrap();
    let mut scripts = world.scripts();
    let notes = format!("{:?}", errors(&mut scripts));
    assert!(
        notes.contains("h7/legacy_setting: show_folder is read from [discord]")
            && !notes.contains("show_title is read"),
        "{notes}"
    );
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    let a = world.card();
    // The title is off (new table), the folder on (old table).
    assert_eq!(a.details.as_deref(), Some("Working on secret-project"));
    assert_eq!(a.large_text.as_deref(), Some("h7.dev"));
}

// An unnamed chat's title is its first message (an agent's whole task):
// show_title shows names only.
#[test]
fn show_title_never_shows_a_chats_first_message() {
    let world = World::new("show_title = true");
    let mut scripts = world.scripts();
    let info = SessionInfo {
        title: "my salary is 90k, fix the payroll leak".into(),
        name: None,
        ..world.info("s1", 1)
    };
    world.set_sessions(vec![info]);
    world.event(&mut scripts, "attached");
    let a = world.card();
    assert_eq!(a.details.as_deref(), Some("Coding with Claude"));
    assert!(!format!("{a:?}").contains("salary"));
}

#[test]
fn a_thread_opening_sends_nothing_until_a_window_shows_it() {
    let world = World::new("");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 0)]);
    world.event(&mut scripts, "opened");
    assert_eq!(
        world.sent(),
        0,
        "no Idle card for a thread that only opened"
    );
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    assert_eq!(world.card().state.as_deref(), Some("Idle"));
}

// After an update (0.3.0 to 0.3.1, say) H7 reloads the plugin and sends
// `opened` again for each thread. An idle thread a window shows is drawn
// anew then, with the new plugin's app id, not left under H7's app until
// the next event.
#[test]
fn an_idle_window_is_drawn_again_when_the_plugin_reloads() {
    let world = World::new("client_id = \"1234\"");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "opened");
    let card = world.card();
    assert_eq!(card.state.as_deref(), Some("Idle"));
    assert_eq!(card.app_id.as_deref(), Some("1234"));
}

#[test]
fn it_says_what_runs_and_waits_and_counts_the_other_threads() {
    let world = World::new("");
    let mut scripts = world.scripts();
    let mut mine = world.info("s1", 1);
    world.set_sessions(vec![mine.clone()]);
    world.event(&mut scripts, "attached");

    mine.busy = true;
    mine.since_ms = Some(1_700_000_100_000);
    world.set_sessions(vec![mine.clone()]);
    world.event(&mut scripts, "user");
    assert_eq!(world.card().state.as_deref(), Some("Working"));
    assert_eq!(world.card().start, Some(1_700_000_100));

    mine.action = Some("Run cargo test --workspace".into());
    world.set_sessions(vec![mine.clone()]);
    world.event(&mut scripts, "tool_call");
    assert_eq!(world.card().state.as_deref(), Some("Running Bash"));

    // A background agent at work, in no window: counted, not shown.
    let mut agent = world.info("s2", 0);
    agent.busy = true;
    agent.action = Some("Edit src/lib.rs".into());
    agent.since_ms = Some(1_700_000_050_000);
    world.set_sessions(vec![mine.clone(), agent.clone()]);
    world.event(&mut scripts, "tool_call");
    assert_eq!(
        world.card().state.as_deref(),
        Some("Running Bash · 1 agent")
    );
    assert_eq!(world.card().start, Some(1_700_000_100));

    // It waits for an answer: that comes first, wherever it is.
    agent.waiting = true;
    world.set_sessions(vec![mine.clone(), agent.clone()]);
    world.event(&mut scripts, "approval_needed");
    assert_eq!(
        world.card().state.as_deref(),
        Some("Waiting for you · 1 agent")
    );

    // My turn ends; the agent still waits.
    mine.busy = false;
    mine.action = None;
    world.set_sessions(vec![mine.clone(), agent.clone()]);
    world.event(&mut scripts, "turn_ended");
    assert_eq!(world.card().state.as_deref(), Some("Waiting for you"));
}

#[test]
fn show_action_names_the_command() {
    let world = World::new("show_action = true");
    let mut scripts = world.scripts();
    let mut mine = world.info("s1", 1);
    mine.busy = true;
    mine.action = Some("Run cargo test".into());
    world.set_sessions(vec![mine.clone()]);
    world.event(&mut scripts, "tool_call");
    assert_eq!(world.card().state.as_deref(), Some("Running cargo"));
    // Only the file's name, the program's, and never a URL or a search:
    // the card is public.
    for (action, shown) in [
        ("Edit src/lib.rs", "Edit lib.rs"),
        (r"Read C:\Users\alice\.aws\credentials", "Read credentials"),
        (
            "Run GH_TOKEN=ghp_secret /usr/bin/curl -H 'x: y' https://a",
            "Running curl",
        ),
        // An older H7's word for a command.
        ("Bash cargo build", "Running cargo"),
        ("Fetch https://example.com/?token=abc", "Running Fetch"),
        ("Search 'password' in src", "Running Search"),
    ] {
        mine.action = Some(action.into());
        world.set_sessions(vec![mine.clone()]);
        world.event(&mut scripts, "tool_call");
        assert_eq!(world.card().state.as_deref(), Some(shown), "{action}");
    }
}

#[test]
fn an_event_from_another_thread_never_hides_the_one_at_work() {
    let world = World::new("");
    let mut scripts = world.scripts();
    let mut working = world.info("s1", 1);
    working.busy = true;
    // A new idle thread in the same folder, with no chat id yet.
    let idle = world.info("s2", 1);
    world.set_sessions(vec![working.clone(), idle.clone()]);
    world.event(&mut scripts, "turn_ended");
    world.event(&mut scripts, "attached");
    assert_eq!(world.card().state.as_deref(), Some("Working"));
    // The idle thread alone says Idle: it borrows nothing from others.
    world.set_sessions(vec![idle]);
    world.event(&mut scripts, "detached");
    assert_eq!(world.card().state.as_deref(), Some("Idle"));
}

#[test]
fn the_card_goes_when_no_window_is_open_and_nothing_works() {
    let world = World::new("");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    assert!(world.last().is_some());
    world.set_sessions(vec![world.info("s1", 0)]);
    world.event(&mut scripts, "detached");
    assert_eq!(world.last(), None);

    // A background agent at work keeps it.
    let mut agent = world.info("s2", 0);
    agent.busy = true;
    world.set_sessions(vec![agent]);
    world.event(&mut scripts, "user");
    assert_eq!(world.card().state.as_deref(), Some("Working"));
    world.set_sessions(Vec::new());
    world.event(&mut scripts, "closed");
    assert_eq!(world.last(), None);

    // A thread a window closed goes the same way.
    world.set_sessions(vec![world.info("s3", 1)]);
    world.event(&mut scripts, "attached");
    assert!(world.last().is_some());
    world.set_sessions(Vec::new());
    world.event(&mut scripts, "closed");
    assert_eq!(world.last(), None);
}

/// Turning show_title off hides the name at once, not at the next event.
#[test]
fn turning_a_privacy_setting_off_hides_it_at_once() {
    let world = World::new("show_title = true");
    let mut scripts = world.scripts();
    world.set_sessions(vec![world.info("s1", 1)]);
    world.event(&mut scripts, "attached");
    assert!(world.card().details.unwrap().contains("payroll"));
    let fake = fake_claude().to_string_lossy().replace('\\', "\\\\");
    // A different length than before, so the change shows whatever the
    // file system's clock.
    fs::write(
        world.home.join("config.toml"),
        format!("claude = \"{fake}\"\n\n[plugins.discord]\nshow_title = false\n# off now\n"),
    )
    .unwrap();
    let sent = world.sent();
    for _ in 0..50 {
        if scripts.settings_pending() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    scripts.settings_if_changed();
    assert_eq!(errors(&mut scripts), []);
    assert!(world.sent() > sent, "a new card");
    let details = world.card().details.unwrap_or_default();
    assert!(!details.contains("payroll"), "{details}");
}
