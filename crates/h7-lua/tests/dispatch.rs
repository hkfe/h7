//! The dispatch plugin's sanitizer (plugin-registry/dispatch/sanitize.luau):
//! what /dispatch posts publicly has no home paths, user names, emails,
//! tokens or account ids.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_lua::{Scripts, UiPiece};

/// The registry's dispatch plugin and a probe that scrubs its argument.
fn scripts() -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/dispatch");
    let plugin = temp.path().join("dispatch");
    fs::create_dir_all(&plugin).unwrap();
    for entry in fs::read_dir(&registry).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, plugin.join(path.file_name().unwrap())).unwrap();
    }
    fs::write(
        temp.path().join("probe.luau"),
        r#"local sanitize = h7.require("dispatch/sanitize")
           h7.command("scrub", "x", function(args, ctx)
             ctx.notify(sanitize.scrub(args, { "Zed-Q" }))
           end)"#,
    )
    .unwrap();
    let scripts = Scripts::load(vec![temp.path().to_path_buf()]);
    (temp, scripts)
}

fn scrub(scripts: &mut Scripts, text: &str) -> String {
    assert!(scripts.run_command("scrub", text, None));
    let out = scripts.take_output();
    match &out.last().unwrap().piece {
        UiPiece::Notice { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_sanitizer_loads_without_errors() {
    let (_temp, mut scripts) = scripts();
    let errors: Vec<_> = scripts
        .take_output()
        .into_iter()
        .filter(
            |u| matches!(&u.piece, UiPiece::Notice { level, .. } if *level == h7_lua::Level::Error),
        )
        .collect();
    assert_eq!(errors, []);
}

#[test]
fn home_paths_and_user_names_go() {
    let (_temp, mut s) = scripts();
    assert_eq!(
        scrub(
            &mut s,
            r"failed at C:\Users\heliosfr\Documents\h7\src\main.rs:3"
        ),
        r"failed at ~\Documents\h7\src\main.rs:3"
    );
    assert_eq!(
        scrub(
            &mut s,
            "cwd /home/alice/work and /Users/bob/x, then alice said hi"
        ),
        "cwd ~/work and ~/x, then <user> said hi"
    );
    assert_eq!(
        scrub(&mut s, r"c:/users/HeliosFR/.h7 is HELIOSFR's"),
        r"~/.h7 is <user>'s"
    );
    // Shared folders are not people; given names go too.
    assert_eq!(
        scrub(&mut s, r"C:\Users\Public\x by zed-q"),
        r"C:\Users\Public\x by <user>"
    );
}

#[test]
fn emails_tokens_and_keys_go() {
    let (_temp, mut s) = scripts();
    let cases = [
        (
            "mail me at jane.doe+h7@example.co.uk now",
            "mail me at <email> now",
        ),
        (
            "gh token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            "gh token <token>",
        ),
        (
            "pat github_pat_11ABCDEFG0123456789_abcdefXYZ",
            "pat <token>",
        ),
        ("key sk-ant-api03-AbCdEf_123-xyz", "key <token>"),
        ("openai sk-proj-abcdefghij0123456789", "openai <token>"),
        ("slack xoxb-1234-5678-abcdEFGH", "slack <token>"),
        // Split so secret scanners do not take the fake key for a real one.
        (concat!("aws AKIA", "ABCDEFGHIJKLMNOP"), "aws <token>"),
        (
            "Authorization: Bearer abcdefghijklmnop.qrstuvwx",
            "Authorization: Bearer <token>",
        ),
        ("jwt eyJhbGciOi.eyJzdWIiOiIx.c2lnbmF0dXJl", "jwt <token>"),
        (
            "API_KEY=hunter2 and password: \"p4ss\"",
            "API_KEY=<redacted> and password: \"<redacted>\"",
        ),
        (
            "https://bob:s3cret@github.com/o/r",
            "https://<redacted>@github.com/o/r",
        ),
        (
            "blob 9f8e7d6c5b4a39281706f5e4d3c2b1a0ZZ99yyxx done",
            "blob <secret> done",
        ),
    ];
    for (input, want) in cases {
        assert_eq!(scrub(&mut s, input), want, "{input}");
    }
}

#[test]
fn account_and_session_ids_go_but_ordinary_text_stays() {
    let (_temp, mut s) = scripts();
    assert_eq!(
        scrub(
            &mut s,
            "session 3f2a9c1e-7b4d-4e8f-9a0b-1c2d3e4f5a6b of acct_9XyZ12 in org-AbC123 by user_77aB"
        ),
        "session <id> of <id> in <id> by <id>"
    );
    assert_eq!(
        scrub(&mut s, "discord 123456789012345678 said"),
        "discord <id> said"
    );
    let plain = "H7 0.2.0 on windows x86_64: model opus, mode default, 42% context, $0.12; author: me; a basic idea; tokens 1200";
    assert_eq!(scrub(&mut s, plain), plain);
}

// The local agent's instructions: the issue, the branch, the review
// rounds, the fork fallback and a pull request that references the issue.
#[test]
fn the_agent_is_told_the_whole_way_to_a_pull_request() {
    let (temp, _) = scripts();
    fs::write(
        temp.path().join("probe2.luau"),
        r#"local prompt = h7.require("dispatch/prompt")
           h7.command("agent", "x", function(args, ctx)
             ctx.notify(prompt.agent({ repo = "hkfe/h7", number = 12, branch = "dispatch/12-x",
               base = "preview-iteration02", rounds = 3 }))
           end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![temp.path().to_path_buf()]);
    assert!(scripts.run_command("agent", "", None));
    let out = scripts.take_output();
    let UiPiece::Notice { text, .. } = &out.last().unwrap().piece else {
        panic!()
    };
    for part in [
        "gh issue view 12 --repo hkfe/h7",
        "branch `dispatch/12-x`",
        "at most 3 review rounds",
        "gh repo fork hkfe/h7",
        "git push -u fork dispatch/12-x",
        "--base preview-iteration02",
        "--label dispatch",
        "Fixes #12",
        "Opened by /dispatch from #12.",
        "No Co-Authored-By",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}
