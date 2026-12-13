use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use super::*;

pub fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let dir = exe.parent().and_then(|d| d.parent()).expect("target dir");
    let path = dir.join(format!("fake-claude{}", std::env::consts::EXE_SUFFIX));
    assert!(
        path.exists(),
        "fake-claude is not built: run `cargo test --workspace`"
    );
    path
}

/// A temp world: H7 home configured with fake-claude, an empty Claude
/// folder, and a chat folder replaying `fixture`.
pub struct World {
    pub temp: tempfile::TempDir,
    pub dir: PathBuf,
}

impl World {
    pub fn new(fixture: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let h7 = temp.path().join("h7");
        fs::create_dir_all(&h7).unwrap();
        fs::write(
            h7.join("config.toml"),
            format!("claude = '{}'\n", fake_claude().display()),
        )
        .unwrap();
        let dir = temp.path().join("chat");
        fs::create_dir_all(&dir).unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../h7-claude/tests/fixtures")
            .join(fixture);
        fs::copy(source, dir.join("fake-claude.jsonl")).unwrap();
        World { temp, dir }
    }

    pub fn core(&self) -> Core {
        Core::new(self.temp.path().join("h7"), self.temp.path().join("claude")).unwrap()
    }

    pub fn app(&self) -> App {
        App::new(self.core(), Open::New(self.dir.clone()), self.dir.clone()).unwrap()
    }

    /// A stored Claude chat that ran in the chat folder.
    pub fn stored_chat(&self, id: &str, question: &str) {
        let key: String = self
            .dir
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let project = self.temp.path().join("claude/projects").join(key);
        fs::create_dir_all(&project).unwrap();
        let user = json!({"type": "user", "message": {"role": "user", "content": question}, "cwd": self.dir});
        fs::write(project.join(format!("{id}.jsonl")), format!("{user}\n")).unwrap();
    }

    pub fn logged(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.dir.join("fake-claude.log"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with('{'))
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
}

pub fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

pub fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

pub fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        app.key(key(KeyCode::Char(c)));
    }
}

/// Ticks until `done` holds (10 s at most).
pub fn wait_for(app: &mut App, done: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done(app) {
        assert!(
            Instant::now() < deadline,
            "timed out; items: {:?}",
            app.transcript.items
        );
        app.tick();
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub fn has_text(app: &App, wanted: &str) -> bool {
    app.transcript
        .items
        .iter()
        .any(|i| matches!(i, Item::Assistant { text, done: true } if text == wanted))
}

#[test]
fn enter_sends_the_message_and_the_reply_streams_in() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    type_text(&mut app, "Reply with exactly: pong");
    app.key(key(KeyCode::Enter));
    assert!(app.composer.is_empty());
    wait_for(&mut app, |a| has_text(a, "pong"));
    assert_eq!(
        app.transcript.items[0],
        Item::User("Reply with exactly: pong".into())
    );
}

#[test]
fn shift_enter_makes_a_new_line_and_ctrl_c_clears_then_quits() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    type_text(&mut app, "a");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    type_text(&mut app, "b");
    assert_eq!(app.composer.text(), "a\nb");
    app.key(ctrl('c'));
    assert!(app.composer.is_empty());
    assert!(!app.quit);
    app.key(ctrl('c'));
    assert!(app.quit);
}

#[test]
fn composer_keys_make_new_lines_and_recall_sent_messages() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    type_text(&mut app, "a");
    app.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    type_text(&mut app, "b");
    app.key(ctrl('j'));
    type_text(&mut app, "c");
    assert_eq!(app.composer.text(), "a\nb\nc");
    app.key(key(KeyCode::Enter));
    assert!(app.composer.is_empty());
    wait_for(&mut app, |a| !a.session.status().busy);
    assert_eq!(world.logged()[0]["message"]["content"], "a\nb\nc");
    // Up on an empty input brings the message back; Down leaves it again.
    app.key(key(KeyCode::Up));
    assert_eq!(app.composer.text(), "a\nb\nc");
    app.key(key(KeyCode::Down));
    assert_eq!(app.composer.text(), "");
}

#[test]
fn a_large_paste_shows_as_a_placeholder_and_is_sent_whole() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    let big: String = (1..=40).map(|i| format!("row {i}\n")).collect();
    app.paste(&big);
    assert_eq!(app.composer.text(), "[Pasted 40 lines]");
    type_text(&mut app, " summarize");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.session.status().busy);
    let sent = world.logged()[0]["message"]["content"].clone();
    assert_eq!(sent, format!("{big} summarize").trim_end());
}

#[test]
fn arrow_keys_choose_an_approval_option() {
    let world = World::new("approval_deny.jsonl");
    let mut app = world.app();
    type_text(&mut app, "create a file");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.cards.is_empty());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Down));
    assert_eq!(app.card_choice, 2);
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.session.status().busy);
    assert_eq!(
        world.logged()[1]["response"]["response"]["behavior"],
        "deny"
    );
}

#[test]
fn an_empty_message_is_not_sent() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    type_text(&mut app, "   ");
    app.key(key(KeyCode::Enter));
    assert!(app.transcript.items.is_empty());
    assert!(!app.session.status().running);
}

#[test]
fn y_allows_the_tool_and_the_turn_goes_on() {
    let world = World::new("approval_allow.jsonl");
    let mut app = world.app();
    type_text(&mut app, "create a file");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.cards.is_empty());
    // Typing goes to the card, not the input.
    app.key(key(KeyCode::Char('x')));
    assert!(app.composer.is_empty());
    app.key(key(KeyCode::Char('y')));
    assert!(app.cards.is_empty());
    wait_for(&mut app, |a| !a.session.status().busy);
    assert_eq!(
        world.logged()[1]["response"]["response"]["behavior"],
        "allow"
    );
}

#[test]
fn n_denies_the_tool() {
    let world = World::new("approval_deny.jsonl");
    let mut app = world.app();
    type_text(&mut app, "create a file");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.cards.is_empty());
    app.key(key(KeyCode::Char('n')));
    wait_for(&mut app, |a| !a.session.status().busy);
    assert_eq!(
        world.logged()[1]["response"]["response"]["behavior"],
        "deny"
    );
}

#[test]
fn e_edits_the_input_before_allowing() {
    let world = World::new("approval_allow.jsonl");
    let mut app = world.app();
    type_text(&mut app, "create a file");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.cards.is_empty());
    app.key(key(KeyCode::Char('e')));
    assert!(app.composer.text().contains("\"content\": \"hi\""));
    app.composer
        .set(r#"{"file_path": "x.txt", "content": "edited"}"#);
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.session.status().busy);
    let reply = &world.logged()[1]["response"]["response"];
    assert_eq!(reply["updatedInput"]["content"], "edited");
}

#[test]
fn questions_are_answered_from_the_picker() {
    let world = World::new("ask_user_question.jsonl");
    let mut app = world.app();
    type_text(&mut app, "help me pick");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| !a.cards.is_empty());
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Enter));
    app.key(key(KeyCode::Char(' ')));
    app.key(key(KeyCode::Enter));
    assert!(app.cards.is_empty());
    drop(app);
    let answers = &world.logged()[1]["response"]["response"]["updatedInput"]["answers"];
    assert_eq!(answers["What should the project be?"], "A game");
    assert_eq!(answers["Which tools?"], "plain JS");
}

#[test]
fn the_slash_menu_completes_and_runs_builtins() {
    let world = World::new("text.jsonl");
    let mut app = world.app();
    type_text(&mut app, "/mod");
    let names: Vec<_> = app.menu().unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["model", "mode"]);
    app.key(key(KeyCode::Down));
    app.key(key(KeyCode::Tab));
    assert_eq!(app.composer.text(), "/mode ");
    assert!(app.menu().is_none());
    type_text(&mut app, "plan");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.session.status().mode, "plan");
    assert!(!app.session.status().running);
}

#[test]
fn other_slash_commands_go_to_claude_as_typed() {
    let world = World::new("slash_command.jsonl");
    let mut app = world.app();
    type_text(&mut app, "/h7probe alpha");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| has_text(a, "PROBE-OK alpha"));
    assert_eq!(world.logged()[0]["message"]["content"], "/h7probe alpha");
}

#[test]
fn ctrl_r_opens_the_picker_and_enter_opens_a_chat() {
    let world = World::new("text.jsonl");
    world.stored_chat("chat-1", "Earlier question");
    let mut app = world.app();
    app.key(ctrl('r'));
    let picker = app.picker.as_ref().unwrap();
    assert_eq!(picker.chats[0].title, "Earlier question");
    app.key(key(KeyCode::Enter));
    assert!(app.picker.is_none());
    assert_eq!(app.session.status().session_id.as_deref(), Some("chat-1"));
    assert_eq!(
        app.transcript.items,
        [Item::User("Earlier question".into())]
    );
}

#[test]
fn clear_starts_a_new_chat_and_rename_needs_an_id() {
    let world = World::new("text.jsonl");
    world.stored_chat("chat-1", "Earlier question");
    let mut app = App::new(world.core(), Open::Chat("chat-1".into()), world.dir.clone()).unwrap();
    type_text(&mut app, "/rename Mine");
    app.key(key(KeyCode::Enter));
    assert_eq!(
        app.core.list_chats(Scope::All(world.dir.clone()))[0].title,
        "Mine"
    );
    type_text(&mut app, "/clear");
    app.key(key(KeyCode::Enter));
    assert!(app.transcript.items.is_empty());
    assert_eq!(app.session.status().session_id, None);
}

#[test]
fn script_commands_show_in_the_menu_run_and_set_status() {
    let world = World::new("text.jsonl");
    let scripts = world.temp.path().join("h7/scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        scripts.join("hello.luau"),
        r#"h7.command("hello", "Say hello", function(args, ctx)
               ctx.notify("hello " .. args)
               ctx.status("waved")
             end)
           h7.on("turn_ended", function(event, ctx) ctx.notify("turn done") end)"#,
    )
    .unwrap();
    let mut app = world.app();
    type_text(&mut app, "/hell");
    let entries = app.menu().unwrap();
    assert_eq!(entries[0].name, "hello");
    assert_eq!(entries[0].description, "Say hello");
    assert_eq!(entries[0].tag(), "script · hello.luau");
    type_text(&mut app, "o you");
    app.key(key(KeyCode::Enter));
    assert_eq!(app.transcript.items, [Item::Notice("hello you".into())]);
    assert_eq!(app.scripts.status_segments(), ["waved"]);
    type_text(&mut app, "hi");
    app.key(key(KeyCode::Enter));
    wait_for(&mut app, |a| {
        a.transcript
            .items
            .contains(&Item::Notice("turn done".into()))
    });
}

#[test]
fn a_broken_script_shows_an_error_and_h7_goes_on() {
    let world = World::new("text.jsonl");
    let scripts = world.temp.path().join("h7/scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("bad.luau"), "not lua at all").unwrap();
    let app = world.app();
    assert!(
        matches!(&app.transcript.items[..], [Item::Notice(text)] if text.starts_with("error: script bad.luau"))
    );
}
