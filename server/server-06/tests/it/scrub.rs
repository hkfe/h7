//! The scrubber (server/plugins/runtime/src/scrub.luau) on the cases in scrub/cases.toml.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server_06::scrub::Scrubber;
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

#[test]
fn every_case_is_scrubbed_as_listed() {
    let cases: Cases = toml::from_str(include_str!("../scrub/cases.toml")).unwrap();
    assert!(cases.case.len() >= 40);
    let s = Scrubber::new().unwrap();
    for case in cases.case {
        assert_eq!(
            s.scrub(&case.input(), &case.names()).unwrap(),
            case.want(),
            "{}",
            case.name
        );
    }
}

#[test]
fn names_are_found_in_home_paths() {
    let s = Scrubber::new().unwrap();
    assert_eq!(
        s.names(r"C:\Users\Ann Lee\x and /home/bob/y").unwrap(),
        // The first word of a name with a space goes too.
        ["Ann Lee", "Ann", "bob"]
    );
}
