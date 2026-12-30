//! The file: what it holds, what it refuses, and that no change is lost.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Barrier;

use crate::support::{code, home, new};
use h7_accounts::{AccountId, AccountsError, AccountsFile, FILE, FOLDERS};
#[cfg(unix)]
use h7_accounts::{LOCK, MARKER};

const HEAD: &str = "version = 1\nhome = '/h'\n";

#[test]
fn a_home_without_the_file_has_no_accounts_and_reading_makes_none() {
    let h = home();
    let none = h.read();
    assert!(none.all().is_empty());
    assert_eq!(none.default_for("claude"), "claude");
    assert_eq!(
        none.find("claude", "Claude Code", "Main").unwrap(),
        "claude"
    );
    none.check_main("claude", Some("/anything".as_ref()), None)
        .unwrap();
    assert_eq!(std::fs::read_dir(&h.path).unwrap().count(), 0);
}

#[test]
fn any_number_of_accounts_is_kept_in_order_each_with_its_own_folder() {
    for count in [0, 1, 5, 50] {
        let h = home();
        let added: Vec<_> = (0..count)
            .map(|n| h.ready("claude", &format!("Account {n}")))
            .collect();
        let other = h.ready("codex", "Account 0");
        let read = h.read();
        assert_eq!(read.of("claude").cloned().collect::<Vec<_>>(), added);
        assert_eq!(read.of("codex").collect::<Vec<_>>(), [&other]);
        assert_eq!(read.folders().len(), count + 1);
        for (n, a) in added.iter().enumerate() {
            assert_eq!(read.usable(a.id.as_str()).unwrap(), a);
            let found = read.find("claude", "Claude Code", &format!("ACCOUNT {n}"));
            assert_eq!(found.unwrap(), a.id.as_str());
        }
        // Removing one leaves every other as it was.
        if let Some(gone) = added.get(count / 2) {
            h.file.update(|a| a.remove(gone.id.as_str())).unwrap();
            let read = h.read();
            assert_eq!(read.of("claude").count(), count - 1);
            assert_eq!(code(read.usable(gone.id.as_str())), "h7/account_missing");
            for a in added.iter().filter(|a| a.id != gone.id) {
                read.usable(a.id.as_str()).unwrap();
            }
        }
    }
}

#[test]
fn the_file_of_the_design_is_read() {
    let h = home();
    let here = h.path.to_str().unwrap();
    h.write(&format!(
        r#"version = 1
home = '{here}'

[default]
claude = "claude.k7fm2q9x"

[main]
claude = ""

[[account]]
id = "claude.k7fm2q9x"
name = "Work"
folder = '{here}/accounts/claude.k7fm2q9x'
made_by_h7 = true
ready = true
login = 1
removed = false

[[agreed]]
from = "claude"
to = "claude.k7fm2q9x"
"#
    ));
    let read = h.read();
    assert_eq!(read.default_for("claude"), "claude.k7fm2q9x");
    assert_eq!(read.main_folder("claude"), Some(""));
    assert_eq!(read.name_of("claude.k7fm2q9x"), Some("Work"));
    assert!(read.has_agreed("claude", "claude.k7fm2q9x"));
    assert!(!read.has_agreed("claude.k7fm2q9x", "claude"));
    // It also comes back from a rewrite, whatever was changed.
    h.file
        .update(|a| a.rename("claude.k7fm2q9x", "Office"))
        .unwrap();
    let again = h.read();
    assert_eq!(again.name_of("claude.k7fm2q9x"), Some("Office"));
    assert_eq!(again.agreed(), read.agreed());
    assert_eq!(again.default_for("claude"), "claude.k7fm2q9x");
}

#[test]
fn a_file_h7_cannot_read_is_refused_and_never_overwritten() {
    let account = "[[account]]\nid = 'claude.aaaaaaaa'\nfolder = '/x'\n";
    let named = |name: &str| format!("{HEAD}{account}name = \"{name}\"\n");
    let cases: Vec<(&str, String, &str)> = vec![
        ("empty", String::new(), "line 1"),
        ("no version", "home = '/h'\n".into(), "line 1"),
        ("no home", "version = 1\n".into(), "line 1"),
        ("broken", format!("{HEAD}[default\n"), "line 3"),
        ("newer", "version = 2\nnew = true\n".into(), "version 2"),
        (
            "unknown field",
            format!(
                "{HEAD}[[account]]\nid = 'claude.aaaaaaaa'\nname = 'A'\nfolder = '/x'\ntoken = 's'\n"
            ),
            "line 7",
        ),
        (
            "bad id",
            format!("{HEAD}[[account]]\nid = 'claude'\nname = 'A'\nfolder = '/x'\n"),
            "line 4",
        ),
        (
            "negative count",
            format!("{HEAD}{account}name = 'A'\nlogin = -1\n"),
            "line 7",
        ),
        (
            "id twice",
            format!("{HEAD}{account}name = 'A'\n{account}name = 'B'\n"),
            "account number 2",
        ),
        (
            "name twice",
            format!(
                "{HEAD}{account}name = 'A'\n[[account]]\nid = 'claude.bbbbbbbb'\nfolder = '/y'\nname = 'a'\n"
            ),
            "account number 2",
        ),
        ("name main", named("Main"), "account number 1"),
        (
            "name with an escape",
            named("a\\u001b[31m"),
            "account number 1",
        ),
        ("empty name", named(""), "account number 1"),
        (
            "default is no account",
            format!("{HEAD}[default]\nclaude = 'claude.aaaaaaaa'\n"),
            "[default]",
        ),
        (
            "default of another provider",
            format!("{HEAD}[default]\ncodex = 'claude.aaaaaaaa'\n{account}name = 'A'\n"),
            "[default]",
        ),
        (
            "default was removed",
            format!(
                "{HEAD}[default]\nclaude = 'claude.aaaaaaaa'\n{account}name = 'A'\nremoved = true\n"
            ),
            "[default]",
        ),
        (
            "main of no provider",
            format!("{HEAD}[main]\n'a.b' = ''\n"),
            "[main]",
        ),
        (
            "agreed with no login",
            format!("{HEAD}[[agreed]]\nfrom = 'claude'\nto = 'x.y'\n"),
            "[[agreed]]",
        ),
    ];
    for (what, text, at) in cases {
        let h = home();
        h.write(&text);
        let error = h.file.read().unwrap_err();
        assert_eq!(error.code(), "h7/account_list_unreadable", "{what}");
        assert!(error.to_string().contains(at), "{what}: {error}");
        let changed = h.file.add(&new("claude", "Work"));
        assert_eq!(code(changed), "h7/account_list_unreadable", "{what}");
        assert_eq!(h.text(), text, "{what}");
        assert!(!h.path.join(FOLDERS).exists(), "{what}");
    }
}

#[test]
fn an_unreadable_file_is_described_without_what_it_holds() {
    let h = home();
    h.write(&format!("{HEAD}[default]\nclaude = 'secret-name'\n"));
    assert!(
        !h.file
            .read()
            .unwrap_err()
            .to_string()
            .contains("secret-name")
    );
    h.write(&format!("{HEAD}[[account]]\nid = 'secret-name'\n"));
    assert!(
        !h.file
            .read()
            .unwrap_err()
            .to_string()
            .contains("secret-name")
    );
}

#[test]
fn what_is_not_a_text_file_is_unreadable_not_empty() {
    let h = home();
    std::fs::write(h.file.path(), [0xff, 0xfe, 0x00]).unwrap();
    assert_eq!(code(h.file.read()), "h7/account_list_unreadable");
    std::fs::remove_file(h.file.path()).unwrap();
    std::fs::create_dir(h.file.path()).unwrap();
    assert_eq!(code(h.file.read()), "h7/account_list_unreadable");
    assert_eq!(
        code(h.file.add(&new("claude", "A"))),
        "h7/account_list_unreadable"
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_a_file_that_is_gone_is_unreadable_not_empty() {
    let h = home();
    std::os::unix::fs::symlink(h.path.join("not-mounted"), h.file.path()).unwrap();
    assert_eq!(code(h.file.read()), "h7/account_list_unreadable");
}

#[test]
fn an_editor_s_byte_order_mark_and_windows_line_ends_are_read() {
    let h = home();
    let work = h.ready("claude", "Work");
    h.write(&format!("\u{feff}{}", h.text().replace('\n', "\r\n")));
    assert_eq!(h.read().usable(work.id.as_str()).unwrap(), &work);
}

/// The two programs of the design's case 31, as threads: each has its own
/// handle on the lock file, which is what the lock goes by.
#[test]
fn changes_made_at_once_are_all_kept() {
    let h = home();
    let start = Barrier::new(8);
    std::thread::scope(|s| {
        for n in 0..8 {
            let (start, path) = (&start, &h.path);
            s.spawn(move || {
                let file = AccountsFile::new(path);
                start.wait();
                for m in 0..3 {
                    file.add(&new("claude", &format!("a{n}-{m}"))).unwrap();
                }
            });
        }
    });
    assert_eq!(h.read().of("claude").count(), 24);
}

#[test]
fn only_one_of_two_accounts_added_at_once_gets_the_name() {
    let h = home();
    let start = Barrier::new(4);
    let won = std::thread::scope(|s| {
        let threads: Vec<_> = (0..4)
            .map(|_| {
                s.spawn(|| {
                    start.wait();
                    h.file.add(&new("claude", "Work")).is_ok()
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .filter(|won| *won)
            .count()
    });
    assert_eq!(won, 1);
    assert_eq!(std::fs::read_dir(h.path.join(FOLDERS)).unwrap().count(), 1);
}

#[test]
fn a_change_that_fails_or_changes_nothing_leaves_the_file_as_it_was() {
    let h = home();
    let work = h.ready("claude", "Work");
    // Not even its comments are lost.
    h.write(&format!("# mine\n{}", h.text()));
    let before = h.text();
    let failed = h.file.update(|a| {
        a.remove(work.id.as_str())?;
        a.rename("claude.zzzzzzzz", "X")
    });
    assert_eq!(code(failed), "h7/account_unknown");
    h.file.update(|a| a.set_default("claude")).unwrap();
    assert_eq!(h.text(), before);
}

/// Something that cannot be replaced stands in for a full disk: a folder
/// with a file in it where the file goes would be unreadable, so the home
/// is made read-only instead.
#[cfg(unix)]
#[test]
fn a_disk_that_takes_no_file_keeps_the_old_one_and_leaves_no_folder() {
    use std::os::unix::fs::PermissionsExt;
    let h = home();
    h.ready("claude", "Work");
    let before = h.text();
    let folders = || std::fs::read_dir(h.path.join(FOLDERS)).unwrap().count();
    let set =
        |mode| std::fs::set_permissions(&h.path, std::fs::Permissions::from_mode(mode)).unwrap();
    set(0o500);
    if std::fs::write(h.path.join("probe"), "").is_ok() {
        set(0o700);
        return; // root may write anywhere
    }
    let failed = h.file.add(&new("claude", "Lab"));
    set(0o700);
    assert_eq!(code(failed), "h7/account_list_not_saved");
    assert_eq!(h.text(), before);
    assert_eq!(folders(), 1);
}

#[test]
fn a_home_on_a_file_cannot_be_saved_to() {
    let h = home();
    let taken = h.path.join("taken");
    std::fs::write(&taken, "").unwrap();
    let failed = AccountsFile::new(&taken).add(&new("claude", "Work"));
    assert_eq!(code(failed), "h7/account_list_not_saved");
}

#[test]
fn a_killed_writer_s_leftovers_are_cleared_and_other_files_stay() {
    let h = home();
    let left = h.path.join(format!("{FILE}.999-0.tmp"));
    let other = h.path.join("clients.toml.999-0.tmp");
    std::fs::write(&left, "version = ").unwrap();
    std::fs::write(&other, "x").unwrap();
    h.ready("claude", "Work");
    assert!(!left.exists());
    assert!(other.exists());
}

#[cfg(unix)]
#[test]
fn everything_h7_makes_is_its_owner_s_only() {
    use std::os::unix::fs::PermissionsExt;
    let h = home();
    h.write(&format!("version = 1\nhome = {:?}\n", h.path));
    std::fs::set_permissions(h.file.path(), std::fs::Permissions::from_mode(0o644)).unwrap();
    let work = h.ready("claude", "Work");
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&h.file.path()), 0o600);
    assert_eq!(mode(&h.path.join(LOCK)), 0o600);
    assert_eq!(mode(&h.path.join(FOLDERS)), 0o700);
    assert_eq!(mode(&work.folder), 0o700);
    assert_eq!(mode(&work.folder.join(MARKER)), 0o600);
}

#[test]
fn names_and_paths_with_spaces_quotes_and_other_scripts_come_back_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("Mein H7 's \u{5bb6} \u{1f3e0}");
    let file = AccountsFile::new(&path);
    for name in [
        "\u{dc}ni K\u{f6}ln",
        "\u{4ed5}\u{4e8b}",
        "a \"b\" 'c' \\d",
        "[x]=#y",
    ] {
        let added = file.add(&new("claude", name)).unwrap();
        let read = file.read().unwrap();
        assert_eq!(read.get(added.id.as_str()), Some(&added));
        assert_eq!(added.name, name);
        assert!(added.folder.starts_with(&path));
        assert_eq!(
            read.find("claude", "C", &name.to_uppercase()).unwrap(),
            added.id.as_str()
        );
        read.with_folder(added.id.as_str()).unwrap();
    }
}

#[test]
fn ids_are_the_backend_and_eight_letters_and_digits() {
    let h = home();
    for backend in ["claude", "my-agent-2"] {
        let id = h.file.add(&new(backend, "Work")).unwrap().id;
        let random = id.as_str().strip_prefix(&format!("{backend}.")).unwrap();
        assert_eq!(random.len(), 8);
        assert_eq!(id.backend(), backend);
        assert_eq!(h7_accounts::backend_of(id.as_str()), Some(backend));
        assert!(!h7_accounts::is_main(id.as_str()));
    }
    for bad in [
        "",
        ".",
        "claude",
        "claude.",
        ".aaaaaaaa",
        "claude.aaaaaaa",
        "claude.aaaaaaaaa",
        "claude.AAAAAAAA",
        "Claude.aaaaaaaa",
        "claude.aaaa.aaa",
        "claude.aaaa/aaa",
        "claude.aaaaaaa\n",
        "../x.aaaaaaaa",
        "claude.\u{e4}aaaaaa",
    ] {
        assert_eq!(AccountId::parse(bad), None, "{bad:?}");
    }
    for bad in ["", "Claude", "a.b", "a/b", "claude.k7fm2q9x"] {
        assert!(
            matches!(h.file.add(&new(bad, "X")), Err(AccountsError::UnknownId(_))),
            "{bad:?}"
        );
    }
}
