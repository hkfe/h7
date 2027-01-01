#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_plugins_host::catalog;
use h7_plugins_host::grant_diff::{GrantDiff, Held};
use h7_plugins_host::manifest::parse;
use h7_services_api::registry::GRANTS;

/// What a plugin with this manifest body (after the top keys) holds.
fn held(body: &str) -> Held {
    let text =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{body}");
    let m = parse(&text, "plugin.toml").unwrap();
    Held::of(&m, &catalog::uses(&m, GRANTS).unwrap())
}

fn diff(old: &str, new: &str) -> GrantDiff {
    GrantDiff::between(&held(old), &held(new))
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The doc of scope `tool`, as the diff words it.
fn doc_words(tool: &str) -> String {
    let doc = catalog::scope_of_tool(tool)
        .unwrap()
        .doc
        .trim_end_matches('.');
    let mut c = doc.chars();
    let first = c.next().unwrap().to_lowercase().to_string();
    first + c.as_str()
}

const GIT_READ: &str = "[services]\ngit = { version = \"^1\" }\n";

#[test]
fn each_field_of_the_diff() {
    // (old, new, field, what it holds, sensitive)
    let rows: &[(&str, &str, &str, &[&str], bool)] = &[
        (
            GIT_READ,
            "[services]\ngit = { version = \"^1\" }\nstorage = { version = \"^1\", scopes = [\"write\"] }\n",
            "added_scopes",
            &["storage:read", "storage:write"],
            false,
        ),
        (
            GIT_READ,
            "[services]\ngit = { version = \"^1\", scopes = [\"write\"] }\n",
            "added_scopes",
            &["git:write"],
            true,
        ),
        (
            "[services]\ngit = { version = \"^1\", scopes = [\"write\"] }\n",
            GIT_READ,
            "removed_scopes",
            &["git:write"],
            false,
        ),
        (
            "[services]\nnet = { version = \"^1\", scopes = [\"request\"], hosts = [\"a.example\"] }\n",
            "[services]\nnet = { version = \"^1\", scopes = [\"request\"], hosts = [\"a.example\", \"api.github.com\"] }\n",
            "added_hosts",
            &["api.github.com"],
            true,
        ),
        (
            "[services]\nexec = { version = \"^1\", scopes = [\"run\"], programs = [\"git\"] }\n",
            "[services]\nexec = { version = \"^1\", scopes = [\"run\"], programs = [\"gh\", \"git\"] }\n",
            "added_programs",
            &["exec:gh"],
            true,
        ),
        (
            GIT_READ,
            "[services]\ngit = { version = \"^1\" }\nfiles = { version = \"^1\", read = [\"$data/cache\"] }\n",
            "added_paths",
            &["files read $data/cache"],
            false,
        ),
        (
            GIT_READ,
            "[services]\ngit = { version = \"^1\" }\nfiles = { version = \"^1\", read = [\"$workspace\"] }\n",
            "added_paths",
            &["files read $workspace"],
            true,
        ),
        (
            GIT_READ,
            "[services]\ngit = { version = \"^1\" }\n[hooks.tool_check]\nwhy = \"Stops pushes.\"\n",
            "added_hooks",
            &["tool_check"],
            true,
        ),
        (
            "[services]\ntools = \"^1.0\"\n",
            "[services]\ntools = \"^1.0\"\n[tools.count]\ndescription = \"Count notes\"\n",
            "added_tools",
            &["count"],
            false,
        ),
    ];
    for (old, new, field, want, sensitive) in rows {
        let d = diff(old, new);
        let got = match *field {
            "added_scopes" => &d.added_scopes,
            "removed_scopes" => &d.removed_scopes,
            "added_hosts" => &d.added_hosts,
            "added_programs" => &d.added_programs,
            "added_paths" => &d.added_paths,
            "added_hooks" => &d.added_hooks,
            "added_tools" => &d.added_tools,
            _ => unreachable!(),
        };
        assert_eq!(got, &strings(want), "{field} of {new}");
        assert_eq!(d.sensitive, *sensitive, "sensitive of {field}: {d:?}");
    }
}

#[test]
fn a_host_or_program_the_grant_does_not_hold_is_no_addition() {
    // Without request, hosts grant nothing (default-deny).
    let d = diff(
        GIT_READ,
        "[services]\ngit = { version = \"^1\" }\nnet = { version = \"^1\", hosts = [\"a.example\"] }\n",
    );
    assert!(d.added_hosts.is_empty(), "{d:?}");
    assert!(!d.sensitive, "{d:?}");
}

#[test]
fn the_same_grant_is_an_empty_diff() {
    let d = diff(GIT_READ, GIT_READ);
    assert!(d.is_empty(), "{d:?}");
    assert!(!d.sensitive);
    assert_eq!(d.text(), "");
}

#[test]
fn a_hook_point_adds_its_scope_and_is_worded_once() {
    let d = diff(
        GIT_READ,
        "[services]\ngit = { version = \"^1\" }\n[hooks.tool_check]\nwhy = \"Stops pushes.\"\n",
    );
    assert_eq!(d.added_scopes, strings(&["hooks:check"]));
    assert_eq!(
        d.text(),
        format!("adds: {}.", doc_words("hooks:check")),
        "the point and its scope are one addition"
    );
}

#[test]
fn the_words_come_from_the_scope_docs() {
    let d = diff(
        "[services]\nnet = { version = \"^1\", scopes = [\"request\"], hosts = [\"a.example\"] }\n",
        "[services]\nnet = { version = \"^1\", scopes = [\"request\"], hosts = [\"a.example\", \"api.github.com\"] }\n",
    );
    assert_eq!(d.text(), "adds: send requests to api.github.com.");
    let d = diff(
        "[services]\ngit = { version = \"^1\", scopes = [\"write\"] }\n",
        GIT_READ,
    );
    assert_eq!(d.text(), format!("drops: {}.", doc_words("git:write")));
}
