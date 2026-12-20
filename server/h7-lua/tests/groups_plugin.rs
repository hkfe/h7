//! The default `groups` plugin (`plugin-registry/groups`): threads grouped
//! by repository, folder or tag, and the threads list (`agents`) showing
//! a heading per group.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::Arc;

use h7_lua::{Scripts, SessionInfo, Setup, Size, Ui, UiPiece};
use h7_protocol::Level;

const SIZE: Size = Size {
    columns: 100,
    rows: 30,
};

fn plugin(name: &str) -> (&'static str, &'static str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugin-registry")
        .join(name)
        .join("init.luau");
    let code = fs::read_to_string(file).unwrap();
    let file: &'static str = Box::leak(format!("{name}.luau").into_boxed_str());
    (file, Box::leak(code.into_boxed_str()))
}

fn thread(id: &str, cwd: &Path, since: u64) -> SessionInfo {
    SessionInfo {
        session_id: id.into(),
        title: format!("thread {id}"),
        cwd: cwd.display().to_string(),
        mode: "default".into(),
        since_ms: Some(since),
        ..SessionInfo::default()
    }
}

fn load(threads: Vec<SessionInfo>, with_groups: bool) -> Scripts {
    let mut bundled = vec![plugin("motion"), plugin("agents")];
    if with_groups {
        bundled.push(plugin("groups"));
    }
    let mut scripts = Scripts::load_with(Setup {
        bundled,
        sessions: Some(Arc::new(move || threads.clone())),
        window: Some(Arc::new(|_| Some(None))),
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    scripts
}

fn errors(output: &[Ui]) -> Vec<String> {
    (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Notice {
                text,
                level: Level::Error | Level::Warn,
            } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

fn notices(output: &[Ui]) -> Vec<String> {
    (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// The last list's rows: (id, name cell, whether a heading).
fn rows(output: &[Ui]) -> Vec<(String, String, bool)> {
    let rows = (output.iter().rev())
        .find_map(|u| match &u.piece {
            UiPiece::List { rows, .. } => Some(rows),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no list: {output:?}"));
    (rows.iter())
        .map(|row| {
            let name = match row.cells.get("name") {
                Some(h7_protocol::Cell::Spans(spans)) => {
                    spans.iter().map(|s| s.text.as_str()).collect()
                }
                _ => String::new(),
            };
            (row.id.clone(), name, row.heading)
        })
        .collect()
}

fn selected(output: &[Ui]) -> Option<String> {
    output.iter().rev().find_map(|u| match &u.piece {
        UiPiece::List { selected, .. } => Some(selected.clone()),
        _ => None,
    })?
}

/// A repository at `dir` whose origin is `url`, with a worktree at `tree`.
fn repo(dir: &Path, url: &str, tree: &Path) {
    let git = dir.join(".git");
    fs::create_dir_all(git.join("worktrees").join("wt")).unwrap();
    fs::write(
        git.join("config"),
        format!("[core]\n\tbare = false\n[remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"),
    )
    .unwrap();
    fs::create_dir_all(tree).unwrap();
    fs::write(
        tree.join(".git"),
        format!("gitdir: {}\n", git.join("worktrees").join("wt").display()),
    )
    .unwrap();
}

#[test]
fn threads_of_one_repository_and_its_worktrees_share_a_heading() {
    let temp = tempfile::tempdir().unwrap();
    let api = temp.path().join("api");
    let tree = temp.path().join("api-wt");
    repo(&api, "git@github.com:acme/api.git", &tree);
    fs::create_dir_all(api.join("src")).unwrap();
    let notes = temp.path().join("notes");
    fs::create_dir_all(&notes).unwrap();
    // Newest first: api/src, notes, the worktree, api.
    let threads = vec![
        thread("a1", &api, 10),
        thread("w1", &tree, 20),
        thread("n1", &notes, 30),
        thread("a2", &api.join("src"), 40),
    ];
    let mut scripts = load(threads, true);
    assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
    let output = scripts.take_output();
    assert_eq!(errors(&output), Vec::<String>::new());
    let rows = rows(&output);
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let api_key = format!("g:repo:{}", api.display()).replace('\\', "/");
    let notes_key = format!("g:dir:{}", notes.display());
    assert_eq!(
        ids,
        [
            api_key.as_str(),
            "t:a2",
            "t:w1",
            "t:a1",
            notes_key.as_str(),
            "t:n1"
        ]
    );
    assert_eq!(rows[0].1, "acme/api");
    assert!(rows[0].2 && rows[4].2 && !rows[1].2);
    assert_eq!(rows[4].1, "notes");
    // It opens on a thread, never on a heading; enter on one does nothing.
    assert_eq!(selected(&output).as_deref(), Some("t:a2"));
}

#[test]
fn one_group_or_no_groups_plugin_shows_no_headings() {
    let temp = tempfile::tempdir().unwrap();
    let threads = vec![thread("a", temp.path(), 10), thread("b", temp.path(), 20)];
    for with_groups in [true, false] {
        let mut scripts = load(threads.clone(), with_groups);
        assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
        let output = scripts.take_output();
        assert_eq!(errors(&output), Vec::<String>::new());
        let ids: Vec<String> = rows(&output).into_iter().map(|r| r.0).collect();
        assert_eq!(ids, ["t:b", "t:a"], "with groups: {with_groups}");
    }
}

#[test]
fn group_by_switches_the_grouping() {
    let temp = tempfile::tempdir().unwrap();
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    fs::create_dir_all(&one).unwrap();
    fs::create_dir_all(&two).unwrap();
    let threads = vec![thread("a", &one, 10), thread("b", &two, 20)];
    let mut scripts = load(threads, true);
    assert!(scripts.run_command("group", "by none", None));
    assert_eq!(notices(&scripts.take_output()), ["threads grouped by none"]);
    assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
    let ids: Vec<String> = rows(&scripts.take_output())
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(ids, ["t:b", "t:a"]);
    assert!(scripts.run_command("group", "by tag", None));
    let _ = scripts.take_output();
    assert!(scripts.view_key_from(Some(1), "threads", "esc", None, SIZE, None));
    assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
    // Untagged threads are one group: no heading.
    let ids: Vec<String> = rows(&scripts.take_output())
        .into_iter()
        .map(|r| r.0)
        .collect();
    assert_eq!(ids, ["t:b", "t:a"]);
    assert!(scripts.run_command("group", "by colour", None));
    assert_eq!(
        errors(&scripts.take_output()),
        ["group: by repo, folder, tag, none or default"]
    );
    assert!(scripts.run_command("group", "", None));
    assert_eq!(notices(&scripts.take_output()), ["threads grouped by tag"]);
}

#[test]
fn remote_names_and_tags_through_the_module() {
    let probe = r#"
local g = h7.require("groups")
local out = {}
for _, url in { "git@github.com:acme/api.git", "https://user:tok@github.com/acme/web?t=secret", "ssh://git@host:22/team/x.git/", "file:///srv/repos/solo", "nonsense", "https://tok@host" } do
  table.insert(out, tostring(g.remote_name(url)))
end
table.insert(out, #g.tags_of(nil) .. "" .. #g.tags_of("chat-1"))
table.insert(out, g.by())
table.insert(out, g.tidy("/a/b/../c/./d/"))
table.insert(out, g.tidy("C:\\x\\wt\\..\\api\\.git"))
h7.command("probe", "", function(_, ctx) ctx.notify(table.concat(out, " ")) end)
"#;
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![plugin("groups"), ("probe.luau", probe)],
        ..Setup::default()
    });
    assert_eq!(scripts.take_output(), []);
    assert!(scripts.run_command("probe", "", None));
    assert_eq!(
        notices(&scripts.take_output()),
        ["acme/api acme/web team/x nil nil nil 00 repo /a/c/d C:/x/api/.git"]
    );
}
