//! The shield: which paths hold a login, what is asked about, and texts
//! without folders, ids, names and emails.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use crate::support::{Home, home};
use h7_accounts::{ACCOUNT_GONE, EMAIL_GONE, FOLDER_GONE, FOLDERS, Provider, Reach, Shield};

const LOGIN: &str = ".credentials.json";

fn providers(main: &[PathBuf]) -> Vec<Provider> {
    vec![
        Provider {
            backend: "claude".into(),
            login_files: vec![LOGIN.into()],
            login_folders: vec!["anthropic".into()],
            main: main.to_vec(),
        },
        Provider {
            backend: "codex".into(),
            login_files: vec!["auth.json".into()],
            login_folders: Vec::new(),
            main: Vec::new(),
        },
    ]
}

fn shield(h: &Home) -> Shield {
    Shield::new(&h.path, providers(&[h.tmp.path().join("main")]))
}

fn put(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, "secret").unwrap();
}

#[test]
fn login_files_are_known_by_every_spelling_whether_or_not_they_exist() {
    let h = home();
    let work = h.ready("claude", "Work");
    let codex = h.ready("codex", "Work");
    let away = h.outside("away");
    let chosen = h.add_in("Away", &away).unwrap();
    let main = h.outside("main");
    let s = shield(&h);
    for exists in [false, true] {
        let f = &work.folder;
        let login = [
            f.join(LOGIN),
            f.join(LOGIN.to_uppercase()),
            f.join("projects").join("..").join(LOGIN),
            f.join(".").join(LOGIN),
            f.join("anthropic").join("credentials").join("x.json"),
            codex.folder.join("auth.json"),
            chosen.folder.join(LOGIN),
            main.join(LOGIN),
        ];
        for path in &login {
            assert!(s.is_login(path), "{exists} {path:?}");
        }
        let not = [
            f.join("settings.json"),
            f.join("projects").join(LOGIN),
            f.clone(),
            // The login of another provider's program.
            chosen.folder.join("auth.json"),
            h.tmp.path().join(LOGIN),
            main.join("projects").join("a.jsonl"),
        ];
        for path in &not {
            assert!(!s.is_login(path), "{exists} {path:?}");
        }
        if !exists {
            for path in [
                f.join(LOGIN),
                codex.folder.join("auth.json"),
                main.join(LOGIN),
            ] {
                put(&path);
            }
            std::fs::create_dir_all(f.join("projects")).unwrap();
        }
    }
}

#[test]
fn a_login_left_in_h7_s_folder_is_one_though_no_list_names_it() {
    let h = home();
    let s = shield(&h);
    let left = h.path.join(FOLDERS).join("claude.zzzzzzzz");
    assert!(s.is_login(&left.join(LOGIN)));
    assert!(s.is_login(&left.join("auth.json")));
    assert!(!s.is_login(&left.join("notes.txt")));
}

#[cfg(unix)]
#[test]
fn links_do_not_get_past_it() {
    let h = home();
    let work = h.ready("claude", "Work");
    let login = work.folder.join(LOGIN);
    put(&login);
    let repo = h.outside("repo");
    let s = shield(&h);
    std::os::unix::fs::symlink(&login, repo.join("a.txt")).unwrap();
    std::os::unix::fs::symlink(&work.folder, repo.join("dir")).unwrap();
    std::fs::hard_link(&login, repo.join("b.txt")).unwrap();
    std::fs::write(repo.join("c.txt"), "x").unwrap();
    std::fs::hard_link(repo.join("c.txt"), repo.join("d.txt")).unwrap();
    assert!(s.is_login(&repo.join("a.txt")));
    assert!(s.is_login(&repo.join("dir").join(LOGIN)));
    assert!(s.is_login(&repo.join("b.txt")));
    assert!(!s.is_login(&repo.join("c.txt")));
    assert!(s.guards(&repo.join("dir").join("new.txt"), &repo));
    assert_eq!(s.reach(&repo.join("dir")), Reach::Login);
}

#[test]
fn the_list_is_read_again_when_it_changes_and_kept_when_it_breaks() {
    let h = home();
    let s = shield(&h);
    let away = h.outside("away");
    assert!(!s.is_login(&away.join(LOGIN)));
    assert!(s.readable());
    h.add_in("Away", &away).unwrap();
    assert!(s.is_login(&away.join(LOGIN)));
    let good = h.text();
    h.write("not toml [");
    assert!(!s.readable());
    assert!(s.is_login(&away.join(LOGIN)), "the last good list holds");
    assert!(
        !s.for_log(&format!("at {}/x", away.display()))
            .contains("away")
    );
    h.write(&good);
    assert!(s.readable());
}

#[test]
fn a_removed_account_stays_protected() {
    let h = home();
    let away = h.outside("away");
    let gone = h.add_in("Away", &away).unwrap();
    h.file.update(|a| a.remove(gone.id.as_str())).unwrap();
    let s = shield(&h);
    assert!(s.is_login(&away.join(LOGIN)));
    assert!(s.guards(&away.join("x"), h.tmp.path()));
}

#[test]
fn writes_to_h7_s_home_and_the_login_folders_are_guarded() {
    let h = home();
    let work = h.ready("claude", "Work");
    let away = h.outside("away");
    h.add_in("Away", &away).unwrap();
    let (main, repo) = (h.outside("main"), h.outside("repo"));
    let s = shield(&h);
    for path in [
        h.file.path().to_owned(),
        h.path.join("clients.toml"),
        h.path.join("config.toml"),
        work.folder.join("settings.json"),
        work.folder.join("new").join("deep.txt"),
        away.join("settings.json"),
        main.join("settings.json"),
        repo.join("..").join("away").join("x"),
    ] {
        assert!(s.guards(&path, &repo), "{path:?}");
    }
    for path in [
        repo.join("a.rs"),
        h.tmp.path().join("away2").join("x"),
        h.tmp.path().to_owned(),
    ] {
        assert!(!s.guards(&path, &repo), "{path:?}");
    }
    // A thread that works inside the home (a worktree H7 made there).
    let tree = h.path.join("worktrees").join("w");
    std::fs::create_dir_all(&tree).unwrap();
    assert!(!s.guards(&tree.join("a.rs"), &tree));
    for path in [
        h.file.path().to_owned(),
        h.path.join("clients.toml"),
        work.folder.join("x"),
    ] {
        assert!(s.guards(&path, &tree), "{path:?}");
    }
}

#[test]
fn a_search_over_a_login_is_told_from_one_above_it() {
    let h = home();
    let work = h.ready("claude", "Work");
    let away = h.outside("away");
    h.add_in("Away", &away).unwrap();
    let repo = h.outside("repo");
    let s = shield(&h);
    // On Windows `/` may be another drive's.
    let root = h.tmp.path().ancestors().last().unwrap().to_owned();
    for (path, reach) in [
        (work.folder.clone(), Reach::Login),
        (work.folder.join(LOGIN), Reach::Login),
        (h.path.join(FOLDERS), Reach::Login),
        (h.path.clone(), Reach::Login),
        (away, Reach::Login),
        (h.tmp.path().to_owned(), Reach::Above),
        (root, Reach::Above),
        (repo, Reach::Clear),
        (work.folder.join("projects"), Reach::Clear),
    ] {
        assert_eq!(s.reach(&path), reach, "{path:?}");
    }
}

#[test]
fn texts_lose_folders_ids_names_and_emails() {
    let h = home();
    let work = h.ready("claude", "Work");
    let long = h.ready("claude", "Work at home");
    let s = shield(&h);
    let dir = work.folder.display();
    let id = work.id.as_str();
    for (text, want) in [
        (
            format!("open {dir}/projects/a b.jsonl: denied"),
            format!("open {FOLDER_GONE}: denied"),
        ),
        (
            format!("{{\"path\":\"{dir}/x\",\"n\":1}}"),
            format!("{{\"path\":\"{FOLDER_GONE}\",\"n\":1}}"),
        ),
        (
            format!("start account={id} now"),
            format!("start account=claude.{ACCOUNT_GONE} now"),
        ),
        (format!("[{}]", long.id), format!("[claude.{ACCOUNT_GONE}]")),
        (
            "signed in as a.b+c@example.co.uk.".into(),
            format!("signed in as {EMAIL_GONE}."),
        ),
        (
            "Work, Work at home".into(),
            format!("{ACCOUNT_GONE}, {ACCOUNT_GONE}"),
        ),
        // Not ours.
        (
            "Working at rework; claude.md, claude.toml".into(),
            "Working at rework; claude.md, claude.toml".into(),
        ),
        (
            "npm i h7@0.6.0 @scope/x".into(),
            "npm i h7@0.6.0 @scope/x".into(),
        ),
        (String::new(), String::new()),
    ] {
        assert_eq!(s.for_log(&text), want, "{text}");
    }
    assert_eq!(s.for_log("at work"), "at work");
    assert_eq!(s.for_report("at WORK"), format!("at {ACCOUNT_GONE}"));
}

#[test]
fn a_name_that_looks_like_a_marker_or_holds_odd_characters_does_not_spoil_the_text() {
    let h = home();
    h.ready("claude", "email");
    h.ready("claude", "\u{c9}t\u{e9} (2)");
    let s = shield(&h);
    assert_eq!(s.for_report("x@example.com"), EMAIL_GONE);
    assert_eq!(
        s.for_report("in \u{e9}T\u{c9} (2)!"),
        format!("in {ACCOUNT_GONE}!")
    );
    let plain = s.for_report("\u{e0a0}\u{e0a1}");
    assert!(!plain.contains('<'), "{plain}");
}

#[test]
fn a_handoff_loses_only_the_folders() {
    let h = home();
    let work = h.ready("claude", "Work");
    let s = shield(&h);
    let text = format!(
        "read {}/a.txt for Work, a@example.com",
        work.folder.display()
    );
    let got = s.without_folders(&text);
    assert_eq!(got, format!("read {FOLDER_GONE} for Work, a@example.com"));
    assert!(matches!(
        s.without_folders("nothing"),
        std::borrow::Cow::Borrowed(_)
    ));
}

#[test]
fn any_text_is_cleaned_without_a_panic_and_leaves_no_folder() {
    use proptest::prelude::*;
    let h = home();
    let work = h.ready("claude", "\u{c9}t\u{e9}");
    let s = shield(&h);
    let dir = work.folder.display().to_string();
    let id = work.id.to_string();
    proptest!(ProptestConfig::with_cases(64), |(a in ".{0,20}", b in ".{0,20}")| {
        let got = s.for_report(&format!("{a} {dir} {b} {id} {a}\u{c9}t\u{e9}"));
        prop_assert!(!got.contains(&dir), "{}", got);
        prop_assert!(!got.contains(&id), "{}", got);
    });
}

#[test]
fn a_name_that_holds_an_email_leaves_nothing_of_itself() {
    let h = home();
    h.ready("claude", "Acme anna@acme.com");
    let s = shield(&h);
    let text = "Acme anna@acme.com is signed out";
    let (log, report) = (s.for_log(text), s.for_report(text));
    assert_eq!(log, format!("{ACCOUNT_GONE} is signed out"));
    assert_eq!(report, log);
    // Another address stays one.
    assert_eq!(s.for_log("by jo.anna@acme.com"), format!("by {EMAIL_GONE}"));
}

#[test]
fn a_name_that_is_an_email_is_cut_whole() {
    let h = home();
    h.ready("claude", "anna@acme.com");
    let s = shield(&h);
    let report = s.for_report("anna@acme.com is signed out");
    assert!(
        !report.contains("anna") && !report.contains("acme"),
        "{report}"
    );
}

#[test]
fn the_names_before_a_rename_are_cut_from_an_old_record() {
    let h = home();
    let work = h.ready("claude", "Acme Corp");
    h.file
        .update(|a| a.rename(work.id.as_str(), "Office"))
        .unwrap();
    h.file
        .update(|a| a.rename(work.id.as_str(), "Desk"))
        .unwrap();
    let report = shield(&h).for_report("Moved to Acme Corp, then Office");
    assert_eq!(
        report,
        format!("Moved to {ACCOUNT_GONE}, then {ACCOUNT_GONE}")
    );
}
