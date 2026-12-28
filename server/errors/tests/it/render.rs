#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{Code, Coded, H7Error, H7Handler, render_diagnostic, render_parts};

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

#[test]
fn a_next_step_the_head_ends_with_is_not_repeated() {
    let step = "upgrade this client to the server's H7 version";
    let rows = [
        format!("protocol 1 but the server speaks 2: {step}: h7/wire_version"),
        format!("protocol 1 but the server speaks 2: {step}"),
    ];
    for head in rows {
        assert_eq!(render_parts(&head, None, Some(step)), head);
    }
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

#[test]
fn blank_cause_lines_carry_no_trailing_whitespace() {
    assert_eq!(
        render_parts("x: h7/internal ", Some("one  \n\ntwo"), None),
        "x: h7/internal\n  cause:  one\n\n          two"
    );
}

/// A diagnostic that is not an `H7Error`: a plain message, an optional
/// code, and an optional diagnostic source.
#[derive(Debug)]
struct Plain {
    code: Option<&'static str>,
    inner: Option<Box<Plain>>,
}

impl std::fmt::Display for Plain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.inner.is_some() {
            "outer failed"
        } else {
            "inner failed"
        })
    }
}

impl std::error::Error for Plain {}

impl miette::Diagnostic for Plain {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        self.code
            .map(|c| Box::new(c) as Box<dyn std::fmt::Display + 'a>)
    }

    fn diagnostic_source(&self) -> Option<&dyn miette::Diagnostic> {
        self.inner.as_deref().map(|d| d as &dyn miette::Diagnostic)
    }
}

#[test]
fn a_foreign_diagnostic_gets_its_code_appended() {
    let d = Plain {
        code: Some("h7/internal"),
        inner: None,
    };
    assert_eq!(render_diagnostic(&d), "inner failed: h7/internal");
}

#[test]
fn a_foreign_diagnostic_without_a_code_is_its_message() {
    let d = Plain {
        code: None,
        inner: None,
    };
    assert_eq!(render_diagnostic(&d), "inner failed");
}

#[test]
fn the_code_is_appended_only_when_the_message_does_not_end_with_it() {
    // Display already ends with the code: not added twice.
    let e = H7Error::new(PLUGIN_ERROR, "stopped");
    assert_eq!(render_diagnostic(&e), "stopped: h7/plugin_error");
    // Naming the code elsewhere in the message is not enough.
    let d = Named("h7/internal happened");
    assert_eq!(render_diagnostic(&d), "h7/internal happened: h7/internal");
}

/// A coded diagnostic with a fixed message.
#[derive(Debug)]
struct Named(&'static str);

impl std::fmt::Display for Named {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Named {}

impl miette::Diagnostic for Named {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        Some(Box::new("h7/internal") as Box<dyn std::fmt::Display + 'a>)
    }
}

#[test]
fn the_later_of_with_cause_and_with_source_wins() {
    let e = H7Error::new(PLUGIN_ERROR, "stopped")
        .with_cause("first")
        .with_source(std::io::Error::other("disk"));
    assert_eq!(e.cause_text().as_deref(), Some("disk"));
    let e = e.with_cause("text again");
    assert_eq!(e.cause_text().as_deref(), Some("text again"));
}

#[test]
fn a_typed_source_is_kept_as_its_whole_chain() {
    #[derive(Debug, thiserror::Error)]
    #[error("middle")]
    struct Middle(#[source] std::io::Error);
    let e =
        H7Error::new(PLUGIN_ERROR, "stopped").with_source(Middle(std::io::Error::other("disk")));
    // The cause line is the whole chain, and the typed source stays
    // reachable link by link.
    assert_eq!(e.cause_text().as_deref(), Some("middle: disk"));
    let source = std::error::Error::source(&e).unwrap();
    assert_eq!(source.to_string(), "middle");
    let deeper = std::error::Error::source(source).map(ToString::to_string);
    assert_eq!(deeper.as_deref(), Some("disk"));
}

#[test]
fn the_diagnostic_source_is_the_cause_when_there_is_no_source() {
    let d = Plain {
        code: Some("h7/internal"),
        inner: Some(Box::new(Plain {
            code: None,
            inner: None,
        })),
    };
    assert_eq!(
        render_diagnostic(&d),
        "outer failed: h7/internal\n  cause:  inner failed"
    );
}
