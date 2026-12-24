//! The default `groups` plugin (`plugins/groups`): threads grouped
//! by repository, folder or tag. The threads list's headings are the
//! agents plugin's (`plugins/agents/tests/threads.spec.luau`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::{Scripts, Setup, Ui, UiPiece};
use h7_protocol::Level;

fn plugin(name: &str) -> (&'static str, &'static str) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(name)
        .join("init.luau");
    let code = fs::read_to_string(file).unwrap();
    let file: &'static str = Box::leak(format!("{name}.luau").into_boxed_str());
    (file, Box::leak(code.into_boxed_str()))
}

/// The groups plugin with a probe whose `/probe` notifies, for each
/// folder in `cwds`, `group_of`'s key and label (`-` when none).
fn load(cwds: &[&Path]) -> Scripts {
    let list: Vec<String> = (cwds.iter())
        .map(|c| format!("{:?}", c.display().to_string()))
        .collect();
    let probe = format!(
        r#"
local g = h7.require("groups")
h7.command("probe", "", function(_, ctx)
  local out = {{}}
  for _, cwd in {{ {} }} do
    local group = g.group_of({{ cwd = cwd }})
    table.insert(out, if group then group.key .. "=" .. group.label else "-")
  end
  ctx.notify(table.concat(out, " | "))
end)
"#,
        list.join(", ")
    );
    let probe: &'static str = Box::leak(probe.into_boxed_str());
    let mut scripts = Scripts::load_with(Setup {
        bundled: vec![plugin("groups"), ("probe.luau", probe)],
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

fn probe(scripts: &mut Scripts) -> String {
    assert!(scripts.run_command("probe", "", None));
    let mut found = notices(&scripts.take_output());
    assert_eq!(found.len(), 1, "{found:?}");
    found.remove(0)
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
fn threads_of_one_repository_and_its_worktrees_share_a_group() {
    let temp = tempfile::tempdir().unwrap();
    let api = temp.path().join("api");
    let tree = temp.path().join("api-wt");
    repo(&api, "git@github.com:acme/api.git", &tree);
    fs::create_dir_all(api.join("src")).unwrap();
    let notes = temp.path().join("notes");
    fs::create_dir_all(&notes).unwrap();
    let mut scripts = load(&[&api, &tree, &api.join("src"), &notes]);
    let api_key = format!("repo:{}", api.display()).replace('\\', "/");
    let notes_key = format!("dir:{}", notes.display());
    assert_eq!(
        probe(&mut scripts),
        format!("{api_key}=acme/api | {api_key}=acme/api | {api_key}=acme/api | {notes_key}=notes")
    );
}

#[test]
fn group_by_switches_the_grouping() {
    let temp = tempfile::tempdir().unwrap();
    let one = temp.path().join("one");
    fs::create_dir_all(&one).unwrap();
    let mut scripts = load(&[&one]);
    assert!(scripts.run_command("group", "by none", None));
    assert_eq!(notices(&scripts.take_output()), ["threads grouped by none"]);
    assert_eq!(probe(&mut scripts), "-");
    assert!(scripts.run_command("group", "by tag", None));
    let _ = scripts.take_output();
    // Untagged threads are one group.
    assert_eq!(probe(&mut scripts), "tag:=untagged");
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
