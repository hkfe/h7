//! Attempts to break the list and its folders.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::support::{Home, code, copy, home, new};
#[cfg(unix)]
use h7_accounts::{AccountsError, Gone, MARKER};
use h7_accounts::{AccountsFile, Around, FOLDERS, Provider, Reach, Shield};

fn copied(h: &Home) -> AccountsFile {
    let there = h.tmp.path().join("copy");
    copy(&h.path, &there);
    AccountsFile::new(&there)
}

/// "A copied home must not take the original's folders."
#[test]
fn a_copied_home_does_not_take_a_chosen_folder_of_the_original() {
    let h = home();
    let work = h.add_in("Work", &h.outside("claude-work")).unwrap();
    let id = work.id.as_str();
    h.sign_in(id);
    let there = copied(&h);
    let taken = there.update(|a| a.set_folder(id, &work.folder, &Around::default()));
    assert_eq!(code(taken), "h7/account_bad_folder");
    // Once the original is gone, the folder is free.
    std::fs::remove_dir_all(&h.path).unwrap();
    there
        .update(|a| a.set_folder(id, &work.folder, &Around::default()))
        .unwrap();
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// It is there, with its marker: only H7 may not look.
#[cfg(unix)]
#[test]
fn a_folder_h7_may_not_read_is_not_said_to_lack_its_marker() {
    let h = home();
    let work = h.ready("claude", "Work");
    chmod(&work.folder, 0o000);
    let e = h.read().usable(work.id.as_str()).map(drop);
    chmod(&work.folder, 0o700);
    let Err(e) = e else {
        return; // the superuser
    };
    let text = e.to_string();
    assert!(!text.contains("has no .h7-account file"), "{text}");
    assert!(text.contains("cannot be read"), "{text}");
    assert!(!e.next_step().contains("h7 account folder"));
}

/// `accounts.toml` may be a link into somebody's dotfiles.
#[cfg(unix)]
#[test]
fn a_linked_list_stays_a_link() {
    let h = home();
    let work = h.ready("claude", "Work");
    let real = h.outside("dotfiles").join("accounts.toml");
    std::fs::rename(h.file.path(), &real).unwrap();
    std::os::unix::fs::symlink(&real, h.file.path()).unwrap();
    h.read().usable(work.id.as_str()).unwrap();
    h.file
        .update(|a| a.rename(work.id.as_str(), "Office"))
        .unwrap();
    let kept = std::fs::read_to_string(&real).unwrap();
    assert!(kept.contains("Office"), "the linked file is stale:\n{kept}");
    // Nobody writes it without asking, by either name.
    let (s, repo) = (shield(&h), h.outside("repo"));
    assert!(s.guards(&real, &repo));
    assert!(s.guards(h.file.path().as_path(), &repo));
}

fn shield(h: &Home) -> Shield {
    Shield::new(
        &h.path,
        vec![Provider {
            backend: "claude".into(),
            login_files: vec![".credentials.json".into()],
            login_folders: vec!["anthropic".into()],
            main: Vec::new(),
        }],
    )
}

/// The server started while the list was damaged: there is no last good one.
#[test]
fn a_chosen_folder_is_shielded_when_the_list_was_damaged_from_the_start() {
    let h = home();
    let work = h.add_in("Work", &h.outside("claude-work")).unwrap();
    h.write("version = 1\nhome = ");
    let s = shield(&h);
    assert!(s.is_login(&work.folder.join(".credentials.json")));
    assert!(s.is_login(&work.folder.join("anthropic").join("x").join("key")));
    assert!(!s.is_login(&work.folder.join("notes.txt")));
    assert_eq!(s.reach(&work.folder), Reach::Login);
    let repo = h.outside("repo");
    assert!(s.guards(&work.folder.join("settings.json"), &repo));
    assert!(!s.guards(&repo.join("a.rs"), &repo));
}

/// Every reader sees whole lists while others write.
#[test]
fn readers_and_writers_at_once_lose_nothing_and_see_no_half_list() {
    let h = home();
    let first = h.ready("claude", "First");
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let reader = s.spawn(|| {
            let mut reads = 0;
            while !done.load(Ordering::Relaxed) || reads < 10 {
                let list = h.file.read().expect("a whole list");
                list.usable(first.id.as_str()).unwrap();
                reads += 1;
            }
            reads
        });
        let writers: Vec<_> = (0..6)
            .map(|n| {
                let h = &h;
                s.spawn(move || {
                    for m in 0..5 {
                        let a = h.file.add(&new("claude", &format!("w{n}-{m}"))).unwrap();
                        h.sign_in(a.id.as_str());
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        done.store(true, Ordering::Relaxed);
        reader.join().unwrap();
    });
    let list = h.read();
    assert_eq!(list.all().len(), 31);
    for a in list.all() {
        list.usable(a.id.as_str()).unwrap();
    }
}

/// Whatever is left of a cut-off list, no other login gets a thread's place.
#[test]
fn a_list_cut_off_anywhere_gives_no_other_folder_and_no_other_main() {
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("claude", "Lab"));
    h.file.update(|a| a.set_default(lab.id.as_str())).unwrap();
    let text = h.text();
    let mut readable = 0;
    for end in 0..text.len() {
        h.write(&text[..end]);
        let Ok(list) = h.file.read() else { continue };
        readable += 1;
        for a in [&work, &lab] {
            if let Ok(found) = list.usable(a.id.as_str()) {
                assert_eq!(found.folder, a.folder, "{end}");
            }
        }
        if list.of("claude").next().is_some() {
            assert!(
                list.check_main("claude", Some("/else".as_ref()), None)
                    .is_err(),
                "{end}"
            );
        }
    }
    assert!(readable > 0);
}

#[cfg(unix)]
#[test]
fn odd_markers_and_links_are_no_account_and_do_not_hang() {
    use std::os::unix::fs::symlink;
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("claude", "Lab"));
    let id = work.id.as_str();
    let marker = work.folder.join(MARKER);
    let why = || match h.read().usable(id) {
        Err(AccountsError::Missing { why, .. }) => Some(why),
        Ok(_) => None,
        Err(e) => panic!("{e}"),
    };
    // A link to the right text, a folder, a pipe, nothing in it, a lot.
    std::fs::rename(&marker, h.tmp.path().join("m")).unwrap();
    symlink(h.tmp.path().join("m"), &marker).unwrap();
    assert_eq!(why(), Some(Gone::Marker));
    std::fs::remove_file(&marker).unwrap();
    std::fs::create_dir(&marker).unwrap();
    assert_eq!(why(), Some(Gone::Marker));
    std::fs::remove_dir(&marker).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&marker).status();
    assert!(made.unwrap().success());
    assert_eq!(why(), Some(Gone::Marker));
    std::fs::remove_file(&marker).unwrap();
    for text in ["", "claude.", &"x".repeat(5000), "\0"] {
        std::fs::write(&marker, text).unwrap();
        assert_eq!(why(), Some(Gone::OtherAccount), "{text:?}");
    }
    // Lab copied over Work.
    std::fs::copy(lab.folder.join(MARKER), &marker).unwrap();
    assert_eq!(why(), Some(Gone::OtherAccount));
    std::fs::write(&marker, id).unwrap();
    assert_eq!(why(), None);

    // Moved to a big disk with a link left behind: still the account, also
    // unmounted and back. A link to Lab's folder is Lab's.
    let big = h.outside("big").join("work");
    std::fs::rename(&work.folder, &big).unwrap();
    symlink(&big, &work.folder).unwrap();
    assert_eq!(why(), None);
    std::fs::rename(&big, h.tmp.path().join("off")).unwrap();
    assert_eq!(why(), Some(Gone::Folder));
    std::fs::create_dir(&big).unwrap();
    assert_eq!(why(), Some(Gone::Marker));
    std::fs::remove_file(&work.folder).unwrap();
    symlink(&lab.folder, &work.folder).unwrap();
    assert_eq!(why(), Some(Gone::OtherAccount));
}

/// All logins on one disk that is not there now.
#[cfg(unix)]
#[test]
fn an_unmounted_accounts_folder_refuses_all_and_makes_nothing() {
    let h = home();
    let work = h.ready("claude", "Work");
    let disk = h.tmp.path().join("disk");
    std::fs::rename(h.path.join(FOLDERS), &disk).unwrap();
    std::os::unix::fs::symlink(&disk, h.path.join(FOLDERS)).unwrap();
    h.read().usable(work.id.as_str()).unwrap();
    std::fs::rename(&disk, h.tmp.path().join("off")).unwrap();
    assert_eq!(
        code(h.read().usable(work.id.as_str())),
        "h7/account_missing"
    );
    let before = h.text();
    assert_eq!(
        code(h.file.add(&new("claude", "Lab"))),
        "h7/account_not_writable"
    );
    assert!(!disk.exists());
    assert_eq!(h.text(), before);
}

/// The home of a copy that was moved on, and one copied twice.
#[test]
fn a_copy_of_a_copy_uses_no_account_of_either() {
    let h = home();
    let work = h.ready("claude", "Work");
    let id = work.id.as_str();
    let one = copied(&h);
    one.update(|a| a.agree("claude", id)).unwrap();
    let own = h.tmp.path().join("copy").join(FOLDERS).join(id);
    one.update(|a| a.set_folder(id, &own, &Around::default()))
        .unwrap();
    let count = one.update(|a| a.begin_login(id)).unwrap();
    one.update(|a| a.end_login(id, count)).unwrap();
    one.read().unwrap().usable(id).unwrap();
    let second: PathBuf = h.tmp.path().join("second");
    copy(&h.tmp.path().join("copy"), &second);
    let two = AccountsFile::new(&second);
    assert_eq!(code(two.read().unwrap().usable(id)), "h7/account_missing");
    for theirs in [&own, &work.folder] {
        let taken = two.update(|a| a.set_folder(id, theirs, &Around::default()));
        assert_eq!(code(taken), "h7/account_bad_folder", "{theirs:?}");
    }
}
