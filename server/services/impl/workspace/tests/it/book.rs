#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_kernel::WorkspaceRef;
use h7_svc_workspace::{AddError, WorkspaceBook};

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap()
}

fn folder(base: &Path, name: &str) -> PathBuf {
    let p = base.join(name);
    std::fs::create_dir_all(&p).unwrap();
    canon(&p)
}

fn handle(s: &str) -> WorkspaceRef {
    s.parse().unwrap()
}

#[test]
fn names_are_workspace_ref_segments() {
    let dir = tempfile::tempdir().unwrap();
    let root = folder(dir.path(), "r");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    let too_long = "x".repeat(129);
    for bad in ["bad name", "", ".", "..", "a/b", "a:b", too_long.as_str()] {
        assert!(
            matches!(book.add(bad, root.clone()), Err(AddError::BadName(_))),
            "{bad:?} is not a name"
        );
    }
    assert!(book.entries().is_empty(), "a refused name adds nothing");
    assert!(
        !dir.path().join("workspaces.toml").exists(),
        "a refused name writes nothing"
    );
    let long = "x".repeat(128);
    let (h, added) = book.add(&long, root).unwrap();
    assert!(added);
    assert_eq!(h.name(), long);
    assert_eq!(h.to_string(), format!("ws://you/laptop/{long}"));
}

#[test]
fn add_persists_and_a_new_book_reads_it() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let b = folder(dir.path(), "b");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(
        book.add("zed", b.clone()).unwrap(),
        (handle("ws://you/laptop/zed"), true)
    );
    assert_eq!(
        book.add("alpha", a.clone()).unwrap(),
        (handle("ws://you/laptop/alpha"), true)
    );
    let names: Vec<String> = book.entries().iter().map(|(h, _)| h.to_string()).collect();
    assert_eq!(
        names,
        ["ws://you/laptop/alpha", "ws://you/laptop/zed"],
        "sorted by name"
    );

    let reopened = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(reopened.entries(), book.entries());
    assert_eq!(reopened.root(&handle("ws://you/laptop/alpha")), Some(a));
    assert_eq!(reopened.root(&handle("ws://you/laptop/zed")), Some(b));
    assert_eq!(reopened.root(&handle("ws://you/laptop/none")), None);
    assert_eq!(
        reopened.root(&handle("ws://someone/laptop/alpha")),
        None,
        "another owner's"
    );
    assert_eq!(
        reopened.root(&handle("ws://you/desk/alpha")),
        None,
        "another node's"
    );
    assert!(
        reopened.root(&handle("ws://you/laptop/alpha@r1")).is_some(),
        "a rev names the same folder"
    );
}

#[test]
fn a_named_folder_keeps_its_name_and_a_taken_name_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let b = folder(dir.path(), "b");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    book.add("a", a.clone()).unwrap();
    assert_eq!(
        book.add("other", a).unwrap(),
        (handle("ws://you/laptop/a"), false),
        "the folder already has a name"
    );
    match book.add("a", b) {
        Err(AddError::NameTaken(name)) => assert_eq!(name, "a"),
        other => panic!("{other:?}"),
    }
    assert_eq!(book.entries().len(), 1);
}

#[test]
fn book_keeps_hand_edits_and_other_keys() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspaces.toml");
    let a = folder(dir.path(), "a");
    let b = folder(dir.path(), "b");
    let c = folder(dir.path(), "c");
    let mut first: toml::Table = "[other]\nkeep = 1\n\n[workspaces]\n".parse().unwrap();
    first["workspaces"]
        .as_table_mut()
        .unwrap()
        .insert("a".into(), a.to_str().unwrap().into());
    std::fs::write(&file, toml::to_string(&first).unwrap()).unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(book.entries().len(), 1);

    // The user adds a name by hand while the server runs.
    let mut edited = first.clone();
    edited["workspaces"]
        .as_table_mut()
        .unwrap()
        .insert("b".into(), b.to_str().unwrap().into());
    std::fs::write(&file, toml::to_string(&edited).unwrap()).unwrap();

    assert!(
        matches!(book.add("b", c.clone()), Err(AddError::NameTaken(_))),
        "the disk wins"
    );
    book.add("c", c.clone()).unwrap();
    let doc: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    assert_eq!(
        doc["other"]["keep"].as_integer(),
        Some(1),
        "other keys are kept"
    );
    let ws = doc["workspaces"].as_table().unwrap();
    let mut names: Vec<&String> = ws.keys().collect();
    names.sort();
    assert_eq!(names, ["a", "b", "c"]);
    assert_eq!(
        book.root(&handle("ws://you/laptop/b")),
        Some(b),
        "memory follows the disk"
    );
    assert_eq!(book.entries().len(), 3);

    // A file broken after open is never clobbered.
    std::fs::write(&file, "workspaces = [not toml").unwrap();
    let d = folder(dir.path(), "d");
    assert!(matches!(book.add("d", d), Err(AddError::Io(_))));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "workspaces = [not toml"
    );
    assert_eq!(
        book.entries().len(),
        3,
        "memory is unchanged by a failed add"
    );
}

#[test]
fn a_broken_file_fails_open_and_odd_entries_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspaces.toml");
    std::fs::write(&file, "[workspaces\n").unwrap();
    assert!(WorkspaceBook::open(dir.path(), "you", "laptop").is_err());

    let a = folder(dir.path(), "a");
    let missing = dir.path().join("gone");
    let mut ws = toml::Table::new();
    ws.insert("a".into(), a.to_str().unwrap().into());
    ws.insert("bad name".into(), a.to_str().unwrap().into());
    ws.insert("num".into(), toml::Value::Integer(3));
    ws.insert("gone".into(), missing.to_str().unwrap().into());
    let mut doc = toml::Table::new();
    doc.insert("workspaces".into(), toml::Value::Table(ws));
    std::fs::write(&file, toml::to_string(&doc).unwrap()).unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    let names: Vec<String> = book
        .entries()
        .iter()
        .map(|(h, _)| h.name().to_owned())
        .collect();
    assert_eq!(
        names,
        ["a", "gone"],
        "a bad name and a non-string are skipped"
    );
    assert_eq!(
        book.root(&handle("ws://you/laptop/gone")),
        Some(missing),
        "a missing folder is kept as written"
    );

    // `workspaces` that is not a table is refused, not overwritten.
    std::fs::write(&file, "workspaces = 3\n").unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert!(book.entries().is_empty());
    assert!(matches!(book.add("a", a), Err(AddError::Io(_))));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "workspaces = 3\n");
}

#[test]
fn roots_are_canonical_on_load() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let written = dir.path().join("a").join(".").join("..").join("a");
    let mut ws = toml::Table::new();
    ws.insert("a".into(), written.to_str().unwrap().into());
    let mut doc = toml::Table::new();
    doc.insert("workspaces".into(), toml::Value::Table(ws));
    std::fs::write(
        dir.path().join("workspaces.toml"),
        toml::to_string(&doc).unwrap(),
    )
    .unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(book.root(&handle("ws://you/laptop/a")), Some(a.clone()));
    assert_eq!(
        book.handle_for(&a.join("x")),
        Some(handle("ws://you/laptop/a"))
    );
}

#[test]
fn handle_for_picks_the_deepest_root() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let ab = folder(&a, "b");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    book.add("outer", a.clone()).unwrap();
    book.add("inner", ab.clone()).unwrap();
    assert_eq!(
        book.handle_for(&ab.join("c")),
        Some(handle("ws://you/laptop/inner"))
    );
    assert_eq!(book.handle_for(&ab), Some(handle("ws://you/laptop/inner")));
    assert_eq!(
        book.handle_for(&a.join("bc")),
        Some(handle("ws://you/laptop/outer"))
    );
    assert_eq!(book.handle_for(&a), Some(handle("ws://you/laptop/outer")));
    assert_eq!(book.handle_for(dir.path()), None);
    let bc = PathBuf::from(format!("{}c", ab.display()));
    assert_eq!(
        book.handle_for(&bc),
        Some(handle("ws://you/laptop/outer")),
        "component-wise: a/bc is not in a/b"
    );
}

#[test]
fn concurrent_adds_all_land() {
    let dir = tempfile::tempdir().unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    let roots: Vec<PathBuf> = (0..16)
        .map(|i| folder(dir.path(), &format!("f{i}")))
        .collect();
    std::thread::scope(|s| {
        for (i, root) in roots.iter().enumerate() {
            let book = Arc::clone(&book);
            s.spawn(move || book.add(&format!("n{i}"), root.clone()).unwrap());
        }
    });
    assert_eq!(book.entries().len(), 16);
    let reopened = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(reopened.entries(), book.entries());
}

#[test]
fn add_error_messages_name_the_problem() {
    assert!(
        AddError::NameTaken("a".into())
            .to_string()
            .contains("\"a\"")
    );
    assert!(
        AddError::BadName("b c".into())
            .to_string()
            .contains("\"b c\"")
    );
}

fn write_book(dir: &Path, entries: &[(&str, toml::Value)]) {
    let mut ws = toml::Table::new();
    for (k, v) in entries {
        ws.insert((*k).into(), v.clone());
    }
    let mut doc = toml::Table::new();
    doc.insert("workspaces".into(), toml::Value::Table(ws));
    std::fs::write(dir.join("workspaces.toml"), toml::to_string(&doc).unwrap()).unwrap();
}

#[test]
fn a_relative_root_is_skipped_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    write_book(dir.path(), &[("rel", "src".into())]);
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert!(
        book.entries().is_empty(),
        "a relative root is not a jail root"
    );
    assert!(matches!(
        book.add("rel", a.clone()),
        Err(AddError::NameTaken(_))
    ));
    book.add("a", a).unwrap();
    let doc: toml::Table = std::fs::read_to_string(dir.path().join("workspaces.toml"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        doc["workspaces"]["rel"].as_str(),
        Some("src"),
        "kept as written"
    );
}

#[test]
fn a_skipped_entry_keeps_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    write_book(dir.path(), &[("num", toml::Value::Integer(3))]);
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert!(book.entries().is_empty());
    match book.add("num", a) {
        Err(AddError::NameTaken(name)) => assert_eq!(name, "num"),
        other => panic!("{other:?}"),
    }
    let doc: toml::Table = std::fs::read_to_string(dir.path().join("workspaces.toml"))
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        doc["workspaces"]["num"].as_integer(),
        Some(3),
        "the user's value is not replaced"
    );
}

#[test]
fn a_root_missing_at_open_matches_once_it_exists() {
    let dir = tempfile::tempdir().unwrap();
    // Written without the `\\?\` prefix canonical paths have on Windows.
    let base = canon(dir.path());
    let base = base.to_str().unwrap().trim_start_matches(r"\\?\");
    let later = Path::new(base).join("later");
    write_book(dir.path(), &[("later", later.to_str().unwrap().into())]);
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    let made = folder(dir.path(), "later");
    assert_eq!(
        book.handle_for(&made.join("x")),
        Some(handle("ws://you/laptop/later")),
        "the written root and the canonical path compare as one"
    );
    assert_eq!(
        book.add("again", made).unwrap(),
        (handle("ws://you/laptop/later"), false),
        "the same folder keeps its name"
    );
}

#[cfg(windows)]
#[test]
fn handle_for_ignores_case_and_the_verbatim_prefix_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    book.add("a", a.clone()).unwrap();
    let plain = a
        .to_str()
        .unwrap()
        .trim_start_matches(r"\\?\")
        .to_uppercase();
    assert_eq!(
        book.handle_for(&Path::new(&plain).join("x")),
        Some(handle("ws://you/laptop/a"))
    );
}

#[cfg(windows)]
#[test]
fn a_share_root_is_kept_as_written() {
    let dir = tempfile::tempdir().unwrap();
    write_book(dir.path(), &[("s", r"\\host\share\x".into())]);
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(
        book.root(&handle("ws://you/laptop/s")),
        Some(PathBuf::from(r"\\host\share\x"))
    );
}

#[cfg(unix)]
#[test]
fn add_keeps_the_files_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let a = folder(dir.path(), "a");
    let file = dir.path().join("workspaces.toml");
    std::fs::write(&file, "[workspaces]\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    book.add("a", a).unwrap();
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o644);
}

#[test]
fn an_io_error_says_what_to_do() {
    let text = AddError::Io(std::io::Error::other("boom")).to_string();
    assert!(text.contains("boom"), "{text}");
    assert!(text.contains("check that"), "{text}");
}

#[test]
fn adopt_names_a_folder_no_workspace_holds() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let proj = folder(&home, "proj");
    let other = folder(dir.path(), "else/proj");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();

    let h = book.adopt(&proj, Some(&home)).unwrap().unwrap();
    assert_eq!(h, handle("ws://you/laptop/proj"));
    assert_eq!(book.handle_for(&proj), Some(h.clone()));
    // Kept on disk, so the next server has it.
    let again = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(again.handle_for(&proj), Some(h));

    // A folder a workspace holds, itself or below it, is left alone.
    assert_eq!(book.adopt(&proj, Some(&home)).unwrap(), None);
    let sub = folder(&proj, "src");
    assert_eq!(book.adopt(&sub, Some(&home)).unwrap(), None);

    // Another folder of the same name gets the next free one.
    let h2 = book.adopt(&other, Some(&home)).unwrap().unwrap();
    assert_eq!(h2, handle("ws://you/laptop/proj-2"));
    assert_eq!(book.entries().len(), 2);
}

#[test]
fn adopt_never_names_the_home_folder_or_a_root() {
    let dir = tempfile::tempdir().unwrap();
    let home = folder(dir.path(), "home");
    let book = WorkspaceBook::open(dir.path(), "you", "laptop").unwrap();
    assert_eq!(book.adopt(&home, Some(&home)).unwrap(), None);
    let root: PathBuf = home.ancestors().last().unwrap().to_path_buf();
    assert_eq!(book.adopt(&root, None).unwrap(), None);
    assert_eq!(book.adopt(Path::new("relative"), None).unwrap(), None);
    assert!(book.entries().is_empty());
    assert!(!dir.path().join("workspaces.toml").exists());
}
