//! Properties of the "don't ask again" rules, the approval safety floor:
//!
//! - self-cover: a rule made for a request is valid, the request is above
//!   the floor, and the rule allows it;
//! - floor: no rule, made or read from any JSON, allows a request below
//!   the floor;
//! - persisted rules: a valid rule read from JSON writes back the same;
//!   an invalid one allows nothing;
//! - spelling: other spellings of a path never reach past a rule's folder.
//!
//! `PROPTEST_CASES` sets the number of cases (256 by default; the nightly
//! run uses more).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_threads::approval::rules::{Rule, floor_permits};
use proptest::prelude::*;
use serde_json::{Value, json};

const PICK_1: &[&str] = &[
    "\n", "\r", "\u{0}", "\u{85}", "\u{a0}", "\u{2028}", "\u{2029}", "\u{3000}", "\u{feff}",
    "\u{1b}",
];
const PICK_2: &[&str] = &[" ", " ", " ", "  ", "\t", "\n", "\u{a0}", "\r"];
const PICK_3: &[&str] = &["", "", " ", "\t", "\n"];
const PICK_4: &[&str] = &["", "", "", " ", "\n", "\r\n", "\t"];
const PICK_5: &[&str] = &[
    "",
    "",
    "/",
    "\\",
    "C:\\",
    "C:/",
    "c:\\",
    "D:",
    "\\\\?\\C:\\",
    "\\\\srv\\sh\\",
    "/C:/",
    "~/",
];
const PICK_6: &[&str] = &["/", "\\", "/", "\\\\"];
const PICK_7: &[&str] = &["a.rs", "notes.md", "config", "x.ipynb", ""];
const PICK_8: &[&str] = &["https", "http", "HTTPS", "file", "ftp", ""];
const PICK_9: &[&str] = &["://", "://", ":/", ""];
const PICK_10: &[&str] = &["", "", "user@", "docs.rs@", ":@"];
const PICK_11: &[&str] = &[
    "docs.rs",
    "Docs.RS",
    "evil.example",
    "docs.rs.evil.example",
    "",
    "[::1]",
    "[]",
];
const PICK_12: &[&str] = &["", "", ":443", ":", ":8080"];
const PICK_13: &[&str] = &["", "/", "/x?y=1", "\\x", "#f", "/../.."];

const TOOLS: &[&str] = &[
    "Bash",
    "PowerShell",
    "Edit",
    "Write",
    "Read",
    "MultiEdit",
    "NotebookEdit",
    "WebFetch",
    "Glob",
    "Grep",
    "Task",
    "ExitPlanMode",
    "AskUserQuestion",
    "Patch",
    "Permissions",
    "mcp__github__create_issue",
    "mcp__x",
    "",
];

fn tool() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => proptest::sample::select(TOOLS).prop_map(str::to_string),
        1 => "[A-Za-z_]{0,12}",
    ]
}

/// Words a command is made of: programs (by many names), subcommands,
/// flags, quotes, shell words, every metacharacter, odd spaces and
/// control characters.
fn word() -> impl Strategy<Value = String> {
    const WORDS: &[&str] = &[
        "git",
        "git.exe",
        "/usr/bin/git",
        "GIT",
        "cargo",
        "python",
        "python3.12",
        "py",
        "node",
        "npm",
        "ls",
        "psql",
        "echo",
        "test",
        "status",
        "push",
        "run",
        "-C",
        "-c",
        "+nightly",
        "--version",
        "x.py",
        "bash",
        "sh",
        "pwsh.exe",
        "env",
        "sudo",
        "timeout",
        "xargs",
        "find",
        "!",
        ".",
        "source",
        "if",
        "for",
        "X=1",
        "\"C:/Program",
        "Files/a.exe\"",
        "'a b'",
        "C:\\tools\\a.exe",
        "C:/Program\\ Files/x",
        "./check",
        "$(rm",
        "x)",
        "`id`",
        "a;b",
        "a&b",
        "a|b",
        "a>b",
        "<x",
        "{",
        "}",
        "(",
        ")",
        "@(",
        "$HOME",
        "~",
        "*",
    ];
    prop_oneof![
        6 => proptest::sample::select(WORDS).prop_map(str::to_string),
        1 => "[a-z0-9._-]{1,8}",
        1 => "\\PC{1,6}",
        1 => proptest::sample::select(PICK_1)
        .prop_map(str::to_string),
    ]
}

fn command() -> impl Strategy<Value = String> {
    let sep = proptest::sample::select(PICK_2);
    (
        proptest::sample::select(PICK_3),
        prop::collection::vec((word(), sep), 0..5),
        proptest::sample::select(PICK_4),
    )
        .prop_map(|(lead, words, tail)| {
            let mut out = lead.to_string();
            for (w, s) in words {
                out.push_str(&w);
                out.push_str(s);
            }
            out.push_str(tail);
            out
        })
}

/// Paths in every spelling: mixed separators, `..`, protected folders in
/// any case, drives with and without a root, UNC shares.
fn path() -> impl Strategy<Value = String> {
    const PARTS: &[&str] = &[
        "src",
        "a.rs",
        "lib",
        "..",
        ".",
        ".git",
        ".GIT",
        ".Git",
        ".h7",
        ".claude",
        ".SSH",
        "hooks",
        "x y",
        "é",
        "C:",
        "D:",
        "c:",
        "\\\\server\\share",
        "//server/share",
        "",
    ];
    let lead = proptest::sample::select(PICK_5);
    let sep = proptest::sample::select(PICK_6);
    (
        lead,
        prop::collection::vec((proptest::sample::select(PARTS), sep), 0..5),
        proptest::sample::select(PICK_7),
    )
        .prop_map(|(lead, parts, file)| {
            let mut out = lead.to_string();
            for (p, s) in parts {
                out.push_str(p);
                out.push_str(s);
            }
            out.push_str(file);
            out
        })
}

fn url() -> impl Strategy<Value = String> {
    (
        proptest::sample::select(PICK_8),
        proptest::sample::select(PICK_9),
        proptest::sample::select(PICK_10),
        proptest::sample::select(PICK_11),
        proptest::sample::select(PICK_12),
        proptest::sample::select(PICK_13),
    )
        .prop_map(|(s, sep, user, host, port, rest)| format!("{s}{sep}{user}{host}{port}{rest}"))
}

/// A tool's input, with the keys any tool reads and some it does not.
fn input() -> impl Strategy<Value = Value> {
    (
        prop::option::of(command()),
        prop::option::of(path()),
        prop::option::of(path()),
        prop::option::of(url()),
        prop::option::of(prop::collection::vec(
            (path(), prop::option::of(path())),
            0..4,
        )),
        any::<bool>(),
    )
        .prop_map(|(command, file, notebook, url, changes, odd)| {
            let mut v = json!({});
            if let Some(c) = command {
                v["command"] = json!(c);
            }
            if let Some(f) = file {
                v["file_path"] = json!(f);
            }
            if let Some(n) = notebook {
                v["notebook_path"] = json!(n);
            }
            if let Some(u) = url {
                v["url"] = json!(u);
            }
            if let Some(changes) = changes {
                // A Codex patch: its files, and where one moves.
                v["changes"] = (changes.into_iter())
                    .map(|(path, to)| json!({"path": path, "kind": {"type": "update", "move_path": to}}))
                    .collect();
            }
            if odd {
                // Not a string where one is read.
                v["command"] = json!(7);
            }
            v
        })
}

/// A request: a tool and its input, often of the kind the tool takes.
fn request() -> impl Strategy<Value = (String, Value)> {
    (tool(), input())
}

/// Rules as any build, file or hand might hold them.
fn rule() -> impl Strategy<Value = Rule> {
    prop_oneof![
        tool().prop_map(Rule::Tool),
        (tool(), prop::collection::vec(word(), 0..4))
            .prop_map(|(tool, words)| Rule::Command { tool, words }),
        (tool(), path()).prop_map(|(tool, dir)| Rule::Files {
            tool,
            dir: dir.into()
        }),
        (tool(), url()).prop_map(|(tool, host)| Rule::Host { tool, host }),
    ]
}

/// JSON that may or may not read as a rule.
fn rule_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        word().prop_map(Value::from),
        tool().prop_map(Value::from),
        path().prop_map(Value::from),
    ];
    let value = leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::btree_map("[a-z_]{1,8}", inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    });
    prop_oneof![
        tool().prop_map(|t| json!({ "tool": t })),
        (tool(), prop::collection::vec(word(), 0..4))
            .prop_map(|(t, w)| json!({"command": {"tool": t, "words": w}})),
        (tool(), path()).prop_map(|(t, d)| json!({"files": {"tool": t, "dir": d}})),
        (tool(), url()).prop_map(|(t, h)| json!({"host": {"tool": t, "host": h}})),
        value,
    ]
}

proptest! {
    #[test]
    fn a_rule_made_for_a_request_covers_it((tool, input) in request()) {
        if let Some(rule) = Rule::for_request(&tool, &input) {
            prop_assert!(rule.is_valid(), "{rule:?} from {tool} {input}");
            prop_assert!(floor_permits(&tool, &input), "{rule:?}: {tool} {input} is below the floor");
            prop_assert!(rule.allows(&tool, &input), "{rule:?} does not allow {tool} {input}");
            prop_assert_eq!(&tool, rule.tool());
        }
    }

    #[test]
    fn no_rule_allows_below_the_floor(rule in rule(), (tool, input) in request()) {
        if rule.allows(&tool, &input) {
            prop_assert!(floor_permits(&tool, &input), "{rule:?} allows {tool} {input}");
            prop_assert!(rule.is_valid());
        }
    }

    #[test]
    fn a_rule_from_any_json_allows_nothing_below_the_floor(
        value in rule_json(),
        (tool, input) in request(),
    ) {
        let Ok(rule) = serde_json::from_value::<Rule>(value) else {
            return Ok(());
        };
        if rule.is_valid() {
            let text = serde_json::to_string(&rule).unwrap();
            prop_assert_eq!(serde_json::from_str::<Rule>(&text).unwrap(), rule.clone());
        }
        if rule.allows(&tool, &input) {
            prop_assert!(rule.is_valid());
            prop_assert!(floor_permits(&tool, &input), "{rule:?} allows {tool} {input}");
        }
    }

    // A rule made for one request allows another only for the same tool
    // or one of the same family (any shell; any file change, Codex patches
    // too, as Edit reads as edit and create), kept by name or in the kind
    // form, and for a shell, only one with the same program and subcommand.
    #[test]
    fn a_rule_allows_only_its_own_kind(
        (tool, input) in request(),
        (other_tool, other) in request(),
    ) {
        let Some(named) = Rule::for_request(&tool, &input) else {
            return Ok(());
        };
        let kind = named.clone().in_kind_form(&input);
        prop_assert!(kind.is_valid(), "{kind:?} from {tool} {input}");
        prop_assert!(kind.allows(&tool, &input), "{kind:?} does not allow {tool} {input}");
        for rule in [named, kind] {
            if !rule.allows(&other_tool, &other) {
                continue;
            }
            prop_assert_eq!(family(&other_tool), family(&tool), "{:?} allows {}", rule, other_tool);
            if let Rule::Command { words, .. } = &rule {
                let again = Rule::for_request(&other_tool, &other);
                let same = matches!(&again, Some(Rule::Command { words: w, .. }) if w == words);
                prop_assert!(same, "{rule:?} allows {other}");
            }
        }
    }
}

/// The tools one rule may cover: shells, file changes, or one tool.
fn family(tool: &str) -> &str {
    match tool {
        "Bash" | "PowerShell" => "run",
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" | "Patch" => "change",
        other => other,
    }
}

// A case the property test found: on Windows the patch "/C:/a.rs" got the
// rule `Files { dir: "C:" }`, which is not valid and does not allow it.
#[test]
fn a_url_style_drive_patch_gets_no_rule() {
    for path in ["/C:/a.rs", "/C:/src/a.rs"] {
        let input =
            json!({"changes": [{"path": path, "kind": {"type": "update", "move_path": null}}]});
        assert_eq!(Rule::for_request("Patch", &input), None, "{path}");
        assert!(!floor_permits("Patch", &input), "{path}");
    }
}

// Other spellings of a path outside a rule's folder never get in: the
// answers are pinned, so a change shows here.
#[test]
fn spellings_of_a_path_are_pinned() {
    let rule = Rule::for_request("Edit", &json!({"file_path": "src/main.rs"})).unwrap();
    let cases: &[(&str, bool)] = &[
        ("src/lib.rs", true),
        ("src/deep/a.rs", true),
        ("src/../x.rs", false),
        ("src/.git/config", false),
        ("src/.GIT/config", false),
        ("./src/a.rs", false),
        ("lib/a.rs", false),
        ("/src/a.rs", false),
        ("C:src/a.rs", false),
        ("\\\\srv\\share\\src\\a.rs", false),
    ];
    for (path, allowed) in cases {
        let got = rule.allows("Edit", &json!({ "file_path": path }));
        assert_eq!(got, *allowed, "{path}");
    }
    let back = Rule::for_request("Edit", &json!({"file_path": "src\\main.rs"})).unwrap();
    if cfg!(windows) {
        assert_eq!(back, rule);
    } else {
        // One file in the session folder: the rule is for that folder.
        assert_eq!(back.label(), "Edit in this folder");
        assert!(!back.allows("Edit", &json!({"file_path": "../src/main.rs"})));
    }
}
