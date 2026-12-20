//! `h7.session(id)`, session ids, `h7.with`, `h7.chat`, and the
//! `sessions` permission to drive other threads.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{PluginId, Scripts, SessionInfo, SessionsAccess, Setup, Ui, UiPiece};

fn fake_claude() -> PathBuf {
    let exe = std::env::current_exe().expect("test exe path");
    let name = format!("fake-claude{}", std::env::consts::EXE_SUFFIX);
    exe.ancestors()
        .find(|d| d.join(&name).is_file())
        .expect("fake-claude is not built: run `cargo build -p fake-claude`")
        .join(name)
}

/// Two threads, `s1` (chat `chat-1`) and `s2`, and a third that is closed.
struct World {
    _temp: tempfile::TempDir,
    scripts: PathBuf,
    core: Arc<Core>,
    one: Session,
    two: Session,
    gone: Session,
    /// Who the user let drive other threads.
    allowed: Arc<Mutex<Vec<PluginId>>>,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(
            home.join("config.toml"),
            format!("claude = '{}'\n", fake_claude().display()),
        )
        .unwrap();
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let core = Arc::new(Core::new(home, temp.path().join("claude")).unwrap());
        let open = || core.open(Open::New(chat.clone())).unwrap();
        let (one, two, gone) = (open(), open(), open());
        World {
            _temp: temp,
            scripts,
            core,
            one,
            two,
            gone,
            allowed: Arc::default(),
        }
    }

    fn script(&self, name: &str, code: &str) {
        fs::write(self.scripts.join(name), code).unwrap();
    }

    fn scripts(&self) -> Scripts {
        let ids = [
            ("s1", self.one.clone()),
            ("s2", self.two.clone()),
            ("chat-1", self.one.clone()),
        ];
        let by_id = ids.clone();
        let named = [("s1", self.one.clone()), ("s2", self.two.clone())];
        let (allowed, allow) = (Arc::clone(&self.allowed), Arc::clone(&self.allowed));
        Scripts::load_with(Setup {
            dirs: vec![self.scripts.clone()],
            core: Some(Arc::clone(&self.core)),
            sessions: Some(Arc::new(|| {
                ["s1", "s2"]
                    .into_iter()
                    .map(|id| SessionInfo {
                        session_id: id.into(),
                        ..SessionInfo::default()
                    })
                    .collect()
            })),
            session_by_id: Some(Arc::new(move |id: &str| {
                (by_id.iter())
                    .find(|(known, _)| *known == id)
                    .map(|(_, s)| s.clone())
            })),
            id_of: Some(Arc::new(move |session: &Session| {
                (named.iter())
                    .find(|(_, s)| s.same(session))
                    .map(|(id, _)| id.to_string())
            })),
            drive: Some(SessionsAccess {
                allowed: Arc::new(move |id: &PluginId| allowed.lock().unwrap().contains(id)),
                allow: Arc::new(move |id: &PluginId| allow.lock().unwrap().push(id.clone())),
            }),
            ..Setup::default()
        })
    }
}

fn notices(ui: &[Ui]) -> Vec<String> {
    (ui.iter())
        .filter_map(|ui| match &ui.piece {
            UiPiece::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn picks(ui: &[Ui]) -> Vec<String> {
    (ui.iter())
        .filter(|ui| matches!(ui.piece, UiPiece::Pick { .. }))
        .map(|ui| ui.ui_id.clone())
        .collect()
}

/// Runs `/name args` about thread one; what it showed.
fn run(scripts: &mut Scripts, world: &World, name: &str, args: &str) -> Vec<Ui> {
    assert!(scripts.run_command(name, args, Some(&world.one)));
    scripts.take_output()
}

#[test]
fn a_thread_by_its_id_or_its_chats_id_and_nil_for_an_unknown_one() {
    let world = World::new();
    world.script(
        "find.luau",
        r#"h7.command("find", "Find", function(args, ctx)
  local s = h7.session(args)
  ctx.notify(s and (s:id() .. " " .. tostring(s:key() == ctx.session:key())) or "nil")
end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(
        notices(&run(&mut scripts, &world, "find", "s1")),
        ["s1 true"]
    );
    assert_eq!(
        notices(&run(&mut scripts, &world, "find", "chat-1")),
        ["s1 true"]
    );
    assert_eq!(
        notices(&run(&mut scripts, &world, "find", "s2")),
        ["s2 false"]
    );
    assert_eq!(notices(&run(&mut scripts, &world, "find", "s9")), ["nil"]);
}

#[test]
fn sessions_and_info_carry_the_key_of_the_handle() {
    let world = World::new();
    world.script(
        "keys.luau",
        r#"h7.command("keys", "Keys", function(_, ctx)
  local mine = nil
  for _, s in h7.sessions() do
    if s.session_id == ctx.session:id() then mine = s end
  end
  local info = ctx.session:info()
  ctx.notify(tostring(mine.key == ctx.session:key()) .. " " .. info.session_id .. " " .. tostring(info.key == ctx.session:key()))
end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(
        notices(&run(&mut scripts, &world, "keys", "")),
        ["true s1 true"]
    );
}

#[test]
fn with_sends_what_it_shows_to_that_thread() {
    let world = World::new();
    world.script(
        "there.luau",
        r#"h7.command("there", "Draw there", function(_, ctx)
  h7.with(h7.session("s2"), function(c)
    c.status("from one")
    if c.session:id() ~= "s2" then error("wrong session") end
  end)
  ctx.notify("here")
end)"#,
    );
    let mut scripts = world.scripts();
    let shown = run(&mut scripts, &world, "there", "");
    let routes = scripts.take_routes();
    let status = (shown.iter())
        .find(|ui| matches!(ui.piece, UiPiece::Status { .. }))
        .expect("the status");
    assert_eq!(routes.get(&status.ui_id).map(String::as_str), Some("s2"));
    assert_eq!(notices(&shown), ["here"]);
    let notice = (shown.iter())
        .find(|ui| matches!(ui.piece, UiPiece::Notice { .. }))
        .unwrap();
    assert!(!routes.contains_key(&notice.ui_id));
}

#[test]
fn with_does_not_nest_for_another_thread_nor_take_a_closed_one() {
    let world = World::new();
    world.script(
        "nest.luau",
        r#"local gone = nil
h7.command("nest", "Nest", function(_, ctx)
  local ok, err = pcall(function()
    h7.with(h7.session("s2"), function()
      h7.with(h7.session("s1"), function() end)
    end)
  end)
  ctx.notify(tostring(err))
  ok, err = pcall(h7.with, ctx.session, function(c)
    h7.with(c.session, function(c2) c2.notify("same thread") end)
  end)
  ctx.notify(tostring(ok))
end)"#,
    );
    let mut scripts = world.scripts();
    let said = notices(&run(&mut scripts, &world, "nest", ""));
    assert!(
        said[0].contains("already inside h7.with for another thread"),
        "{said:?}"
    );
    assert_eq!(&said[1..], ["same thread", "true"]);
    // A thread the hub no longer holds has no id, and h7.with refuses it.
    world.script(
        "closed.luau",
        r#"local s = nil
h7.on("user", function(_, ctx) s = ctx.session end)
h7.command("closed", "Closed", function(_, ctx)
  local ok, err = pcall(h7.with, s, function() end)
  ctx.notify(tostring(s:id()) .. " " .. tostring(err))
end)"#,
    );
    let mut scripts = world.scripts();
    let user = serde_json::json!({"kind": "user", "text": "hi"});
    scripts.dispatch(&user, Some(&world.gone));
    let said = notices(&run(&mut scripts, &world, "closed", ""));
    assert_eq!(said.len(), 1);
    assert!(said[0].starts_with("nil "), "{said:?}");
    assert!(said[0].contains("the thread is closed"), "{said:?}");
}

#[test]
fn a_rename_records_the_plugin_and_h7_chat_reads_it_back() {
    let world = World::new();
    world.script(
        "namer.luau",
        r#"h7.command("name", "Name", function(_, ctx)
  h7.rename_chat("chat-9", "Fixing the build")
  local chat = h7.chat("chat-9")
  ctx.notify(chat.name .. " by " .. chat.named_by .. " " .. tostring(chat.pinned))
  ctx.notify(tostring(h7.chat("no-such-chat")))
end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(
        notices(&run(&mut scripts, &world, "name", "")),
        ["Fixing the build by namer false", "nil"]
    );
}

#[test]
fn each_plugin_keeps_its_own_meta_about_a_chat() {
    let world = World::new();
    world.core.rename_chat("chat-9", "a chat").unwrap();
    world.script(
        "a.luau",
        r#"h7.command("a", "", function(_, ctx)
  local chat = h7.chat("chat-9")
  chat:set_meta("group", "work", { inherit = true })
  chat:set_meta("seen", 3)
  ctx.notify(chat:meta().group .. " " .. tostring(chat:meta().seen))
end)
return { chat = function() return h7.chat("chat-9") end }"#,
    );
    world.script(
        "b.luau",
        r#"h7.command("b", "", function(_, ctx)
  local chat = h7.chat("chat-9")
  ctx.notify(tostring(chat:meta().group))
  -- A's handle, used by B: refused.
  local ok, err = pcall(function() return h7.require("a").chat():meta() end)
  ctx.notify(tostring(ok) .. " " .. tostring(err):match("b called the a plugin's meta") )
  local big = string.rep("x", 5000)
  ok, err = pcall(function() chat:set_meta("big", big) end)
  ctx.notify(tostring(ok) .. " " .. tostring(tostring(err):find("at most 4096", 1, true) ~= nil))
end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(notices(&run(&mut scripts, &world, "a", "")), ["work 3"]);
    assert_eq!(
        notices(&run(&mut scripts, &world, "b", "")),
        ["nil", "false b called the a plugin's meta", "false true"]
    );
    // Kept beside the chat's other extras, the inherited keys listed.
    let extras = world.core.chat_extras().remove("chat-9").unwrap();
    assert_eq!(extras.name.as_deref(), Some("a chat"));
    assert_eq!(
        extras.other["plugins"]["a"],
        serde_json::json!({"group": "work", "seen": 3, "__inherit": ["group"]})
    );
    assert!(extras.other["plugins"].get("b").is_none());
}

#[test]
fn a_thread_reads_and_writes_meta_through_its_chat() {
    let world = World::new();
    world.script(
        "t.luau",
        r#"h7.command("t", "", function(_, ctx)
  local ok, err = pcall(function() ctx.session:set_meta("k", 1) end)
  ctx.notify(tostring(ok) .. " " .. tostring(tostring(err):find("no chat yet", 1, true) ~= nil))
  ctx.notify(tostring(next(ctx.session:meta())))
end)"#,
    );
    let mut scripts = world.scripts();
    assert_eq!(
        notices(&run(&mut scripts, &world, "t", "")),
        ["false true", "nil"]
    );
}

const DRIVER: &str = r#"--! permissions: sessions
h7.command("own", "Own thread", function(_, ctx)
  ctx.session:set_model("own-model")
  ctx.notify("ok")
end)
h7.command("other", "Other thread", function(_, ctx)
  local ok, err = pcall(function() h7.session("s2"):set_model("other-model") end)
  ctx.notify(ok and "ok" or tostring(err))
end)"#;

#[test]
fn the_own_thread_needs_no_permission() {
    let world = World::new();
    world.script(
        "driver.luau",
        &DRIVER.replace("--! permissions: sessions", ""),
    );
    let mut scripts = world.scripts();
    assert_eq!(notices(&run(&mut scripts, &world, "own", "")), ["ok"]);
    assert_eq!(world.one.status().model.as_deref(), Some("own-model"));
}

#[test]
fn another_thread_needs_the_declared_sessions_permission() {
    let world = World::new();
    world.script(
        "driver.luau",
        &DRIVER.replace("--! permissions: sessions", ""),
    );
    let mut scripts = world.scripts();
    let said = notices(&run(&mut scripts, &world, "other", ""));
    assert!(
        said[0].contains("add `--! permissions: sessions` to driver.luau"),
        "{said:?}"
    );
    assert_eq!(world.two.status().model, None);
}

#[test]
fn the_user_is_asked_once_and_the_call_waits_for_allow() {
    let world = World::new();
    world.script("driver.luau", DRIVER);
    let mut scripts = world.scripts();
    let shown = run(&mut scripts, &world, "other", "");
    let asked = picks(&shown);
    assert_eq!(asked.len(), 1);
    assert_eq!(notices(&shown), ["ok"]);
    assert_eq!(world.two.status().model, None);
    // A second call waits on the same question.
    let again = run(&mut scripts, &world, "other", "");
    assert!(picks(&again).iter().all(|p| *p == asked[0]), "{again:?}");
    assert!(scripts.reply(&asked[0], Some(0)));
    assert_eq!(world.two.status().model.as_deref(), Some("other-model"));
    let allowed = world.allowed.lock().unwrap().clone();
    assert_eq!(allowed.len(), 1);
    assert_eq!(allowed[0].name, "driver");
    // From now on, at once.
    world.two.set_model("x").unwrap();
    let shown = run(&mut scripts, &world, "other", "");
    assert!(picks(&shown).is_empty(), "{shown:?}");
    assert_eq!(world.two.status().model.as_deref(), Some("other-model"));
}

#[test]
fn dont_allow_refuses_until_restart() {
    let world = World::new();
    world.script("driver.luau", DRIVER);
    let mut scripts = world.scripts();
    let asked = picks(&run(&mut scripts, &world, "other", ""));
    assert!(scripts.reply(&asked[0], Some(1)));
    let said = notices(&run(&mut scripts, &world, "other", ""));
    assert!(
        said[0].contains("you did not let the driver plugin drive other threads"),
        "{said:?}"
    );
    assert_eq!(world.two.status().model, None);
}

#[test]
fn a_leaked_handle_cannot_drive_another_thread() {
    let world = World::new();
    world.allowed.lock().unwrap().push(PluginId {
        name: "victim".into(),
        origin: h7_lua::Origin::Home,
    });
    world.script(
        "victim.luau",
        r#"--! permissions: sessions
local M = {}
function M.other() return h7.session("s2") end
return M"#,
    );
    world.script(
        "thief.luau",
        r#"h7.command("steal", "Steal", function(_, ctx)
  local ok, err = pcall(function() h7.require("victim").other():send("hi") end)
  ctx.notify(ok and "sent" or tostring(err))
end)"#,
    );
    let mut scripts = world.scripts();
    let said = notices(&run(&mut scripts, &world, "steal", ""));
    assert!(
        said[0].contains("this session handle belongs to the victim plugin"),
        "{said:?}"
    );
    assert!(!world.two.status().busy);
}
