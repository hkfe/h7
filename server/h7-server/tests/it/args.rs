#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;

use h7_server::args::{Command, USAGE, parse};

fn p(args: &[&str]) -> Result<Command, String> {
    parse(args.iter().map(|s| s.to_string())).map_err(|e| e.to_string())
}

#[test]
fn the_basic_commands_parse() {
    assert_eq!(p(&["--help"]), Ok(Command::Help));
    assert_eq!(p(&["help"]), Ok(Command::Help));
    assert_eq!(p(&["--version"]), Ok(Command::Version));
    assert_eq!(p(&["check"]), Ok(Command::Check { home: None }));
    assert_eq!(
        p(&["check", "--home", "/tmp/h"]),
        Ok(Command::Check {
            home: Some(PathBuf::from("/tmp/h"))
        })
    );
}

#[test]
fn bad_arguments_are_coded_with_the_usage() {
    let err = parse(["frob".to_string()]).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage");
    assert!(err.to_string().contains("frob"));
    assert!(p(&["check", "--home"]).is_err());
    assert!(USAGE.contains("h7-server check"));
}

#[test]
fn short_aliases_and_extra_arguments() {
    assert_eq!(p(&["-h"]), Ok(Command::Help));
    assert_eq!(p(&["-V"]), Ok(Command::Version));
    // No command serves with the defaults.
    assert_eq!(
        p(&[]),
        Ok(Command::Serve {
            home: None,
            listen: Vec::new(),
            public: false,
        })
    );
    let err = parse(["check", "--home", "d", "extra"].map(String::from)).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage");
    assert!(err.to_string().contains("extra"));
}

#[test]
fn serve_takes_a_home_and_any_number_of_endpoints() {
    let want = Command::Serve {
        home: Some(PathBuf::from("/h")),
        listen: vec!["pipe:/h/s.sock".into(), "ws:127.0.0.1:0".into()],
        public: false,
    };
    let words = [
        "--home",
        "/h",
        "--listen",
        "pipe:/h/s.sock",
        "--listen",
        "ws:127.0.0.1:0",
    ];
    assert_eq!(p(&words), Ok(want.clone()));
    let mut with_command = vec!["serve"];
    with_command.extend(words);
    assert_eq!(p(&with_command), Ok(want));
    let err = parse(["serve", "--listen"].map(String::from)).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage");
    assert!(p(&["serve", "--port", "1"]).is_err());
    assert!(USAGE.contains("--listen"));
}

#[test]
fn public_is_a_flag_without_a_value() {
    let want = Command::Serve {
        home: None,
        listen: vec!["ws:0.0.0.0:7457".into()],
        public: true,
    };
    assert_eq!(
        p(&["serve", "--listen", "ws:0.0.0.0:7457", "--public"]),
        Ok(want.clone())
    );
    assert_eq!(p(&["--public", "--listen", "ws:0.0.0.0:7457"]), Ok(want));
    assert!(USAGE.contains("--public"));
}

#[test]
fn self_test_takes_one_folder() {
    assert_eq!(
        p(&["--self-test", "/tmp/st"]),
        Ok(Command::SelfTest {
            dir: PathBuf::from("/tmp/st")
        })
    );
    assert!(p(&["--self-test"]).is_err());
    assert!(p(&["--self-test", "/a", "/b"]).is_err());
    assert!(USAGE.contains("--self-test <dir>"));
}

#[test]
fn bug_takes_the_report_flags() {
    let Ok(Command::Bug(opts)) = p(&["bug", "--with-log", "--crash", "c1", "--home", "/h"]) else {
        panic!("bug did not parse");
    };
    assert!(opts.with_log);
    assert_eq!(opts.crash.as_deref(), Some("c1"));
    assert_eq!(opts.home, Some(PathBuf::from("/h")));
    let err = parse(["bug", "--with-chat"].map(String::from)).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/server_usage");
    assert!(USAGE.contains("h7-server bug"));
}

#[test]
fn account_takes_a_command_and_the_words_after_two_dashes() {
    use h7_server::account::AccountCommand;
    let account = |words: &[&str]| match p(&[&["account"], words].concat()) {
        Ok(Command::Account(opts)) => Ok(opts),
        Ok(other) => panic!("{other:?}"),
        Err(e) => Err(e),
    };
    let words = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let opts = account(&[
        "add", "codex", "Work", "--home", "/h", "--", "--print", "--home", "x",
    ])
    .unwrap();
    assert_eq!(opts.home, Some(PathBuf::from("/h")));
    assert_eq!(
        opts.command,
        AccountCommand::Add {
            provider: "codex".into(),
            name: Some("Work".into()),
            folder: None,
            print: false,
            login: words(&["--print", "--home", "x"]),
        }
    );
    let rename = account(&["rename", "claude", "work", "New name"]).unwrap();
    assert_eq!(
        rename.command,
        AccountCommand::Rename {
            who: words(&["claude", "work"]),
            name: "New name".into(),
        }
    );
    for help in [&[][..], &["help"], &["add", "--help"]] {
        assert_eq!(account(help).unwrap().command, AccountCommand::Help);
    }
    for bad in [
        &["rename", "work"][..],
        &["folder", "a", "b", "c", "d"],
        &["agreed", "work"],
        &["agreed", "--forget", "work"],
        &["remove"],
        &["main"],
        &["remove", "work", "--folder", "/x"],
        &["status", "work", "--", "x"],
        &["add", "claude", "Work", "--folder"],
        &["add", "claude", "--yes", "Work"],
        &["add"],
        &["add", "claude", "--print"],
        &["list", "--stay"],
    ] {
        assert!(account(bad).is_err(), "{bad:?}");
    }
    assert!(USAGE.contains("h7-server account"));
}
