//! Login folders: whose a folder is, which may be chosen, and what a moved
//! or copied home does.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use crate::support::{Home, code, copy, home};
use h7_accounts::{AccountsError, AccountsFile, Around, FOLDERS, Gone, MARKER};

fn why(h: &Home, id: &str) -> Gone {
    match h.read().usable(id) {
        Err(AccountsError::Missing { why, .. }) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn nothing_starts_in_a_folder_that_is_not_the_account_s_and_none_is_made_again() {
    let h = home();
    let (a, b) = (h.ready("claude", "A"), h.ready("claude", "B"));
    let id = a.id.as_str();
    let marker = a.folder.join(MARKER);
    let right = std::fs::read(&marker).unwrap();

    std::fs::copy(b.folder.join(MARKER), &marker).unwrap();
    assert_eq!(why(&h, id), Gone::OtherAccount);
    std::fs::write(&marker, "").unwrap();
    assert_eq!(why(&h, id), Gone::OtherAccount);
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(why(&h, id), Gone::Marker, "an empty mount point");
    std::fs::create_dir(&marker).unwrap();
    assert_eq!(why(&h, id), Gone::Marker);
    std::fs::remove_dir(&marker).unwrap();
    std::fs::remove_dir(&a.folder).unwrap();
    assert_eq!(why(&h, id), Gone::Folder);
    assert!(!a.folder.exists(), "looking does not make it");
    std::fs::write(&a.folder, "a file").unwrap();
    assert_eq!(why(&h, id), Gone::Folder);
    std::fs::remove_file(&a.folder).unwrap();

    // Back again: the same account, without a new login.
    std::fs::create_dir(&a.folder).unwrap();
    std::fs::write(&marker, right).unwrap();
    assert_eq!(h.read().usable(id).unwrap(), &a);
    assert_eq!(h.read().usable(b.id.as_str()).unwrap(), &b);
}

#[test]
fn a_missing_folder_s_path_is_only_in_the_message_for_the_owner() {
    let h = home();
    let work = h.ready("claude", "Work");
    std::fs::remove_dir_all(&work.folder).unwrap();
    let error = h.read().usable(work.id.as_str()).unwrap_err();
    let path = work.folder.to_str().unwrap();
    assert!(error.to_string().contains(path));
    assert!(!error.without_paths().contains(path));
    let error = h.add_in("X", &work.folder).unwrap_err();
    assert!(error.to_string().contains(path));
    assert!(!error.without_paths().contains(path));
}

#[test]
fn an_existing_folder_is_used_as_it_is() {
    let h = home();
    let folder = h.outside("my logins \u{e9}");
    std::fs::write(folder.join("settings.json"), "{}").unwrap();
    let work = h.add_in("Work", &folder).unwrap();
    assert_eq!(work.folder, folder);
    assert!(!work.made_by_h7);
    assert!(folder.join("settings.json").exists());
    h.sign_in(work.id.as_str());
    h.read().usable(work.id.as_str()).unwrap();
}

#[test]
fn a_folder_with_something_else_in_it_is_refused_and_left_alone() {
    let h = home();
    h.ready("claude", "Mine");
    let (ws, usual, main) = (h.outside("ws"), h.outside("usual"), h.outside("main"));
    let inside = |dir: &Path| {
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        sub
    };
    let marked = h.outside("marked");
    std::fs::write(marked.join(MARKER), "claude.aaaaaaaa\n").unwrap();
    let file = h.tmp.path().join("file");
    std::fs::write(&file, "").unwrap();
    let dots = h.outside("a").join("..").join("ws2");
    h.outside("ws2");
    let folders: Vec<(&str, PathBuf)> = vec![
        ("relative", "logins/work".into()),
        ("empty", "".into()),
        ("missing", h.tmp.path().join("nothing")),
        ("a file", file),
        ("dots", dots),
        ("a workspace", ws.clone()),
        ("in a workspace", inside(&ws)),
        ("the default folder", usual.clone()),
        ("in the default folder", inside(&usual)),
        ("Main's folder", main.clone()),
        ("in Main's folder", inside(&main)),
        ("holds all of it", h.tmp.path().to_owned()),
        ("the home", h.path.clone()),
        ("the folder of all accounts", h.path.join(FOLDERS)),
        ("in the home", inside(&h.path)),
        ("marked", marked.clone()),
    ];
    for (what, folder) in folders {
        let around = Around {
            workspaces: &[ws.clone(), h.tmp.path().join("gone")],
            defaults: std::slice::from_ref(&usual),
        };
        let added = h.add_around("Work", &folder, Some(main.as_os_str()), around);
        assert_eq!(code(added), "h7/account_bad_folder", "{what}");
        if folder.is_dir() && folder != marked {
            assert!(!folder.join(MARKER).exists(), "{what}");
        }
    }
    assert_eq!(
        std::fs::read_to_string(marked.join(MARKER)).unwrap(),
        "claude.aaaaaaaa\n"
    );
    assert_eq!(h.read().all().len(), 1);
}

#[test]
fn a_folder_is_registered_once_however_it_is_spelled() {
    let h = home();
    let folder = h.outside("Login");
    let work = h.add_in("Work", &folder).unwrap();
    let text = folder.to_str().unwrap();
    let mut spelled = vec![
        folder.clone(),
        format!("{text}/").into(),
        format!("{text}/.").into(),
    ];
    // Where the disk ignores case this is the same folder, else none.
    spelled.push(h.tmp.path().join("LOGIN"));
    for again in &spelled {
        // Also when somebody took the marker away.
        for marker in [true, false] {
            if !marker {
                let _ = std::fs::remove_file(folder.join(MARKER));
            }
            assert_eq!(
                code(h.add_in("Again", again)),
                "h7/account_bad_folder",
                "{again:?}"
            );
        }
    }
    let below = folder.join("below");
    std::fs::create_dir(&below).unwrap();
    assert_eq!(code(h.add_in("Again", &below)), "h7/account_bad_folder");
    // A removed account's chats are still there.
    h.file.update(|a| a.remove(work.id.as_str())).unwrap();
    assert_eq!(code(h.add_in("Again", &folder)), "h7/account_bad_folder");
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_and_a_folder_behind_one_is_known_for_what_it_is() {
    use std::os::unix::fs::symlink;
    let h = home();
    let (real, ws) = (h.outside("real"), h.outside("ws"));
    let link = h.tmp.path().join("link");
    symlink(&real, &link).unwrap();
    for spelled in [link.clone(), format!("{}/", link.display()).into()] {
        assert_eq!(code(h.add_in("Work", &spelled)), "h7/account_bad_folder");
    }
    // Below a link, the folder it really is in counts.
    let hidden = ws.join("deep").join("login");
    std::fs::create_dir_all(&hidden).unwrap();
    let way = h.tmp.path().join("way");
    symlink(ws.join("deep"), &way).unwrap();
    let around = Around {
        workspaces: std::slice::from_ref(&ws),
        defaults: &[],
    };
    let added = h.add_around("Work", &way.join("login"), None, around);
    assert_eq!(code(added), "h7/account_bad_folder");
    // The same folder by two ways is one.
    std::fs::create_dir(real.join("login")).unwrap();
    h.add_in("Work", &real.join("login")).unwrap();
    assert_eq!(
        code(h.add_in("Again", &link.join("login"))),
        "h7/account_bad_folder"
    );
}

#[cfg(windows)]
#[test]
fn network_and_device_paths_are_refused_and_stored_paths_are_plain() {
    let h = home();
    let folder = h.outside("login");
    let device = format!(r"\\.\{}", folder.display());
    let long = format!(r"\\?\{}", folder.display());
    for path in [r"\\server\share\x", &device, &long, r"C:login", r"\login"] {
        assert_eq!(
            code(h.add_in("Work", Path::new(path))),
            "h7/account_bad_folder",
            "{path}"
        );
    }
    let file = AccountsFile::new(&std::fs::canonicalize(&h.path).unwrap());
    let work = file.add(&crate::support::new("claude", "Work")).unwrap();
    assert!(!work.folder.to_str().unwrap().starts_with(r"\\"));
    assert!(work.folder.is_dir());
}

#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn a_path_the_file_cannot_hold_is_refused() {
    use std::os::unix::ffi::OsStrExt;
    let h = home();
    let odd = h.tmp.path().join(std::ffi::OsStr::from_bytes(b"a\xff"));
    std::fs::create_dir(&odd).unwrap();
    assert_eq!(code(h.add_in("Work", &odd)), "h7/account_bad_folder");
    let failed = AccountsFile::new(&odd).add(&crate::support::new("claude", "Work"));
    assert_eq!(code(failed), "h7/account_bad_folder");
    assert_eq!(std::fs::read_dir(odd.join(FOLDERS)).unwrap().count(), 0);
}

#[cfg(unix)]
#[test]
fn a_folder_h7_cannot_write_in_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let h = home();
    let folder = h.outside("login");
    let set =
        |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
    let work = h.add_in("Work", &folder).unwrap();
    work.check_writable().unwrap();
    assert_eq!(
        std::fs::read_dir(&folder).unwrap().count(),
        1,
        "only the marker"
    );
    let other = h.outside("other");
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o500)).unwrap();
    set(0o500);
    let root = std::fs::write(folder.join("probe"), "").is_ok();
    let (checked, added) = (work.check_writable(), h.add_in("Lab", &other));
    set(0o700);
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o700)).unwrap();
    if !root {
        assert_eq!(code(checked), "h7/account_not_writable");
        assert_eq!(code(added), "h7/account_not_writable");
    }
}

#[test]
fn in_a_copied_home_every_account_is_missing_and_the_original_goes_on() {
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("claude", "Lab"));
    let original = h.text();
    let copied = h.tmp.path().join("copy");
    copy(&h.path, &copied);
    let there = Home {
        file: AccountsFile::new(&copied),
        path: copied.clone(),
        tmp: tempfile::tempdir().unwrap(),
    };
    for id in [work.id.as_str(), lab.id.as_str()] {
        assert_eq!(why(&there, id), Gone::OtherHome);
    }

    // The original's folder is not given to the copy; the copied one is,
    // with a new login, and brings no other account along.
    let taken = there
        .file
        .update(|a| a.set_folder(work.id.as_str(), &work.folder, &Around::default()));
    assert_eq!(code(taken), "h7/account_bad_folder");
    let own = copied.join(FOLDERS).join(work.id.as_str());
    let id = work.id.as_str();
    there
        .file
        .update(|a| a.set_folder(id, &own, &Around::default()))
        .unwrap();
    assert_eq!(code(there.read().usable(id)), "h7/account_not_ready");
    there.sign_in(id);
    assert_eq!(there.read().usable(id).unwrap().folder, own);
    assert_eq!(why(&there, lab.id.as_str()), Gone::OtherHome);
    let still = there
        .file
        .update(|a| a.set_folder(lab.id.as_str(), &lab.folder, &Around::default()));
    assert_eq!(code(still), "h7/account_bad_folder");

    // A new account of the copy works at once.
    let new = there.ready("claude", "New");
    assert!(new.folder.starts_with(&copied));
    assert_eq!(why(&there, lab.id.as_str()), Gone::OtherHome);

    assert_eq!(h.text(), original);
    h.read().usable(id).unwrap();
    h.read().usable(lab.id.as_str()).unwrap();
}

#[test]
fn accounts_of_a_moved_home_come_back_one_by_one_or_with_the_home() {
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("claude", "Lab"));
    let moved = h.tmp.path().join("moved");
    std::fs::rename(&h.path, &moved).unwrap();
    let there = AccountsFile::new(&moved);
    let folder = moved.join(FOLDERS).join(work.id.as_str());
    let id = work.id.as_str();
    assert_eq!(code(there.read().unwrap().usable(id)), "h7/account_missing");
    there
        .update(|a| a.set_folder(id, &folder, &Around::default()))
        .unwrap();
    assert_eq!(
        code(there.read().unwrap().usable(id)),
        "h7/account_not_ready"
    );
    // Moved back: the one that was never named again is as before.
    std::fs::rename(&moved, &h.path).unwrap();
    h.read().usable(lab.id.as_str()).unwrap();
    assert_eq!(why(&h, id), Gone::OtherHome);
}

#[cfg(unix)]
#[test]
fn a_home_by_another_spelling_or_through_a_link_is_the_same_home() {
    let h = home();
    let work = h.ready("claude", "Work");
    let link = h.tmp.path().join("link");
    std::os::unix::fs::symlink(&h.path, &link).unwrap();
    for spelled in [link, h.path.join("."), h.path.join("..").join("h7")] {
        let read = AccountsFile::new(&spelled).read().unwrap();
        // The folder is still the recorded text: a login can hang on it.
        assert_eq!(read.usable(work.id.as_str()).unwrap().folder, work.folder);
    }
}

#[test]
fn a_moved_folder_needs_its_own_marker_and_a_new_login() {
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("claude", "Lab"));
    let id = work.id.as_str();
    let set = |to: &Path| h.file.update(|a| a.set_folder(id, to, &Around::default()));
    let new = h.outside("new");
    assert_eq!(code(set(&new)), "h7/account_bad_folder", "no marker");
    assert_eq!(code(set(&lab.folder)), "h7/account_bad_folder", "Lab's");
    std::fs::copy(lab.folder.join(MARKER), new.join(MARKER)).unwrap();
    assert_eq!(code(set(&new)), "h7/account_bad_folder", "Lab's marker");
    assert_eq!(
        h.read().usable(id).unwrap(),
        &work,
        "refused: nothing changed"
    );

    std::fs::copy(work.folder.join(MARKER), new.join(MARKER)).unwrap();
    set(&new).unwrap();
    assert_eq!(code(h.read().usable(id)), "h7/account_not_ready");
    h.sign_in(id);
    assert_eq!(h.read().usable(id).unwrap().folder, new);
    // Its own folder may be named again.
    set(&new).unwrap();
    assert_eq!(code(h.read().usable(id)), "h7/account_not_ready");
}

#[test]
fn a_list_from_another_system_is_read_and_its_folders_are_missing() {
    let h = home();
    for folder in ["logins/x", r"Z:\Users\me\x", "/no/such/x"] {
        h.write(&format!(
            "version = 1\nhome = '/no/such/home'\n[[account]]\nid = 'claude.aaaaaaaa'\nname = 'A'\nfolder = '{folder}'\nready = true\n"
        ));
        assert_eq!(why(&h, "claude.aaaaaaaa"), Gone::OtherHome);
        h.write(&h.text().replace("/no/such/home", h.path.to_str().unwrap()));
        assert_eq!(why(&h, "claude.aaaaaaaa"), Gone::Folder);
    }
}
