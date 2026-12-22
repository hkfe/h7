//! `session:swap`: another coding agent under a thread. The host does it
//! elsewhere and answers later; whose thread a plugin may change is the
//! rule of `session:new_thread`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{Origin, PluginId, Scripts, SessionsAccess, Setup, Ui, UiPiece};

/// What the host was asked: the call's id, the thread, the backend, and the
/// thread the script ran for.
type Asked = Arc<Mutex<Vec<(u64, String, String, Option<String>)>>>;

/// Two threads, `s1` and `s2`, none started.
struct World {
    _temp: tempfile::TempDir,
    scripts: PathBuf,
    one: Session,
    two: Session,
    /// Whether the user let the plugin drive other threads.
    allowed: bool,
    asked: Asked,
}

impl World {
    fn new(code: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(home.join("config.toml"), "claude = 'fake-claude'\n").unwrap();
        fs::write(scripts.join("swapper.luau"), code).unwrap();
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let core = Core::new(home, temp.path().join("claude")).unwrap();
        let open = || core.open(Open::New(chat.clone())).unwrap();
        let (one, two) = (open(), open());
        World {
            _temp: temp,
            scripts,
            one,
            two,
            allowed: false,
            asked: Arc::default(),
        }
    }

    /// The scripts, with a host that notes each swap and answers nothing.
    fn scripts(&self) -> Scripts {
        let (asked, one) = (Arc::clone(&self.asked), self.one.clone());
        let named = move |s: &Session| if s.same(&one) { "s1" } else { "s2" }.to_string();
        self.load(Setup {
            swap: Some(Arc::new(
                move |id, session: &Session, backend, origin: Option<&Session>| {
                    let call = (id, named(session), backend, origin.map(&named));
                    asked.lock().unwrap().push(call);
                },
            )),
            ..Setup::default()
        })
    }

    fn load(&self, setup: Setup) -> Scripts {
        let two = self.two.clone();
        let allowed = self.allowed;
        Scripts::load_with(Setup {
            dirs: vec![self.scripts.clone()],
            session_by_id: Some(Arc::new(move |id: &str| (id == "s2").then(|| two.clone()))),
            drive: Some(SessionsAccess {
                allowed: Arc::new(move |id: &PluginId| allowed && id.origin == Origin::Home),
                allow: Arc::new(|_| {}),
            }),
            ..setup
        })
    }

    /// Runs `/name args` about thread one; what it said.
    fn run(&self, scripts: &mut Scripts, name: &str, args: &str) -> Vec<String> {
        assert!(scripts.run_command(name, args, Some(&self.one)));
        notices(scripts)
    }

    fn asked(&self) -> Vec<(u64, String, String, Option<String>)> {
        self.asked.lock().unwrap().clone()
    }
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui: Ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

/// `/own` and `/other` change the agent of thread one and two with a
/// callback, `/wait` that of thread one as a future.
const SWAPPER: &str = r#"--! permissions: sessions
local function change(ctx, session, backend)
  local ok, why = pcall(function()
    session:swap({ backend = backend }, function(result, ctx)
      ctx.notify(result.backend or ("error: " .. result.error))
    end)
  end)
  ctx.notify(if ok then "asked" else tostring(why))
end
h7.command("own", "Own thread", function(args, ctx) change(ctx, ctx.session, args) end)
h7.command("other", "Other thread", function(args, ctx) change(ctx, h7.session("s2"), args) end)
h7.command("bare", "No backend", function(_, ctx) change(ctx, ctx.session, nil) end)
h7.command("wait", "As a future", function(args, ctx)
  local result, err = ctx.session:swap({ backend = args }):await()
  ctx.notify(if result then result.backend else "error: " .. err.message)
end)
h7.command("has", "Feature", function(_, ctx) ctx.notify(tostring(h7.api.has("session.swap"))) end)"#;

#[test]
fn the_answer_comes_later_to_the_callback_or_the_future() {
    let world = World::new(&SWAPPER.replace("--! permissions: sessions", ""));
    let mut scripts = world.scripts();
    assert_eq!(world.run(&mut scripts, "has", ""), ["true"]);
    let one = || Some("s1".to_string());

    assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked"]);
    let (id, thread, backend, origin) = world.asked().remove(0);
    assert_eq!((thread.as_str(), backend.as_str()), ("s1", "codex"));
    assert_eq!(origin, one());
    assert!(scripts.swapped(id, Ok("codex".into())));
    assert_eq!(notices(&mut scripts), ["codex"]);
    assert!(!scripts.swapped(id, Ok("codex".into())), "answered twice");

    assert_eq!(world.run(&mut scripts, "wait", "claude"), [""; 0]);
    let id = world.asked()[1].0;
    assert!(scripts.swapped(id, Ok("claude".into())));
    assert_eq!(notices(&mut scripts), ["claude"]);
}

#[test]
fn a_refusal_is_a_text_the_plugin_can_show() {
    let world = World::new(SWAPPER);
    let mut scripts = world.scripts();
    for (n, name) in ["own", "wait"].into_iter().enumerate() {
        world.run(&mut scripts, name, "codex");
        assert!(scripts.swapped(world.asked()[n].0, Err("a turn is running".into())));
        assert_eq!(notices(&mut scripts), ["error: a turn is running"]);
    }
}

#[test]
fn a_thread_changes_its_agent_once_at_a_time() {
    let mut world = World::new(SWAPPER);
    world.allowed = true;
    let mut scripts = world.scripts();
    let busy = "error: busy: this thread is already changing its agent";
    world.run(&mut scripts, "own", "codex");
    assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked", busy]);
    assert_eq!(world.run(&mut scripts, "wait", "codex"), [busy]);
    // Another thread is not held up, and this one may again once done.
    assert_eq!(world.run(&mut scripts, "other", "codex"), ["asked"]);
    assert_eq!(world.asked().len(), 2);
    scripts.swapped(world.asked()[0].0, Err("no".into()));
    notices(&mut scripts);
    assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked"]);
    assert_eq!(world.asked().len(), 3);
}

#[test]
fn another_thread_needs_the_permission_and_the_users_yes() {
    let refused = "session:swap: the swapper plugin may change the agent of only the thread its event or command is about";
    // Allowed but not declared, then declared but not allowed.
    for (code, allowed) in [
        (SWAPPER.replace("--! permissions: sessions", ""), true),
        (SWAPPER.to_string(), false),
    ] {
        let mut world = World::new(&code);
        world.allowed = allowed;
        let said = world.run(&mut world.scripts(), "other", "codex");
        assert!(said[0].contains(refused), "{said:?}");
        assert!(world.asked().is_empty());
    }
    let mut world = World::new(SWAPPER);
    world.allowed = true;
    let mut scripts = world.scripts();
    assert_eq!(world.run(&mut scripts, "other", "codex"), ["asked"]);
    let (_, thread, _, origin) = world.asked().remove(0);
    assert_eq!((thread.as_str(), origin.as_deref()), ("s2", Some("s1")));
}

#[test]
fn without_a_hub_or_a_backend_it_raises() {
    let world = World::new(SWAPPER);
    let said = world.run(&mut world.load(Setup::default()), "own", "codex");
    let why = "session:swap: a thread's agent cannot be changed here";
    assert!(said[0].contains(why), "{said:?}");
    let said = world.run(&mut world.scripts(), "bare", "");
    let why = "session:swap: backend is required";
    assert!(said[0].contains(why), "{said:?}");
    assert!(world.asked().is_empty());
}
