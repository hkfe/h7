//! Names: which are taken, which are refused, and what a rename keeps.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support::{code, home, new};
use h7_accounts::{AccountsError, RESERVED};

#[test]
fn a_name_is_refused_when_it_could_be_misread() {
    let h = home();
    let long = "x".repeat(33);
    let mut bad = vec![
        "",
        "  ",
        &long,
        "a\nb",
        "a\tb",
        "a\u{7f}b",
        "a\u{1b}[0m",
        "Wo\u{200b}rk",
        "\u{202e}kroW",
        "-x",
        "--yes",
        "claude",
        "CLAUDE",
        "claude.k7fm2q9x",
        "codex.AAAAAAAA",
    ];
    bad.extend(RESERVED);
    let shouted: Vec<String> = RESERVED
        .iter()
        .map(|r| format!(" {} ", r.to_uppercase()))
        .collect();
    bad.extend(shouted.iter().map(String::as_str));
    let good = h.ready("claude", "Good");
    for name in bad {
        assert_eq!(
            code(h.file.add(&new("claude", name))),
            "h7/account_bad_name",
            "{name:?}"
        );
        let renamed = h.file.update(|a| a.rename(good.id.as_str(), name));
        assert_eq!(code(renamed), "h7/account_bad_name", "{name:?}");
    }
    assert_eq!(h.read().all(), [good]);
}

#[test]
fn the_longest_name_counts_characters_and_spaces_around_a_name_go() {
    let h = home();
    let long = "\u{1f3e0}".repeat(32);
    assert_eq!(h.ready("claude", &long).name, long);
    assert_eq!(h.ready("claude", "  My Work ").name, "My Work");
    let found = h.read().find("claude", "C", " my work\n").unwrap();
    assert_eq!(h.read().name_of(&found), Some("My Work"));
}

#[test]
fn a_name_is_taken_in_any_case_but_only_by_its_provider() {
    let h = home();
    let work = h.ready("claude", "Work");
    assert_eq!(
        code(h.file.add(&new("claude", "work"))),
        "h7/account_bad_name"
    );
    let other = h.ready("codex", "work");
    let read = h.read();
    assert_eq!(read.find("claude", "C", "WORK").unwrap(), work.id.as_str());
    assert_eq!(read.find("codex", "X", "WORK").unwrap(), other.id.as_str());
    let lab = h.ready("claude", "Lab");
    let renamed = h.file.update(|a| a.rename(lab.id.as_str(), "WORK"));
    assert_eq!(code(renamed), "h7/account_bad_name");
}

#[test]
fn a_rename_keeps_the_id_the_folder_and_the_login() {
    let h = home();
    let work = h.ready("claude", "Work");
    for (name, before) in [
        ("Office", vec!["Work"]),
        ("OFFICE", vec!["Work", "Office"]),
        ("OFFICE", vec!["Work", "Office"]),
    ] {
        h.file.update(|a| a.rename(work.id.as_str(), name)).unwrap();
        let mut want = work.clone();
        want.name = name.to_owned();
        want.before = before.into_iter().map(str::to_owned).collect();
        assert_eq!(h.read().usable(work.id.as_str()).unwrap(), &want);
    }
    assert_eq!(
        code(h.read().find("claude", "C", "Work")),
        "h7/account_unknown"
    );
    h.ready("claude", "Work");
}

#[test]
fn a_new_account_with_a_removed_one_s_name_is_another_account() {
    let h = home();
    let old = h.ready("claude", "Work");
    h.file.update(|a| a.remove(old.id.as_str())).unwrap();
    let new = h.ready("claude", "Work");
    assert_ne!(new.id, old.id);
    assert_ne!(new.folder, old.folder);
    let read = h.read();
    assert_eq!(read.find("claude", "C", "work").unwrap(), new.id.as_str());
    assert_eq!(read.name_of(old.id.as_str()), Some("Work"));
    assert!(matches!(
        read.usable(old.id.as_str()),
        Err(AccountsError::Removed { .. })
    ));
}

#[test]
fn an_unknown_name_is_answered_with_the_names_that_exist() {
    let h = home();
    h.ready("claude", "Work");
    h.ready("codex", "Lab");
    let gone = h.ready("claude", "Old");
    h.file.update(|a| a.remove(gone.id.as_str())).unwrap();
    let error = h.read().find("claude", "Claude Code", "wrok").unwrap_err();
    assert_eq!(
        error.to_string(),
        "There is no Claude Code account called \"wrok\". You have: main, Work."
    );
}

#[test]
fn names_that_look_the_same_are_not_both_taken() {
    for (first, second) in [
        ("Caf\u{e9}", "Cafe\u{301}"),
        ("Cafe\u{301}", "CAF\u{c9}"),
        ("My Work", "My  Work"),
        ("My Work", "my\u{a0}work"),
        ("Work", "Work\u{fe0f}"),
        ("Work", "Work\u{3164}"),
        ("Work", "W\u{2800}ork"),
    ] {
        let h = home();
        h.ready("claude", first);
        let got = h.file.add(&new("claude", second));
        assert_eq!(code(got), "h7/account_bad_name", "{first:?} {second:?}");
    }
    // These do not look the same.
    let h = home();
    for name in ["Work 2", "Work2", "Work\u{b2}", "Stra\u{df}e", "STRASSE"] {
        h.ready("claude", name);
    }
}

/// Of a file from before names were compared this way.
#[test]
fn two_names_that_look_the_same_do_not_make_the_list_unreadable() {
    let h = home();
    let one = h.ready("claude", "My Work");
    let two = h.ready("claude", "My-Work");
    h.write(&h.text().replace("My-Work", "My  Work"));
    let find = |text| h.read().find("claude", "C", text).unwrap();
    assert_eq!(find("my work"), one.id.as_str());
    assert_eq!(find("my  work"), two.id.as_str());
}

#[test]
fn an_accent_typed_the_other_way_is_the_same_name() {
    let h = home();
    let cafe = h.ready("claude", "Cafe\u{301}");
    assert_eq!(
        h.read().find("claude", "C", "caf\u{e9}").unwrap(),
        cafe.id.as_str()
    );
}

#[test]
fn many_fifty_with_every_agreement() {
    let h = home();
    let mut ids = vec!["claude".to_owned()];
    for n in 0..50 {
        ids.push(h.ready("claude", &format!("Client {n}")).id.to_string());
    }
    h.file
        .update(|a| {
            for x in &ids {
                for y in &ids {
                    a.agree(x, y)?;
                }
            }
            Ok(())
        })
        .unwrap();
    let t = std::time::Instant::now();
    let read = h.read();
    eprintln!(
        "{} agreements, {} bytes, read in {:?}",
        read.agreed().len(),
        h.text().len(),
        t.elapsed()
    );
    for n in 0..50 {
        assert_eq!(
            read.find("claude", "C", &format!("client {n}")).unwrap(),
            ids[n + 1]
        );
    }
    h.file.update(|a| a.remove(&ids[25])).unwrap();
    let read = h.read();
    assert_eq!(read.agreed().len(), 49 * 50);
    assert_eq!(read.of("claude").count(), 49);
}
