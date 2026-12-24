//! The default `backend` plugin (`plugin-registry/backend`): what each form
//! of `/backend [id] [--new]` asks H7 for, and its words when it asks for
//! nothing. What H7 then does is in h7-server's `backend_switch.rs`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{Level, Scripts, Setup, SwapAccess, UiPiece};
use h7_protocol::{Action, BackendEntry};

/// What the plugin did, in order.
#[derive(Debug, Clone, PartialEq)]
enum Did {
    /// `session:swap` to this backend.
    Swap(String),
    /// `session:new_thread` on this backend, with this name.
    New(String, String),
    Said(String, Level),
    /// The window was asked to show this thread.
    Shows(String),
    /// A list with this title.
    Listed(String),
}

/// The plugin with a host that notes what it is asked, and a Claude thread
/// in the folder `chat`.
struct World {
    _temp: tempfile::TempDir,
    scripts: Scripts,
    session: Session,
    host: Arc<Mutex<Vec<Did>>>,
    /// The ids of the swaps asked for.
    swaps: Arc<Mutex<Vec<u64>>>,
}

fn entry(id: &str, name: &str, enabled: bool) -> BackendEntry {
    BackendEntry {
        id: id.into(),
        name: name.into(),
        enabled,
        experimental: id != "claude",
        why: (!enabled).then(|| format!("turn on {id}")),
    }
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("chat");
        fs::create_dir_all(&dir).unwrap();
        let core = Core::new(temp.path().join("h7"), temp.path().join("claude")).unwrap();
        let session = core.open(Open::New(dir)).unwrap();
        let file =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/backend/init.luau");
        let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
        let host: Arc<Mutex<Vec<Did>>> = Arc::default();
        let swaps: Arc<Mutex<Vec<u64>>> = Arc::default();
        let (swapped, made, ids) = (Arc::clone(&host), Arc::clone(&host), Arc::clone(&swaps));
        let scripts = Scripts::load_with(Setup {
            bundled: vec![("backend.luau", code)],
            // As H7 lets its own copy.
            swap: Some(SwapAccess {
                allowed: Arc::new(|_| true),
                allow: Arc::new(|_| {}),
                start: Arc::new(move |id, _: &Session, backend, _| {
                    ids.lock().unwrap().push(id);
                    swapped.lock().unwrap().push(Did::Swap(backend));
                }),
            }),
            new_thread: Some(Arc::new(move |_: &Session, backend, name| {
                let did = Did::New(backend, name.unwrap_or_default());
                made.lock().unwrap().push(did);
                Ok("s9".into())
            })),
            backends: Some(Arc::new(|| {
                vec![
                    entry("claude", "Claude Code", true),
                    entry("codex", "Codex CLI", true),
                    entry("gemini", "Gemini CLI", false),
                    entry("mine", "My own agent", true),
                ]
            })),
            ..Setup::default()
        });
        World {
            _temp: temp,
            scripts,
            session,
            host,
            swaps,
        }
    }

    /// Runs `/backend args`: what H7 was asked, then what was shown.
    fn run(&mut self, args: &str) -> Vec<Did> {
        assert!(
            self.scripts
                .run_command("backend", args, Some(&self.session))
        );
        let mut did = std::mem::take(&mut *self.host.lock().unwrap());
        did.extend(self.shown());
        did
    }

    fn shown(&mut self) -> Vec<Did> {
        (self.scripts.take_output().into_iter())
            .map(|ui| match ui.piece {
                UiPiece::Notice { text, level } => Did::Said(text, level),
                UiPiece::Action { name, arg, .. } => {
                    assert_eq!(name, Action::OpenSession);
                    Did::Shows(arg.unwrap())
                }
                UiPiece::Pick { title, .. } => Did::Listed(title),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// The last swap asked for was refused, or done.
    fn answer(&mut self, result: Result<String, String>) -> Vec<Did> {
        let id = self.swaps.lock().unwrap().pop().unwrap();
        assert!(self.scripts.swapped(id, result));
        self.shown()
    }
}

fn warned(text: &str) -> Vec<Did> {
    vec![Did::Said(text.into(), Level::Warn)]
}

/// An agent is named by its id or its name, in any case and spacing.
#[test]
fn an_agent_alone_takes_over_the_thread() {
    for args in [
        "codex",
        "CODEX",
        "  codex\t",
        "Codex CLI",
        "codex   cli",
        "\tCODEX CLI ",
    ] {
        let mut world = World::new();
        let done = world.run(args);
        assert_eq!(done, [Did::Swap("codex".into())], "{args:?}");
        // H7 says in the thread that it is done; the plugin adds nothing.
        assert_eq!(world.answer(Ok("codex".into())), [], "{args:?}");
    }
}

/// `--new` anywhere opens a new thread and changes no agent.
#[test]
fn new_opens_a_new_thread_wherever_it_stands() {
    for args in [
        "codex --new",
        "--new codex",
        "Codex --new CLI",
        "--new codex --new",
        "  --new   CODEX  ",
    ] {
        let shown = [
            Did::New("codex".into(), "chat · Codex CLI".into()),
            Did::Shows("s9".into()),
            Did::Said(
                "now on Codex CLI; the Claude Code chat stays in the thread list".into(),
                Level::Info,
            ),
        ];
        assert_eq!(World::new().run(args), shown, "{args:?}");
    }
    // An agent that cannot take over a thread can have a new one.
    let mine = World::new().run("my own agent --new");
    assert_eq!(
        mine[0],
        Did::New("mine".into(), "chat · My own agent".into())
    );
}

/// Without an agent there is a list, whose title tells the two apart.
#[test]
fn no_agent_opens_the_list() {
    for (args, title) in [
        ("", "coding agent"),
        ("   ", "coding agent"),
        ("--new", "coding agent for a new thread"),
        (" --new --new ", "coding agent for a new thread"),
    ] {
        let listed = World::new().run(args);
        assert_eq!(listed, [Did::Listed(title.into())], "{args:?}");
    }
}

/// What is not understood is named, and nothing is done: least of all the
/// part that was understood.
#[test]
fn what_it_does_not_understand_it_says() {
    let flag = |flag: &str| {
        format!(
            "backend: unknown flag '{flag}'; use /backend [id] [--new], where --new opens a new, empty thread"
        )
    };
    let agent =
        |agent: &str| format!("backend: unknown '{agent}'; one of claude, codex, gemini, mine");
    for (args, why) in [
        ("codex --fresh", flag("--fresh")),
        ("--fresh codex", flag("--fresh")),
        ("codex --new --force", flag("--force")),
        ("codex -new", flag("-new")),
        ("codex -n", flag("-n")),
        ("codex --NEW", flag("--NEW")),
        ("codex --new=yes", flag("--new=yes")),
        ("nope", agent("nope")),
        ("nope --new", agent("nope")),
        ("codex claude", agent("codex claude")),
        ("codex new", agent("codex new")),
        ("codex --", agent("codex --")),
        // What a phone or an editor makes of two dashes.
        ("codex —new", agent("codex —new")),
        ("cod", agent("cod")),
        ("%w+", agent("%w+")),
    ] {
        assert_eq!(World::new().run(args), warned(&why), "{args:?}");
    }
}

/// What the plugin itself refuses, in its words.
#[test]
fn what_cannot_be_done_is_refused_in_words() {
    for args in ["claude", "Claude Code", "claude --new"] {
        let already = Did::Said("already on Claude Code".into(), Level::Info);
        assert_eq!(World::new().run(args), [already], "{args:?}");
    }
    for args in ["gemini", "gemini --new"] {
        let off = warned("Gemini CLI is off: turn on gemini");
        assert_eq!(World::new().run(args), off, "{args:?}");
    }
    let only = "backend: My own agent cannot take over a thread, only Claude Code and Codex can. \
                /backend mine --new opens a new, empty thread";
    assert_eq!(World::new().run("mine"), warned(only));

    let mut world = World::new();
    assert!(world.scripts.run_command("backend", "codex", None));
    assert_eq!(world.shown(), warned("backend: open a thread first"));
}

/// H7's refusal is passed on as it is, and the next try is a new one.
#[test]
fn a_refusal_of_h7_is_passed_on() {
    let mut world = World::new();
    world.run("codex");
    let busy = "backend: busy: this thread is already changing its agent";
    assert_eq!(world.run("codex"), warned(busy));
    let refused = world.answer(Err("a turn is running".into()));
    assert_eq!(refused, warned("backend: a turn is running"));
    assert_eq!(world.run("codex"), [Did::Swap("codex".into())]);
}
