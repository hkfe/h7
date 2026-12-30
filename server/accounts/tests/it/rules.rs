//! Main's recorded folder, the logins, the defaults, and who may get whose
//! text.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::ffi::OsStr;

use crate::support::{Home, code, home, new};
use h7_accounts::{Accounts, AccountsError, Around, MARKER, NewAccount, PaidBy};
use h7_test_support::cases;
use proptest::prelude::*;

fn agree(h: &Home, from: &str, to: &str) {
    h.file.update(|a| a.agree(from, to)).unwrap();
}

fn os(text: &str) -> Option<&OsStr> {
    Some(OsStr::new(text))
}

#[test]
fn main_is_refused_once_its_folder_is_not_the_recorded_one() {
    let h = home();
    let mut first = new("claude", "Work");
    first.main = os("/logins/mine");
    let work = h.file.add(&first).unwrap();
    let read = h.read();
    read.check_main("claude", os("/logins/mine"), None).unwrap();
    // A login can hang on the spelling, so another one is another login.
    for other in [
        None,
        os(""),
        os("/logins/other"),
        os("/logins/mine/"),
        os("/logins/MINE"),
    ] {
        assert_eq!(
            code(read.check_main("claude", other, None)),
            "h7/account_main_changed",
            "{other:?}"
        );
    }
    read.check_main("codex", os("/anything"), None).unwrap();

    // A second account does not record again; accepting does.
    h.file.add(&new("claude", "Lab")).unwrap();
    assert_eq!(h.read().main_folder("claude"), Some("/logins/mine"));
    h.file
        .update(|a| a.accept_main("claude", None, None))
        .unwrap();
    h.read().check_main("claude", None, None).unwrap();
    h.read().check_main("claude", os(""), None).unwrap();
    // That is another login than before; the same folder again is not.
    h.file
        .update(|a| a.accept_main("claude", None, None))
        .unwrap();
    assert_eq!(h.read().main_login("claude"), 1);
    assert_eq!(h.read().main_login("codex"), 0);
    assert_eq!(
        code(h.read().check_main("claude", os("/logins/mine"), None)),
        "h7/account_main_changed"
    );

    // With only one login left nothing is checked.
    let lab = h.read().find("claude", "C", "lab").unwrap();
    for id in [work.id.as_str(), &lab] {
        h.file.update(|a| a.remove(id)).unwrap();
    }
    h.read()
        .check_main("claude", os("/logins/mine"), None)
        .unwrap();
}

#[test]
fn a_first_account_after_all_were_removed_records_main_anew() {
    let h = home();
    let work = h.ready("claude", "Work");
    let lab = h.ready("codex", "Lab");
    agree(&h, "claude", lab.id.as_str());
    agree(&h, "codex", lab.id.as_str());
    h.file.update(|a| a.remove(work.id.as_str())).unwrap();
    let again = NewAccount {
        main: os("/logins/other"),
        ..new("claude", "Work")
    };
    h.file.add(&again).unwrap();
    let read = h.read();
    read.check_main("claude", os("/logins/other"), None)
        .unwrap();
    assert!(
        !read.has_agreed("claude", lab.id.as_str()),
        "that was another Main"
    );
    assert!(read.has_agreed("codex", lab.id.as_str()));
}

#[test]
fn main_is_never_an_account_s_folder() {
    let h = home();
    let work = h.ready("claude", "Work");
    let inside = work.folder.as_os_str();
    let is_account = |r| matches!(r, Err(AccountsError::MainIsAccount { .. }));
    let from_its_thread = NewAccount {
        main: Some(inside),
        ..new("claude", "Lab")
    };
    let try_all = || {
        assert!(is_account(h.read().check_main(
            "claude",
            Some(inside),
            None
        )));
        assert!(is_account(h.file.update(|a| a.accept_main(
            "claude",
            Some(inside),
            None
        ))));
        assert!(is_account(h.file.add(&from_its_thread).map(|_| ())));
    };
    try_all();
    #[cfg(unix)]
    {
        let link = h.tmp.path().join("link");
        std::os::unix::fs::symlink(&work.folder, &link).unwrap();
        assert!(is_account(h.read().check_main(
            "claude",
            Some(link.as_os_str()),
            None
        )));
    }
    // Nor is the usual folder one, with the variable set to nothing or not
    // at all.
    for value in [None, os("")] {
        let usual = Some(work.folder.as_path());
        assert!(is_account(h.read().check_main("claude", value, usual)));
        let accepted = h.file.update(|a| a.accept_main("claude", value, usual));
        assert!(is_account(accepted));
    }
    h.read()
        .check_main("claude", None, Some(h.tmp.path()))
        .unwrap();
    // A removed one's login may still be there.
    h.file.update(|a| a.remove(work.id.as_str())).unwrap();
    try_all();
    // Known by its path once the marker is gone.
    std::fs::remove_file(work.folder.join(MARKER)).unwrap();
    try_all();
    #[cfg(unix)]
    {
        let link = h.tmp.path().join("link");
        let through = h.read().check_main("claude", Some(link.as_os_str()), None);
        assert!(is_account(through));
    }
    std::fs::remove_dir_all(&work.folder).unwrap();
    try_all();
}

#[test]
fn main_without_a_record_is_refused() {
    let h = home();
    h.ready("claude", "Work");
    h.write(&h.text().replace("[main]\nclaude = \"\"\n", ""));
    assert_eq!(h.read().main_folder("claude"), None);
    assert_eq!(
        code(h.read().check_main("claude", None, None)),
        "h7/account_main_changed"
    );
}

#[test]
fn an_account_is_usable_only_after_its_newest_login_was_confirmed() {
    let h = home();
    let id = &h.file.add(&new("claude", "Work")).unwrap().id;
    let id = id.as_str();
    assert_eq!(code(h.read().usable(id)), "h7/account_not_ready");
    h.read().with_folder(id).unwrap();
    let first = h.file.update(|a| a.begin_login(id)).unwrap();
    let second = h.file.update(|a| a.begin_login(id)).unwrap();
    let stale = h.file.update(|a| a.end_login(id, first));
    assert_eq!(code(stale), "h7/account_not_ready");
    assert_eq!(code(h.read().usable(id)), "h7/account_not_ready");
    h.file.update(|a| a.end_login(id, second)).unwrap();
    h.read().usable(id).unwrap();
}

#[test]
fn processes_stop_when_their_account_goes_signs_in_or_moves_and_not_for_a_new_name() {
    let h = home();
    let accounts: Vec<_> = (0..5)
        .map(|n| h.ready("claude", &format!("a{n}")))
        .collect();
    let id = |n: usize| accounts[n].id.as_str();
    let old = h.read();
    assert!(old.to_stop(&old).is_empty());
    h.file
        .update(|a| {
            a.rename(id(0), "other")?;
            a.set_default(id(0))?;
            a.agree("claude", id(0))?;
            a.remove(id(1))?;
            a.begin_login(id(2))?;
            let count = a.begin_login(id(3))?;
            a.end_login(id(3), count)
        })
        .unwrap();
    let new = h.read();
    assert_eq!(
        old.to_stop(&new),
        [&accounts[1].id, &accounts[2].id, &accounts[3].id]
    );
    std::fs::remove_file(h.file.path()).unwrap();
    assert_eq!(old.to_stop(&h.read()).len(), 5, "no file, no accounts");
}

#[test]
fn the_default_is_per_provider_and_goes_with_its_account() {
    let h = home();
    let (work, lab) = (h.ready("claude", "Work"), h.ready("codex", "Lab"));
    let set = |id: &str| h.file.update(|a| a.set_default(id));
    set(work.id.as_str()).unwrap();
    set(lab.id.as_str()).unwrap();
    assert_eq!(h.read().default_for("claude"), work.id.as_str());
    h.file.update(|a| a.remove(work.id.as_str())).unwrap();
    assert_eq!(h.read().default_for("claude"), "claude");
    assert_eq!(h.read().default_for("codex"), lab.id.as_str());
    assert_eq!(code(set(work.id.as_str())), "h7/account_missing");
    assert_eq!(code(set("claude.zzzzzzzz")), "h7/account_unknown");
    set("codex").unwrap();
    assert_eq!(h.read().default_for("codex"), "codex");
}

#[test]
fn main_cannot_be_changed_like_an_account() {
    let h = home();
    h.ready("claude", "Work");
    type Change = fn(&mut Accounts) -> Result<(), AccountsError>;
    let changes: [Change; 4] = [
        |a| a.remove("claude"),
        |a| a.rename("claude", "X"),
        |a| a.begin_login("claude").map(|_| ()),
        |a| a.set_folder("claude", "/x".as_ref(), &Around::default()),
    ];
    for change in changes {
        assert_eq!(code(h.file.update(change)), "h7/account_is_main");
    }
    let error = h.file.update(|a| a.remove("claude")).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Main is your usual login. H7 cannot remove it."
    );
}

/// Which logins the user is asked about. `w`, `u` and `l` are accounts of
/// one provider, `x` one of another; `claude` and `codex` are main logins.
#[test]
fn text_moves_only_where_the_user_agreed_to_each_of_its_sources() {
    let h = home();
    let w = h.ready("claude", "Work").id.to_string();
    let u = h.ready("claude", "Uni").id.to_string();
    let l = h.ready("claude", "Lab").id.to_string();
    let x = h.ready("codex", "Work").id.to_string();
    let (w, u, l, x) = (w.as_str(), u.as_str(), l.as_str(), x.as_str());
    agree(&h, "claude", w);
    agree(&h, w, u);
    let read = h.read();
    type Row<'a> = (&'a str, &'a [&'a str], &'a str, bool, &'a [&'a str]);
    let rows: &[Row] = &[
        ("agreed", &["claude"], w, true, &[]),
        ("not agreed", &["claude"], u, true, &["claude"]),
        (
            "the other way is another direction",
            &[w],
            "claude",
            true,
            &[w],
        ),
        (
            "by way of an agreed one",
            &["claude", w],
            u,
            true,
            &["claude"],
        ),
        ("by way of Main", &[w, "claude"], l, true, &[w, "claude"]),
        (
            "the target is no source",
            &["claude", u, w],
            u,
            true,
            &["claude"],
        ),
        ("only itself", &[u], u, true, &[]),
        ("no source yet", &[], u, true, &[]),
        ("nothing to hand over", &["claude", l], u, false, &[]),
        (
            "each source once",
            &[l, l, "claude", l],
            u,
            true,
            &[l, "claude"],
        ),
        ("only main logins", &["claude"], "codex", true, &[]),
        (
            "a main login to another provider's account",
            &["claude"],
            x,
            true,
            &["claude"],
        ),
        (
            "an account to another provider's Main",
            &[w],
            "codex",
            true,
            &[w],
        ),
        (
            "one account among main logins",
            &["claude", w],
            "codex",
            true,
            &["claude", w],
        ),
        (
            "a login nobody knows any more",
            &["claude.zzzzzzzz"],
            w,
            true,
            &["claude.zzzzzzzz"],
        ),
    ];
    for (what, seen, target, hands_over, want) in rows {
        let got = read.needs_ok(seen.iter().copied(), target, *hands_over);
        assert_eq!(got, *want, "{what}");
    }
}

#[test]
fn an_agreement_is_kept_once_and_can_be_taken_back() {
    let h = home();
    let work = h.ready("claude", "Work").id.to_string();
    agree(&h, "claude", &work);
    agree(&h, "claude", &work);
    agree(&h, &work, &work);
    assert_eq!(h.read().agreed().len(), 1);
    assert!(h.file.update(|a| Ok(a.disagree("claude", &work))).unwrap());
    assert!(!h.file.update(|a| Ok(a.disagree("claude", &work))).unwrap());
    assert_eq!(h.read().needs_ok(["claude"], &work, true), ["claude"]);
}

#[test]
fn removing_an_account_drops_what_was_agreed_about_it_and_lets_threads_leave() {
    let h = home();
    let work = h.ready("claude", "Work").id.to_string();
    let uni = h.ready("claude", "Uni").id.to_string();
    for (from, to) in [("claude", &work), (&*work, &uni), ("claude", &uni)] {
        agree(&h, from, to);
    }
    h.file.update(|a| a.remove(&work)).unwrap();
    let left: Vec<_> = h
        .read()
        .agreed()
        .iter()
        .map(|a| (a.from.clone(), a.to.clone()))
        .collect();
    assert_eq!(left, [("claude".to_owned(), uni)]);
    let to_removed = h.file.update(|a| a.agree("claude", &work));
    assert_eq!(code(to_removed), "h7/account_missing");
    agree(&h, &work, "claude");
    assert!(
        h.read()
            .needs_ok([work.as_str()], "claude", true)
            .is_empty()
    );
    assert_eq!(
        code(h.file.update(|a| a.agree("no login", "claude"))),
        "h7/account_unknown"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(32)))]

    /// After any agreements, a move is quiet exactly when each source agreed
    /// or when only main logins are involved.
    #[test]
    fn a_move_is_quiet_only_when_every_source_agreed(
        agreed in proptest::collection::vec((0usize..7, 0usize..7), 0..20),
        seen in proptest::collection::vec(0usize..7, 0..6),
        target in 0usize..7,
    ) {
        let h = home();
        let mut ids = vec!["claude".to_owned(), "codex".to_owned()];
        for (backend, name) in [("claude", "a"), ("claude", "b"), ("claude", "c"), ("codex", "a"), ("codex", "b")] {
            ids.push(h.file.add(&new(backend, name)).unwrap().id.to_string());
        }
        h.file.update(|a| agreed.iter().try_for_each(|(f, t)| a.agree(&ids[*f], &ids[*t]))).unwrap();
        let read = h.read();
        let needs: BTreeSet<_> = read.needs_ok(seen.iter().map(|n| ids[*n].as_str()), &ids[target], true).into_iter().collect();
        let only_main = target < 2 && seen.iter().all(|n| *n < 2);
        let want: BTreeSet<_> = seen.iter()
            .filter(|n| **n != target && !only_main && !agreed.contains(&(**n, target)))
            .map(|n| ids[*n].clone())
            .collect();
        prop_assert_eq!(needs, want);
    }
}

#[test]
fn an_accepted_setting_is_kept_once_for_its_account_and_goes_with_it() {
    let h = home();
    let work = h.ready("claude", "Work").id.to_string();
    let payer = |account: &str, sets: &str| PaidBy {
        account: account.to_owned(),
        file: "/p/.claude/settings.json".to_owned(),
        sets: sets.to_owned(),
    };
    for sets in ["apiKeyHelper", "apiKeyHelper", "ANTHROPIC_API_KEY"] {
        h.file
            .update(|a| a.accept_payer(payer(&work, sets)))
            .unwrap();
    }
    let kept = [
        payer(&work, "apiKeyHelper"),
        payer(&work, "ANTHROPIC_API_KEY"),
    ];
    assert_eq!(h.read().paid_by(), kept);
    for (id, want) in [
        ("claude", "h7/account_unknown"),
        ("claude.aaaaaaaa", "h7/account_unknown"),
    ] {
        let got = h.file.update(|a| a.accept_payer(payer(id, "x")));
        assert_eq!(code(got), want, "{id}");
    }
    h.file.update(|a| a.remove(&work)).unwrap();
    assert!(h.read().paid_by().is_empty());
    let text = h.text() + "\n[[paid_by]]\naccount = \"claude\"\nfile = \"/f\"\nsets = \"x\"\n";
    h.write(&text);
    assert_eq!(code(h.file.read()), "h7/account_list_unreadable");
}
