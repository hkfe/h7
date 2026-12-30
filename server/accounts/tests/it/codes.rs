//! Every error has a registered code, a next step and no code in its text.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_accounts::{AccountsError, CODES, Gone};
use h7_errors::{Coded, H7Error, Registry};

const NAME: &str = "Work";

fn every_variant() -> Vec<AccountsError> {
    let (backend, name) = ("claude".to_owned(), NAME.to_owned());
    let io = || std::io::Error::other("disk on fire");
    vec![
        AccountsError::Unknown {
            provider: "Claude Code".into(),
            text: "wrok".into(),
            have: vec!["main".into()],
        },
        AccountsError::UnknownId("claude.k7fm2q9x".into()),
        AccountsError::Missing {
            backend: backend.clone(),
            name: name.clone(),
            folder: "/x".into(),
            why: Gone::Folder,
        },
        AccountsError::NoAnswer {
            name: name.clone(),
            folder: "/x".into(),
        },
        AccountsError::Removed {
            backend: backend.clone(),
            name: name.clone(),
        },
        AccountsError::NotReady {
            backend: backend.clone(),
            name: name.clone(),
        },
        AccountsError::MainChanged {
            backend: backend.clone(),
        },
        AccountsError::MainIsAccount {
            backend,
            name: name.clone(),
        },
        AccountsError::NotWritable {
            name: name.clone(),
            source: io(),
        },
        AccountsError::Unreadable {
            at: "line 12".into(),
            why: "x".into(),
        },
        AccountsError::NotSaved(io()),
        AccountsError::BadName {
            name,
            why: "x".into(),
        },
        AccountsError::BadFolder {
            folder: "/x".into(),
            why: "x".into(),
        },
        AccountsError::IsMain("remove"),
    ]
}

#[test]
fn every_error_is_coded_registered_and_says_what_to_do() {
    let registry = Registry::builtin();
    let mut used = BTreeSet::new();
    for e in every_variant() {
        used.insert(e.code());
        assert_eq!(Coded::code(&e).as_str(), e.code());
        assert!(!e.to_string().contains("h7/"), "{e}");
        assert!(!e.without_paths().contains("/x"), "{e}");
        let spec = registry.by_text(e.code()).unwrap();
        // Three errors have a better next step than their code's default.
        if !matches!(
            e,
            AccountsError::Removed { .. }
                | AccountsError::NoAnswer { .. }
                | AccountsError::MainIsAccount { .. }
        ) {
            let filled = spec.next_with(&[("backend", "claude"), ("name", NAME)]);
            assert_eq!(e.next_step(), filled);
        }
    }
    assert_eq!(used, CODES.iter().copied().collect());
}

#[test]
fn a_name_with_spaces_is_one_word_of_the_command() {
    let e = AccountsError::NotReady {
        backend: "claude".into(),
        name: "My Work".into(),
    };
    let quote = if cfg!(windows) { '"' } else { '\'' };
    assert!(
        e.next_step()
            .ends_with(&format!("login claude {quote}My Work{quote}"))
    );
}

#[test]
fn the_system_s_reason_is_shown_once() {
    let shown = H7Error::from(AccountsError::NotSaved(std::io::Error::other(
        "disk on fire",
    )))
    .render();
    assert_eq!(shown.matches("disk on fire").count(), 1, "{shown}");
}
