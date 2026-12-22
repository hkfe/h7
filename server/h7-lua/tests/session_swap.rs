//! `session:swap`: another coding agent under a thread. The host does it
//! elsewhere and answers later; whose thread a plugin may change is the
//! rule of `session:new_thread`, and the user is asked once per plugin.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_core::{Core, Open, Session};
use h7_lua::{Origin, PluginId, Scripts, SessionsAccess, Setup, SwapAccess, Ui, UiPiece};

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
    /// Whether the user let the plugin change agents: they did, unless a
    /// test is about the question.
    let_swap: Arc<AtomicBool>,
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
            let_swap: Arc::new(AtomicBool::new(true)),
            asked: Arc::default(),
        }
    }

    /// The scripts, with a host that notes each swap and answers nothing.
    fn scripts(&self) -> Scripts {
        let (asked, one) = (Arc::clone(&self.asked), self.one.clone());
        let named = move |s: &Session| if s.same(&one) { "s1" } else { "s2" }.to_string();
        let (may, allow) = (Arc::clone(&self.let_swap), Arc::clone(&self.let_swap));
        self.load(Setup {
            swap: Some(SwapAccess {
                allowed: Arc::new(move |_| may.load(Ordering::Relaxed)),
                allow: Arc::new(move |_| allow.store(true, Ordering::Relaxed)),
                start: Arc::new(
                    move |id, session: &Session, backend, origin: Option<&Session>| {
                        let call = (id, named(session), backend, origin.map(&named));
                        asked.lock().unwrap().push(call);
                    },
                ),
            }),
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
const SWAPPER: &str = r#"--! permissions: sessions, swap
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
    let world = World::new(&SWAPPER.replace("sessions, ", ""));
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
        (SWAPPER.replace("sessions, ", ""), true),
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

/// Another thread is not the plugin's own because it once was: a session
/// kept from an earlier command is refused in a command about another
/// thread, and in a timer, which is about none.
#[test]
fn a_session_kept_for_later_is_another_threads() {
    let code = r#"--! permissions: swap
local kept
h7.command("keep", "Keep the session", function(_, ctx)
  kept = ctx.session
  h7.after(1, function(ctx)
    local ok, why = pcall(function() kept:swap({ backend = "codex" }, function() end) end)
    ctx.notify(if ok then "asked" else tostring(why))
  end)
end)
h7.command("use", "Use it", function(_, ctx)
  local ok, why = pcall(function() kept:swap({ backend = "codex" }, function() end) end)
  ctx.notify(if ok then "asked" else tostring(why))
end)"#;
    let world = World::new(code);
    let mut scripts = world.scripts();
    world.run(&mut scripts, "keep", "");
    let refused = "may change the agent of only the thread its event or command is about";

    assert!(scripts.run_command("use", "", Some(&world.two)));
    let said = notices(&mut scripts);
    assert!(said[0].contains(refused), "{said:?}");
    assert!(scripts.run_command("use", "", None));
    let said = notices(&mut scripts);
    assert!(said[0].contains(refused), "{said:?}");

    let deadline = Instant::now() + Duration::from_secs(5);
    let said = loop {
        scripts.run_timers();
        let said = notices(&mut scripts);
        if !said.is_empty() {
            break said;
        }
        assert!(Instant::now() < deadline, "the timer never ran");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(said[0].contains(refused), "{said:?}");
    assert!(world.asked().is_empty());

    // About its own thread it is the thread's again.
    assert_eq!(world.run(&mut scripts, "use", ""), ["asked"]);
    assert_eq!(world.asked().len(), 1);
}

/// What is no backend raises, and the thread is not taken for changing.
#[test]
fn a_call_that_makes_no_sense_raises_and_starts_nothing() {
    let code = r#"--! permissions: swap
local function try(ctx, call)
  local ok, why = pcall(call)
  ctx.notify(if ok then "asked" else "raised: " .. tostring(why))
end
h7.command("bad", "Bad calls", function(_, ctx)
  local s = ctx.session
  try(ctx, function() (s :: any):swap() end)
  try(ctx, function() (s :: any):swap("codex") end)
  try(ctx, function() (s :: any):swap({}) end)
  try(ctx, function() (s :: any):swap({ backend = "" }) end)
  try(ctx, function() (s :: any):swap({ backend = " \t" }) end)
  try(ctx, function() (s :: any):swap({ backend = {} }) end)
  try(ctx, function() (s :: any):swap({ backend = "codex" }, "not a function") end)
end)
h7.command("good", "A good call", function(_, ctx)
  try(ctx, function() ctx.session:swap({ backend = "codex" }, function() end) end)
end)"#;
    let world = World::new(code);
    let mut scripts = world.scripts();
    let said = world.run(&mut scripts, "bad", "");
    assert_eq!(said.len(), 7, "{said:?}");
    for said in &said {
        assert!(said.starts_with("raised: "), "{said}");
    }
    assert!(world.asked().is_empty());
    assert_eq!(world.run(&mut scripts, "good", ""), ["asked"]);
    assert_eq!(world.asked().len(), 1);
}

/// A plugin that is loaded again while its swap runs hears nothing of it:
/// neither the new code nor the old. It can ask again at once.
#[test]
fn an_answer_for_a_plugin_that_was_reloaded_goes_nowhere() {
    let world = World::new(SWAPPER);
    let mut scripts = world.scripts();
    world.run(&mut scripts, "own", "codex");
    world.run(&mut scripts, "wait", "codex");
    let old = world.asked()[0].0;
    fs::write(
        world.scripts.join("swapper.luau"),
        format!("{SWAPPER}\n-- newer"),
    )
    .unwrap();
    assert!(scripts.reload_if_changed());
    notices(&mut scripts);
    assert!(!scripts.swapped(old, Ok("codex".into())));
    assert_eq!(notices(&mut scripts), [""; 0]);

    assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked"]);
    let new = world.asked()[1].0;
    assert_ne!(new, old);
    // The late answer of the old one does not count as the new one's.
    assert!(!scripts.swapped(old, Err("late".into())));
    assert!(scripts.swapped(new, Ok("codex".into())));
    assert_eq!(notices(&mut scripts), ["codex"]);
}

/// A callback that fails is the plugin's own trouble: the swap is over, and
/// the next one is taken.
#[test]
fn a_callback_that_fails_does_not_leave_the_thread_busy() {
    let code = r#"--! permissions: swap
h7.command("own", "Own thread", function(args, ctx)
  ctx.session:swap({ backend = args }, function(result, ctx)
    ctx.notify("heard " .. result.backend)
    error("on purpose")
  end)
end)"#;
    let world = World::new(code);
    let mut scripts = world.scripts();
    for n in 0..2 {
        world.run(&mut scripts, "own", "codex");
        assert_eq!(world.asked().len(), n + 1);
        assert!(scripts.swapped(world.asked()[n].0, Ok("codex".into())));
        let said = notices(&mut scripts);
        assert!(said.contains(&"heard codex".into()), "{said:?}");
    }
}

/// The questions among `shown`: ui id, title and what each option says.
fn questions(scripts: &mut Scripts) -> Vec<(String, String, Vec<String>)> {
    (scripts.take_output().into_iter())
        .filter_map(|ui: Ui| match ui.piece {
            UiPiece::Pick { title, options } => {
                let said = |o: h7_protocol::PickOption| {
                    format!("{}: {}", o.label, o.description.unwrap_or_default())
                };
                Some((ui.ui_id, title, options.into_iter().map(said).collect()))
            }
            _ => None,
        })
        .collect()
}

/// [`SWAPPER`] of a user who was not asked yet, and may drive any thread.
fn unasked() -> World {
    let mut world = World::new(SWAPPER);
    world.allowed = true;
    world.let_swap = Arc::default();
    world
}

const DENIED: &str =
    "error: you did not let the swapper plugin change a thread's agent (until H7 restarts)";

/// Everything asked for while the question is open waits for one answer.
/// Of two swaps of one thread the second finds the first under way.
#[test]
fn the_first_swap_asks_the_user_once() {
    let world = unasked();
    let mut scripts = world.scripts();
    assert!(scripts.run_command("own", "codex", Some(&world.one)));
    let shown = questions(&mut scripts);
    let [(ui_id, title, options)] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert_eq!(
        title,
        "Let the swapper plugin change which agent your threads use?"
    );
    assert_eq!(
        options[..],
        [
            "Allow: it may from now on; the conversation is then sent to the other agent's provider (saved in config.toml)",
            "Don't allow: until H7 restarts",
        ]
    );
    for name in ["other", "wait"] {
        assert!(scripts.run_command(name, "codex", Some(&world.one)));
        // The same question, shown again: a window may have closed on it.
        assert_eq!(questions(&mut scripts), shown);
    }
    assert!(world.asked().is_empty(), "started before the answer");

    assert!(scripts.reply(ui_id, Some(0)));
    let busy = "error: busy: this thread is already changing its agent";
    assert_eq!(notices(&mut scripts), [busy]);
    let started = world.asked();
    let of: Vec<(&str, Option<&str>)> = (started.iter())
        .map(|(_, thread, _, origin)| (thread.as_str(), origin.as_deref()))
        .collect();
    assert_eq!(of, [("s1", Some("s1")), ("s2", Some("s1"))]);
    for (id, ..) in started {
        assert!(scripts.swapped(id, Ok("codex".into())));
        assert_eq!(notices(&mut scripts), ["codex"]);
    }
    // Never asked again.
    assert!(scripts.run_command("own", "claude", Some(&world.one)));
    assert!(questions(&mut scripts).is_empty());
    assert_eq!(world.asked().len(), 3);
}

/// Don't allow, or closing the list, ends every waiting swap with the
/// reason, and the later ones without a question.
#[test]
fn a_no_ends_the_callback_and_the_future() {
    for answer in [Some(1), None] {
        let world = unasked();
        let mut scripts = world.scripts();
        assert!(scripts.run_command("own", "codex", Some(&world.one)));
        assert!(scripts.run_command("wait", "codex", Some(&world.one)));
        let ui_id = questions(&mut scripts).remove(0).0;
        assert!(scripts.reply(&ui_id, answer));
        assert_eq!(notices(&mut scripts), [DENIED, DENIED]);

        assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked", DENIED]);
        assert!(scripts.run_command("wait", "codex", Some(&world.one)));
        let shown = scripts.take_output();
        assert_eq!(shown.len(), 1, "{shown:?}");
        assert!(world.asked().is_empty());
    }
}

/// A plugin cannot pile up swaps behind the question.
#[test]
fn only_some_swaps_wait_for_the_answer() {
    let world = unasked();
    let mut scripts = world.scripts();
    for _ in 0..8 {
        assert_eq!(world.run(&mut scripts, "own", "codex"), ["asked"]);
    }
    let said = world.run(&mut scripts, "own", "codex");
    assert_eq!(said[0], "asked");
    assert!(said[1].starts_with("error: busy: 8 changes"), "{said:?}");
}

/// The plugin is loaded again with the question open: what waited is gone
/// with the old code, and the new code's swap waits on the same question.
#[test]
fn a_question_open_across_a_reload_is_asked_again_not_twice() {
    let world = unasked();
    let mut scripts = world.scripts();
    assert!(scripts.run_command("own", "codex", Some(&world.one)));
    let first = questions(&mut scripts);
    let script = world.scripts.join("swapper.luau");
    fs::write(script, format!("{SWAPPER}\n-- newer")).unwrap();
    assert!(scripts.reload_if_changed());
    scripts.take_output();
    assert!(scripts.run_command("own", "codex", Some(&world.one)));
    assert_eq!(questions(&mut scripts), first);
    assert!(scripts.reply(&first[0].0, Some(0)));
    assert_eq!(world.asked().len(), 1);
}

#[test]
fn an_undeclared_swap_raises_and_asks_nothing() {
    let mut world = World::new(&SWAPPER.replace(", swap", ""));
    world.let_swap = Arc::default();
    let mut scripts = world.scripts();
    let said = world.run(&mut scripts, "own", "codex");
    let why = "session:swap is only for plugins that ask for it: add `--! permissions: swap` to swapper.luau";
    assert!(said[0].contains(why), "{said:?}");
    assert!(world.asked().is_empty());
}

/// A folder's plugin never may, whatever the host says.
#[test]
fn a_folders_plugin_may_not_swap() {
    let world = World::new("");
    let project = tempfile::tempdir().unwrap();
    let own = project.path().join(".h7").join("scripts");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("mine.luau"), SWAPPER).unwrap();
    let mut scripts = world.load(Setup {
        folder: Some(project.path().to_path_buf()),
        folder_only: true,
        swap: Some(SwapAccess {
            allowed: Arc::new(|_| true),
            allow: Arc::new(|_| {}),
            start: Arc::new(|_, _, _, _| panic!("a folder's plugin changed the agent")),
        }),
        ..Setup::default()
    });
    let said = world.run(&mut scripts, "own", "codex");
    let why = "a folder's plugins may not change a thread's agent; install it in H7's home";
    assert!(said[0].contains(why), "{said:?}");
}
