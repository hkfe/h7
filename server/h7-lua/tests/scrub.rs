//! The scrubber (lua/scrub.luau) on the cases in scrub/cases.toml, from
//! Rust (`Scrubber`) and from a plugin (`h7.scrub`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{Scripts, Scrubber, UiPiece};
use serde::Deserialize;

#[derive(Deserialize)]
struct Cases {
    case: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    name: String,
    input: Input,
    /// What comes out; the input itself if not given.
    want: Option<String>,
    names: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Input {
    Text(String),
    /// Joined: a fake key in parts is not taken for a real one.
    Parts(Vec<String>),
}

impl Case {
    fn input(&self) -> String {
        match &self.input {
            Input::Text(t) => t.clone(),
            Input::Parts(p) => p.concat(),
        }
    }

    fn want(&self) -> String {
        self.want.clone().unwrap_or_else(|| self.input())
    }

    fn names(&self) -> Vec<String> {
        self.names.clone().unwrap_or_else(|| vec!["Zed-Q".into()])
    }
}

fn cases() -> Vec<Case> {
    let text = include_str!("scrub/cases.toml");
    let cases: Cases = toml::from_str(text).unwrap();
    assert!(cases.case.len() >= 40);
    cases.case
}

#[test]
fn every_case_from_rust() {
    let s = Scrubber::new().unwrap();
    for case in cases() {
        assert_eq!(
            s.scrub(&case.input(), &case.names()).unwrap(),
            case.want(),
            "{}",
            case.name
        );
    }
}

/// A plugin that scrubs its command's argument with `names`.
fn probe() -> (tempfile::TempDir, Scripts) {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("probe.luau"),
        r#"h7.command("scrub", "x", function(args, ctx)
             ctx.notify(h7.scrub(args, { "Zed-Q" }))
           end)
           h7.command("names", "x", function(args, ctx)
             ctx.notify(table.concat(h7.scrub_names(args), "|"))
           end)
           h7.command("has", "x", function(args, ctx)
             ctx.notify(tostring(h7.api.has("scrub")))
           end)"#,
    )
    .unwrap();
    let scripts = Scripts::load(vec![temp.path().to_path_buf()]);
    (temp, scripts)
}

fn run(scripts: &mut Scripts, command: &str, args: &str) -> String {
    assert!(scripts.run_command(command, args, None));
    let out = scripts.take_output();
    match &out.last().unwrap().piece {
        UiPiece::Notice { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn every_case_from_a_plugin() {
    let (_temp, mut scripts) = probe();
    for case in cases().into_iter().filter(|c| c.names.is_none()) {
        assert_eq!(
            run(&mut scripts, "scrub", &case.input()),
            case.want(),
            "{}",
            case.name
        );
    }
}

#[test]
fn plugins_find_names_and_can_ask_for_the_scrubber() {
    let (_temp, mut scripts) = probe();
    assert_eq!(run(&mut scripts, "has", ""), "true");
    assert_eq!(
        run(&mut scripts, "names", r"C:\Users\Ann Lee\x and /home/bob/y"),
        // The first word of a name with a space goes too (dispatch relies on it).
        "Ann Lee|Ann|bob"
    );
}

#[test]
fn the_plugin_registry_copy_still_matches() {
    // dispatch keeps its own copy until a release has h7.scrub; the two
    // must not drift apart.
    let core = include_str!("../lua/scrub.luau");
    let dispatch = include_str!("../../../plugin-registry/dispatch/sanitize.luau");
    let body = |text: &'static str| &text[text.find("local sanitize = {}").unwrap()..];
    assert_eq!(body(core), body(dispatch));
}
