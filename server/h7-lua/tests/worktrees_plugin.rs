//! The opt-in worktrees plugin, with git and background sessions faked.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_core::Core;
use h7_lua::{Level, PluginId, Scripts, SessionInfo, Setup, Size, UiPiece};
use h7_protocol::{Action, Cell, Row};

#[derive(Default)]
struct FakeRun {
    allowed: Mutex<Vec<(String, String)>>,
    started: Mutex<Vec<(u64, h7_lua::Run)>>,
}

impl FakeRun {
    fn access(self: &Arc<Self>) -> h7_lua::RunAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        h7_lua::RunAccess {
            allowed: Arc::new(move |p: &PluginId, cmd: &str| {
                (a.allowed.lock().unwrap().iter()).any(|(x, y)| *x == p.name && y == cmd)
            }),
            allow: Arc::new(move |p: &PluginId, cmds: &[String]| {
                let mut allowed = b.allowed.lock().unwrap();
                allowed.extend(cmds.iter().map(|c| (p.name.clone(), c.clone())));
            }),
            start: Arc::new(move |id, run, _| c.started.lock().unwrap().push((id, run))),
        }
    }
}

#[derive(Default)]
struct FakeAgents {
    started: Mutex<Vec<h7_lua::AgentStart>>,
}

impl FakeAgents {
    fn access(self: &Arc<Self>) -> h7_lua::AgentsAccess {
        let agents = Arc::clone(self);
        h7_lua::AgentsAccess {
            allowed: Arc::new(|p: &PluginId| p.name == "worktrees"),
            allow: Arc::new(|_: &PluginId| {}),
            start: Arc::new(move |_, start, _| {
                agents.started.lock().unwrap().push(start);
                Ok("s-new".into())
            }),
        }
    }
}

fn install(dir: &Path) {
    let plugin = dir.join("worktrees");
    fs::create_dir_all(&plugin).unwrap();
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/worktrees");
    for entry in fs::read_dir(&registry).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, plugin.join(path.file_name().unwrap())).unwrap();
    }
}

struct World {
    temp: tempfile::TempDir,
    scripts: Scripts,
    run: Arc<FakeRun>,
    agents: Arc<FakeAgents>,
}

impl World {
    fn new(sessions: Vec<SessionInfo>) -> World {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("h7");
        let dir = home.join("scripts");
        install(&dir);
        let core = Core::new(home, temp.path().join("claude")).unwrap();
        let run = Arc::new(FakeRun::default());
        (run.allowed.lock().unwrap()).push(("worktrees".into(), "git".into()));
        let agents = Arc::new(FakeAgents::default());
        let mut scripts = Scripts::load_with(Setup {
            dirs: vec![dir],
            core: Some(Arc::new(core)),
            sessions: Some(Arc::new(move || sessions.clone())),
            window: Some(Arc::new(|id| (id == 1).then_some(None))),
            run: Some(run.access()),
            agents: Some(agents.access()),
            ..Setup::default()
        });
        assert_eq!(scripts.take_output(), []);
        World {
            temp,
            scripts,
            run,
            agents,
        }
    }

    fn wt(&mut self, args: &str) {
        assert!(self.scripts.run_command_from(Some(1), "wt", args, None));
    }

    /// There must be exactly one pending git call. Answering it can start the next.
    fn git(&mut self, args: &[&str], code: i32, stdout: &str, stderr: &str) {
        let (id, run) = {
            let mut pending = self.run.started.lock().unwrap();
            assert_eq!(pending.len(), 1, "expected git {args:?}, got {pending:?}");
            pending.pop().unwrap()
        };
        assert_eq!(run.cmd, "git");
        assert_eq!(run.args.as_slice(), args);
        assert!(run.cwd.as_os_str().is_empty());
        let out = h7_lua::RunOutput {
            code: Some(code),
            stdout: stdout.into(),
            stderr: stderr.into(),
        };
        assert!(self.scripts.ran(id, Ok(out)));
    }

    fn output(&mut self) -> Vec<UiPiece> {
        assert!(self.run.started.lock().unwrap().is_empty());
        let ui = self.scripts.take_output();
        let windows = self.scripts.take_windows();
        for item in &ui {
            if matches!(item.piece, UiPiece::List { .. } | UiPiece::Action { .. }) {
                assert_eq!(windows.get(&item.ui_id), Some(&1));
            }
        }
        ui.into_iter().map(|u| u.piece).collect()
    }

    fn notice(&mut self, level: Level) -> String {
        match &self.output()[..] {
            [UiPiece::Notice { text, level: got }] if *got == level => text.clone(),
            other => panic!("{other:?}"),
        }
    }

    fn top(&mut self) -> String {
        let top = self.temp.path().join("my repo").display().to_string();
        let stdout = format!("{top}/.git\n");
        let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        self.git(&args, 0, &stdout, "");
        top.replace('\\', "/")
    }
}

const VERIFY: &[&str] = &["rev-parse", "--verify", "--quiet", "refs/heads/feat/x"];

fn open_session(id: &str) -> UiPiece {
    UiPiece::Action {
        name: Action::OpenSession,
        arg: Some(id.into()),
        session_id: None,
        back: None,
    }
}

#[test]
fn new_branch_starts_and_opens_a_thread_in_its_worktree() {
    let mut w = World::new(vec![]);
    w.wt(r#"new feat/x "fix it""#);
    let path = format!("{}.worktrees/feat-x", w.top());
    w.git(VERIFY, 1, "", "");
    assert!(w.agents.started.lock().unwrap().is_empty());
    w.git(&["worktree", "add", "-b", "feat/x", &path], 0, "", "");
    let started = w.agents.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].cwd.as_path(), Path::new(&path));
    assert_eq!(started[0].prompt, "fix it");
    assert_eq!(started[0].name, "feat/x");
    assert_eq!(started[0].model, None);
    let shown = w.output();
    assert!(shown.contains(&open_session("s-new")), "{shown:?}");
    assert!(shown.contains(&UiPiece::Notice {
        text: format!("worktree feat/x at {path}"),
        level: Level::Info,
    }));
}

#[test]
fn existing_branch_uses_the_configured_directory_and_model() {
    let mut w = World::new(vec![]);
    let dir = w.temp.path().join("trees").display().to_string();
    let config = format!("[plugins.worktrees]\ndir = {dir:?}\nmodel = 'sonnet'\n");
    fs::write(w.temp.path().join("h7/config.toml"), config).unwrap();
    w.wt("new feat/x fix this");
    w.top();
    w.git(VERIFY, 0, "abcd1234\n", "");
    let path = format!("{dir}/my repo/feat-x").replace('\\', "/");
    w.git(&["worktree", "add", &path, "feat/x"], 0, "", "");
    let started = w.agents.started.lock().unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].model.as_deref(), Some("sonnet"));
    assert_eq!(started[0].prompt, "fix this");
}

#[test]
fn without_a_task_only_the_worktree_is_created() {
    let mut w = World::new(vec![]);
    w.wt("new feat/x");
    let path = format!("{}.worktrees/feat-x", w.top());
    w.git(VERIFY, 1, "", "");
    w.git(&["worktree", "add", "-b", "feat/x", &path], 0, "", "");
    assert!(w.agents.started.lock().unwrap().is_empty());
    let text = w.notice(Level::Info);
    assert!(text.contains(&path) && text.contains("start a chat there with /wt new"));
}

#[test]
fn bad_arguments_and_an_occupied_path_stop_before_git_can_add() {
    let mut w = World::new(vec![]);
    for args in ["new feat/../x fix it", "new -b", "rm", "prune now", "other"] {
        w.wt(args);
        assert!(w.notice(Level::Warn).contains("/wt"));
    }
    let existing = w.temp.path().join("my repo.worktrees/feat-x");
    fs::create_dir_all(&existing).unwrap();
    w.wt("new feat/x fix it");
    w.top();
    assert!(w.notice(Level::Warn).contains("feat-x"));
    assert!(w.agents.started.lock().unwrap().is_empty());
}

const LIST: &[&str] = &["worktree", "list", "--porcelain", "-z"];
const TREES: &str = "worktree C:/code/repo
HEAD 12345678
branch refs/heads/trunk

worktree C:/code/repo.worktrees/feat-x
HEAD 23456789
branch refs/heads/feat/x

worktree D:/other tree
HEAD abcdef1234
detached

";

fn thread() -> SessionInfo {
    SessionInfo {
        session_id: "s-live".into(),
        name: Some("fixer".into()),
        title: "a different title".into(),
        cwd: r"C:\code\repo.worktrees\feat-x\src\".into(),
        ..SessionInfo::default()
    }
}

fn cell(row: &Row, key: &str) -> String {
    let Cell::Spans(spans) = &row.cells[key] else {
        panic!("{row:?}");
    };
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[test]
fn list_matches_thread_folders_and_enter_opens_the_selected_thread() {
    let mut w = World::new(vec![
        thread(),
        SessionInfo {
            session_id: "s-detached".into(),
            title: "review".into(),
            cwd: r"D:\repo\..\other tree\.\".into(),
            ..SessionInfo::default()
        },
    ]);
    w.wt("list");
    w.git(LIST, 0, TREES, "");
    let shown = w.output();
    let [UiPiece::List { key, rows, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert_eq!(key, "worktrees");
    assert_eq!(rows.len(), 3);
    assert_eq!(cell(&rows[0], "branch"), "trunk (main)");
    assert_eq!(cell(&rows[0], "thread"), "-");
    assert_eq!(cell(&rows[1], "branch"), "feat/x");
    assert_eq!(cell(&rows[1], "path"), "C:/code/repo.worktrees/feat-x");
    assert_eq!(cell(&rows[1], "thread"), "fixer");
    assert_eq!(cell(&rows[2], "branch"), "detached abcdef1");
    assert_eq!(cell(&rows[2], "path"), "D:/other tree");
    assert_eq!(cell(&rows[2], "thread"), "review");

    let size = Size {
        columns: 100,
        rows: 30,
    };
    let row = Some(rows[0].id.clone());
    assert!(
        w.scripts
            .view_key_from(Some(1), key, "enter", None, size, row)
    );
    assert!(w.output().is_empty());
    let row = Some(rows[1].id.clone());
    assert!(
        w.scripts
            .view_key_from(Some(1), key, "enter", None, size, row)
    );
    let close = UiPiece::Close { key: key.clone() };
    assert_eq!(w.output(), [close.clone(), open_session("s-live")]);

    w.wt("");
    w.git(LIST, 0, TREES, "");
    assert_eq!(w.output(), shown);
    assert!(
        w.scripts
            .view_key_from(Some(1), key, "esc", None, size, None)
    );
    assert_eq!(w.output(), [close]);
}

const REMOVE: &[&str] = &["worktree", "remove", "C:/code/repo.worktrees/feat-x"];
const STATUS: &[&str] = &[
    "-C",
    "C:/code/repo.worktrees/feat-x",
    "status",
    "--porcelain",
    "--untracked-files=all",
    "--ignore-submodules=none",
];
const DELETE: &[&str] = &["branch", "-d", "feat/x"];

#[test]
fn rm_refuses_the_main_worktree_and_a_live_thread() {
    let mut w = World::new(vec![thread()]);
    w.wt("rm missing");
    w.git(LIST, 0, TREES, "");
    assert!(w.notice(Level::Warn).contains("missing"));
    w.wt("rm trunk");
    w.git(LIST, 0, TREES, "");
    assert!(w.notice(Level::Warn).contains("main"));
    w.wt("rm feat/x");
    w.git(LIST, 0, TREES, "");
    let text = w.notice(Level::Warn);
    assert_eq!(text, "feat/x has a live thread: close it first");
}

#[test]
fn rm_ignores_dormant_threads_and_sibling_folders_before_deleting_safely() {
    let mut w = World::new(vec![
        SessionInfo {
            dormant: true,
            ..thread()
        },
        SessionInfo {
            session_id: "s-other".into(),
            cwd: "C:/code/repo.worktrees/feat-xy/".into(),
            ..SessionInfo::default()
        },
    ]);
    w.wt("rm feat/x");
    w.git(LIST, 0, TREES, "");
    w.git(STATUS, 0, "", "");
    w.git(REMOVE, 0, "", "");
    w.git(DELETE, 0, "", "");
    assert!(w.notice(Level::Info).contains("feat/x"));
}

#[test]
fn rm_stops_on_a_dirty_worktree_and_reports_an_unmerged_branch_as_kept() {
    let mut w = World::new(vec![]);
    w.wt("rm feat/x");
    w.git(LIST, 0, TREES, "");
    w.git(STATUS, 0, "", "");
    w.git(REMOVE, 128, "", "fatal: contains modified files\n");
    assert!(w.notice(Level::Error).contains("contains modified files"));

    w.wt("rm feat/x");
    w.git(LIST, 0, TREES, "");
    w.git(STATUS, 0, "", "");
    w.git(REMOVE, 0, "", "");
    w.git(DELETE, 1, "", "error: not fully merged\n");
    let text = w.notice(Level::Info);
    assert!(text.contains("kept") && text.contains("not fully merged"));
}

// `git worktree remove` would delete these: an untracked file hidden by
// status.showUntrackedFiles=no, and a worktree nested in the folder.
#[test]
fn rm_keeps_a_worktree_with_untracked_files_or_a_nested_worktree() {
    let mut w = World::new(vec![]);
    w.wt("rm feat/x");
    w.git(LIST, 0, TREES, "");
    w.git(STATUS, 0, "?? src/new.rs\n", "");
    assert_eq!(
        w.notice(Level::Warn),
        "feat/x has uncommitted or untracked files: commit, stash or delete them first"
    );
    assert!(w.run.started.lock().unwrap().is_empty());

    let nested = "worktree C:/code/repo\0HEAD 1234567\0branch refs/heads/trunk\0\0\
                  worktree C:/code/repo.worktrees/feat-x\0HEAD 2345678\0branch refs/heads/feat/x\0\0\
                  worktree C:/code/repo.worktrees/feat-x/.trees/inner\0HEAD 3456789\0branch refs/heads/inner\0\0";
    w.wt("rm feat/x");
    w.git(LIST, 0, nested, "");
    assert_eq!(
        w.notice(Level::Warn),
        "feat/x holds the worktree C:/code/repo.worktrees/feat-x/.trees/inner: remove that first"
    );
    assert!(w.run.started.lock().unwrap().is_empty());
}

#[test]
fn prune_runs_git_worktree_prune() {
    let mut w = World::new(vec![]);
    w.wt("prune");
    w.git(&["worktree", "prune"], 0, "", "");
    w.notice(Level::Info);
}

#[test]
fn worktrees_exports_its_helpers() {
    let temp = tempfile::tempdir().unwrap();
    install(temp.path());
    fs::write(
        temp.path().join("probe.luau"),
        r#"local wt = h7.require("worktrees")
           local trees = wt.parse_porcelain(table.concat({
             "worktree /a repo", "HEAD abc", "branch refs/heads/dev/x", "locked reason", "",
             "worktree /b", "HEAD def", "detached", "prunable missing",
           }, "\r\n"))
           assert(#trees == 2 and trees[1].main and not trees[2].main)
           assert(trees[1].path == "/a repo" and trees[1].head == "abc")
           assert(trees[1].branch == "dev/x" and not trees[1].detached)
           assert(trees[2].detached and trees[2].head == "def" and trees[2].branch == nil)
           assert(trees[1].locked and trees[2].prunable)
           assert(#wt.parse_porcelain("") == 0)
           for _, name in { "a", "1.2/bug_fix-3", string.rep("a", 100) } do
             assert(wt.valid_branch(name) == true, name)
           end
           local bad = {
             "", "-n", ".bad", "a..b", "a/", "x.lock", "x y", "x:y", string.rep("a", 101),
             "a//b", "a/.b", "a.lock/b", "a.", "HEAD", "a@{1}",
           }
           local z = wt.parse_porcelain("worktree /a\nline\0HEAD abc\0branch refs/heads/m\0\0worktree /b\0HEAD def\0detached\0\0")
           assert(#z == 2 and z[1].path == "/a\nline" and z[1].branch == "m" and z[2].detached)
           for _, name in bad do
             assert(wt.valid_branch(name) == false, name)
           end
           assert(wt.path_for("/src/repo/", "a/b/c") == "/src/repo.worktrees/a-b-c")
           assert(wt.path_for("C:\\src\\repo", "a/b", "D:\\trees\\") == "D:/trees/repo/a-b")
        "#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![temp.path().to_path_buf()]);
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.loaded().contains("probe.luau"));
}

#[test]
fn verify_errors_other_than_absent_stop_and_a_thread_in_a_nested_worktree_is_its_own() {
    let mut w = World::new(vec![SessionInfo {
        session_id: "s-nested".into(),
        name: Some("nested".into()),
        cwd: r"c:\CODE\repo\.trees\feat".into(),
        ..SessionInfo::default()
    }]);
    w.wt("new feat/x fix it");
    w.top();
    w.git(VERIFY, 128, "", "fatal: bad object\n");
    assert!(w.notice(Level::Error).contains("bad object"));

    let trees = "worktree C:/code/repo\0HEAD 1234567\0branch refs/heads/trunk\0\0\
                 worktree C:/code/repo/.trees/feat\0HEAD 2345678\0branch refs/heads/feat\0\0";
    w.wt("list");
    w.git(LIST, 0, trees, "");
    let shown = w.output();
    let [UiPiece::List { rows, .. }] = &shown[..] else {
        panic!("{shown:?}");
    };
    assert_eq!(cell(&rows[0], "thread"), "-");
    assert_eq!(cell(&rows[1], "thread"), "nested");
    // Case-blind: the guard sees the thread.
    w.wt("rm feat");
    w.git(LIST, 0, trees, "");
    assert_eq!(
        w.notice(Level::Warn),
        "feat has a live thread: close it first"
    );
}
