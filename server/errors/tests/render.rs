#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{Code, Coded, H7Error, H7Handler, render_parts};

const PLUGIN_ERROR: Code = Code::new("h7/plugin_error");
const CONFIG_INVALID: Code = Code::new("h7/config_invalid");

fn spec_example() -> H7Error {
    H7Error::new(PLUGIN_ERROR, "manager stopped")
        .with_cause("src/profile.luau:38 floor() got nil (Costs.Calls missing)")
        .with_next("it restarts in 30 s, or /plugin reload manager · /plugin log manager")
}

const SPEC_TEXT: &str = "manager stopped: h7/plugin_error
  cause:  src/profile.luau:38 floor() got nil (Costs.Calls missing)
  next:   it restarts in 30 s, or /plugin reload manager · /plugin log manager";

#[test]
fn renders_the_spec_example_exactly() {
    assert_eq!(spec_example().render(), SPEC_TEXT);
}

#[test]
fn display_is_the_first_line() {
    assert_eq!(
        spec_example().to_string(),
        "manager stopped: h7/plugin_error"
    );
}

#[test]
fn a_bare_error_is_one_line() {
    let e = H7Error::new(PLUGIN_ERROR, "manager stopped");
    assert_eq!(e.render(), "manager stopped: h7/plugin_error");
    assert_eq!(e.cause_text(), None);
    assert_eq!(e.next_step(), None);
}

#[test]
fn the_cause_is_the_source_chain() {
    let io = std::io::Error::new(std::io::ErrorKind::NotFound, "no such file");
    let e = H7Error::new(CONFIG_INVALID, "config.toml could not be read").with_source(io);
    assert_eq!(e.cause_text().as_deref(), Some("no such file"));
    assert!(std::error::Error::source(&e).is_some());
}

#[test]
fn long_causes_keep_their_lines_aligned() {
    let text = render_parts(
        "x: h7/internal",
        Some("line one\nline two"),
        Some("do this"),
    );
    assert_eq!(
        text,
        "x: h7/internal\n  cause:  line one\n          line two\n  next:   do this"
    );
}

#[test]
fn blank_parts_are_left_out() {
    assert_eq!(
        render_parts("x: h7/internal", Some("  "), Some("")),
        "x: h7/internal"
    );
}

#[derive(Debug, thiserror::Error)]
enum LoadError {
    #[error("config.toml could not be read")]
    Read(#[source] std::io::Error),
}

impl Coded for LoadError {
    fn code(&self) -> Code {
        CONFIG_INVALID
    }
    fn next_step(&self) -> Option<String> {
        Some("check the file's permissions".to_string())
    }
}

#[test]
fn a_coded_error_converts_with_the_question_mark() {
    fn load() -> Result<(), H7Error> {
        let failed: Result<(), LoadError> = Err(LoadError::Read(std::io::Error::other("denied")));
        failed?;
        Ok(())
    }
    let e = load().unwrap_err();
    assert_eq!(e.code(), CONFIG_INVALID);
    assert_eq!(
        e.render(),
        "config.toml could not be read: h7/config_invalid\n  cause:  denied\n  next:   check the file's permissions"
    );
}

struct Show<'a>(&'a dyn miette::Diagnostic);

impl std::fmt::Debug for Show<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        miette::ReportHandler::debug(&H7Handler, self.0, f)
    }
}

#[test]
fn the_miette_handler_prints_the_same_form() {
    let e = spec_example();
    assert_eq!(format!("{:?}", Show(&e)), SPEC_TEXT);
}

#[test]
fn the_diagnostic_carries_code_and_help() {
    let e = spec_example();
    let code = miette::Diagnostic::code(&e).map(|c| c.to_string());
    assert_eq!(code.as_deref(), Some("h7/plugin_error"));
    let help = miette::Diagnostic::help(&e).map(|h| h.to_string());
    assert_eq!(help.as_deref(), e.next_step());
}
