//! `session:new_thread` (a thread on another coding agent) and
//! `h7.backends()`: the same rule as `session:fork` for whose thread a
//! plugin may start one from.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{PluginId, Scripts, SessionsAccess, Setup, Ui, UiPiece};
use h7_protocol::BackendEntry;

/// What `session:new_thread` was asked: the thread's id, backend and name.
type Asked = Arc<Mutex<Vec<(String, String, Option<String>)>>>;

/// Two threads, `s1` and `s2`, none started.
struct World {
    _temp: tempfile::TempDir,
    scripts: PathBuf,
    one: Session,
    two: Session,
    /// Who the user let drive other threads.
    allowed: Arc<Mutex<Vec<PluginId>>>,
    asked: Asked,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let scripts = home.join("scripts");
        fs::create_dir_all(&scripts).unwrap();
        fs::write(home.join("config.toml"), "claude = 'fake-claude'\n").unwrap();
        let chat = temp.path().join("chat");
        fs::create_dir_all(&chat).unwrap();
        let core = Core::new(
            home,
            temp.path().join("claude"),
            Arc::new(h7_claude::ClaudeOnly),
        )
        .unwrap();
        let open = || core.open(Open::New(chat.clone())).unwrap();
        let (one, two) = (open(), open());
        World {
            _temp: temp,
            scripts,
            one,
            two,
            allowed: Arc::default(),
            asked: Arc::default(),
        }
    }

    fn script(&self, code: &str) {
        fs::write(self.scripts.join("switcher.luau"), code).unwrap();
    }

    /// The scripts, with `session:new_thread` answering `made` and
    /// `h7.backends()` listing Claude Code and a Codex that is off.
    fn scripts(&self, made: Result<&str, &str>) -> Scripts {
        let made = made.map(str::to_owned).map_err(str::to_owned);
        self.scripts_with(Setup {
            new_thread: Some(Arc::new({
                let (asked, named) = (Arc::clone(&self.asked), self.named());
                move |session: &Session, backend: String, name: Option<String>| {
                    let id = named(session);
                    asked.lock().unwrap().push((id, backend, name));
                    made.clone()
                }
            })),
            backends: Some(Arc::new(|| {
                vec![
                    BackendEntry {
                        id: "claude".into(),
                        name: "Claude Code".into(),
                        enabled: true,
                        experimental: false,
                        why: None,
                    },
                    BackendEntry {
                        id: "codex".into(),
                        name: "Codex".into(),
                        enabled: false,
                        experimental: true,
                        why: Some("set enabled = true".into()),
                    },
                ]
            })),
            ..Setup::default()
        })
    }

    fn scripts_with(&self, setup: Setup) -> Scripts {
        let ids = [("s1", self.one.clone()), ("s2", self.two.clone())];
        let named = self.named();
        let allowed = (Arc::clone(&self.allowed), Arc::clone(&self.allowed));
        Scripts::load_with(Setup {
            dirs: vec![self.scripts.clone()],
            session_by_id: Some(Arc::new(move |id: &str| {
                (ids.iter())
                    .find(|(known, _)| *known == id)
                    .map(|(_, s)| s.clone())
            })),
            id_of: Some(Arc::new(move |session: &Session| Some(named(session)))),
            drive: Some(SessionsAccess {
                allowed: Arc::new(move |id: &PluginId| allowed.0.lock().unwrap().contains(id)),
                allow: Arc::new(move |id: &PluginId| allowed.1.lock().unwrap().push(id.clone())),
            }),
            ..setup
        })
    }

    /// A thread's id, `s1` or `s2`.
    fn named(&self) -> impl Fn(&Session) -> String + Send + Sync + 'static {
        let one = self.one.clone();
        move |session: &Session| if session.same(&one) { "s1" } else { "s2" }.to_owned()
    }

    fn allow(&self) {
        self.allowed.lock().unwrap().push(PluginId {
            name: "switcher".into(),
            origin: h7_lua::Origin::Home,
        });
    }

    fn asked(&self) -> Vec<(String, String, Option<String>)> {
        self.asked.lock().unwrap().clone()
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

/// Runs `/name` about thread one; what it said.
fn run(scripts: &mut Scripts, world: &World, name: &str) -> Vec<String> {
    assert!(scripts.run_command(name, "", Some(&world.one)));
    notices(&scripts.take_output())
}

/// `/own` starts a thread from the thread it is about, `/other` from
/// thread two; each says the new id, the error, or what it raised.
const SWITCHER: &str = r#"--! permissions: sessions
local function report(ctx, session)
  local ok, result = pcall(function()
    return session:new_thread({ backend = "codex", name = "app · Codex" })
  end)
  if not ok then
    ctx.notify(tostring(result))
  else
    ctx.notify(result.session_id or ("error: " .. tostring(result.error)))
  end
end
h7.command("own", "Own thread", function(_, ctx) report(ctx, ctx.session) end)
h7.command("other", "Other thread", function(_, ctx) report(ctx, h7.session("s2")) end)
h7.command("bare", "No backend", function(_, ctx)
  local ok, err = pcall(function() return ctx.session:new_thread({ name = "x" }) end)
  ctx.notify(ok and "ok" or tostring(err))
end)
h7.command("list", "Backends", function(_, ctx)
  ctx.notify(ctx.session:status().backend)
  for _, b in h7.backends() do
    ctx.notify(`{b.id} {b.name} {b.enabled} {b.experimental} {b.why or "-"}`)
  end
end)"#;

#[test]
fn the_own_thread_needs_no_permission() {
    let world = World::new();
    world.script(&SWITCHER.replace("--! permissions: sessions", ""));
    let mut scripts = world.scripts(Ok("s3"));
    assert_eq!(run(&mut scripts, &world, "own"), ["s3"]);
    assert_eq!(
        world.asked(),
        [("s1".into(), "codex".into(), Some("app · Codex".into()))]
    );
}

#[test]
fn another_thread_without_the_sessions_permission_is_refused() {
    let world = World::new();
    world.script(&SWITCHER.replace("--! permissions: sessions", ""));
    // Even a user's yes does not count without the declaration.
    world.allow();
    let mut scripts = world.scripts(Ok("s3"));
    let said = run(&mut scripts, &world, "other");
    assert!(
        said[0].contains(
            "session:new_thread: the switcher plugin may start threads from only the thread its event or command is about"
        ),
        "{said:?}"
    );
    assert!(world.asked().is_empty());
}

#[test]
fn another_thread_needs_the_user_to_let_the_plugin_drive_it() {
    let world = World::new();
    world.script(SWITCHER);
    let mut scripts = world.scripts(Ok("s3"));
    let said = run(&mut scripts, &world, "other");
    assert!(said[0].contains("may start threads from only"), "{said:?}");
    assert!(world.asked().is_empty());
    world.allow();
    assert_eq!(run(&mut scripts, &world, "other"), ["s3"]);
    assert_eq!(world.asked()[0].0, "s2");
}

#[test]
fn a_refused_thread_is_an_error_table() {
    let world = World::new();
    world.script(SWITCHER);
    let mut scripts = world.scripts(Err("Unknown backend 'codex'"));
    assert_eq!(
        run(&mut scripts, &world, "own"),
        ["error: Unknown backend 'codex'"]
    );
}

#[test]
fn without_a_hub_or_a_backend_it_raises() {
    let world = World::new();
    world.script(SWITCHER);
    let mut scripts = world.scripts_with(Setup::default());
    let said = run(&mut scripts, &world, "own");
    assert!(
        said[0].contains("session:new_thread: threads cannot be started here"),
        "{said:?}"
    );
    let mut scripts = world.scripts(Ok("s3"));
    let said = run(&mut scripts, &world, "bare");
    assert!(
        said[0].contains("session:new_thread: backend is required"),
        "{said:?}"
    );
    assert!(world.asked().is_empty());
}

#[test]
fn backends_lists_every_agent_and_status_names_the_threads() {
    let world = World::new();
    world.script(SWITCHER);
    let mut scripts = world.scripts(Ok("s3"));
    assert_eq!(
        run(&mut scripts, &world, "list"),
        [
            "claude",
            "claude Claude Code true false -",
            "codex Codex false true set enabled = true",
        ]
    );
    // Without a list there are no backends, and no error.
    let mut scripts = world.scripts_with(Setup::default());
    assert_eq!(run(&mut scripts, &world, "list"), ["claude"]);
}
