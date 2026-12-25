//! Coverage of h7-errors' refusals and render edges: every rule
//! `Code::parse` refuses by, the registry's duplicate error
//! (`h7/registry_invalid`) through the real `from_parts`, and the
//! rendered head with and without the code suffix.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::error::Error as _;
use std::fmt;

use h7_errors::{
    BUILTIN, Code, CodeError, Coded, ErrorSpec, H7Error, H7Handler, REGISTRY_INVALID, Registry,
    RegistryError, render_diagnostic, render_parts,
};
use miette::{Diagnostic, ReportHandler};

const PLUGIN_ERROR: Code = Code::new("h7/plugin_error");

#[test]
fn parse_refuses_each_rule_and_names_the_text() {
    let refused: &[(&'static str, &str)] = &[
        ("", "empty"),
        ("h7", "shorter than the prefix"),
        ("h7/", "the prefix alone"),
        ("H7/plugin", "upper-case prefix"),
        ("h8/plugin", "another prefix"),
        ("h7:plugin", "another separator"),
        ("xh7/plugin", "text before the prefix"),
        ("h7/1plugin", "starts with a digit"),
        ("h7/_plugin", "starts with an underscore"),
        ("h7/plugin_", "ends with an underscore"),
        ("h7/plugin__error", "a double underscore"),
        ("h7/Plugin", "an upper-case letter"),
        ("h7/plugin-error", "a hyphen"),
        ("h7/plugin error", "a space"),
        ("h7/plugin.error", "a dot"),
        ("h7/plügin", "a non-ASCII letter"),
        ("h7/a/b", "a second slash"),
    ];
    for &(text, why) in refused {
        let err = Code::parse(text).expect_err(why);
        assert_eq!(err, CodeError { text });
        assert_eq!(err.text, text, "{why}");
        let shown = err.to_string();
        assert!(shown.contains(&format!("{text:?}")), "{why}: {shown}");
        assert!(shown.contains("is not an error code"), "{why}: {shown}");
    }
}

#[test]
fn parse_keeps_the_edge_cases_the_rules_allow() {
    for text in ["h7/a", "h7/a1", "h7/a_1", "h7/a1_b2_c3", "h7/z9"] {
        assert_eq!(Code::parse(text).unwrap().as_str(), text);
    }
    // 64 bytes is the cap; 65 is refused (also at the first rule).
    let long = "h7/".to_string() + &"a".repeat(61);
    let long: &'static str = Box::leak(long.into_boxed_str());
    assert!(Code::parse(long).is_ok());
    let over: &'static str = Box::leak(format!("{long}a").into_boxed_str());
    assert_eq!(Code::parse(over), Err(CodeError { text: over }));
}

#[test]
fn codes_compare_with_text_both_ways_and_order_by_text() {
    assert!(PLUGIN_ERROR == *"h7/plugin_error");
    assert!(PLUGIN_ERROR != *"h7/plugin");
    assert!(PLUGIN_ERROR == "h7/plugin_error");
    let a = Code::new("h7/a");
    let b = Code::new("h7/b");
    assert!(a < b);
    assert_eq!(format!("{a}"), "h7/a");
    assert_eq!(format!("{a:?}"), "Code(\"h7/a\")");
}

static FIRST: &[ErrorSpec] = &[ErrorSpec {
    code: Code::new("h7/test_cov_dup"),
    title: "first",
    next: "do {thing}",
    doc: "",
}];
static SECOND: &[ErrorSpec] = &[ErrorSpec {
    code: Code::new("h7/test_cov_dup"),
    title: "second",
    next: "",
    doc: "",
}];
static TWICE_IN_ONE: &[ErrorSpec] = &[
    ErrorSpec {
        code: Code::new("h7/test_cov_once"),
        title: "a",
        next: "",
        doc: "",
    },
    ErrorSpec {
        code: Code::new("h7/test_cov_once"),
        title: "b",
        next: "",
        doc: "",
    },
];

#[test]
fn a_duplicate_is_registry_invalid_with_its_next_step() {
    for parts in [
        &[FIRST, SECOND][..],
        &[TWICE_IN_ONE][..],
        &[BUILTIN, BUILTIN][..],
    ] {
        let err = Registry::from_parts(parts).unwrap_err();
        assert!(matches!(err, RegistryError::Duplicate(_)), "{err:?}");
        assert_eq!(Coded::code(&err), REGISTRY_INVALID);
        assert_eq!(Coded::code(&err), "h7/registry_invalid");
        assert!(err.to_string().contains("is declared twice"), "{err}");
        // The registry's own spec for the code exists and has a next step.
        let spec = Registry::builtin().get(REGISTRY_INVALID).unwrap();
        assert!(!spec.next.is_empty());
        let h7: H7Error = err.into();
        assert_eq!(h7.code(), REGISTRY_INVALID);
        assert_eq!(h7.next_step(), None, "the error itself has no next step");
        assert!(
            h7.render().ends_with(": h7/registry_invalid"),
            "{}",
            h7.render()
        );
    }
    // The duplicate names the code that repeats.
    let err = Registry::from_parts(&[FIRST, SECOND]).unwrap_err();
    assert_eq!(err, RegistryError::Duplicate(Code::new("h7/test_cov_dup")));
    assert_eq!(
        err.to_string(),
        "error code h7/test_cov_dup is declared twice"
    );
}

#[test]
fn an_empty_part_list_is_an_empty_registry_and_lookups_miss() {
    let reg = Registry::from_parts(&[]).unwrap();
    assert!(reg.is_empty());
    assert_eq!(reg.get(PLUGIN_ERROR), None);
    assert_eq!(reg.by_text("h7/plugin_error"), None);
    assert_eq!(reg.iter().count(), 0);
    let builtin = Registry::builtin();
    assert_eq!(builtin.by_text("h7/no_such_code"), None);
    assert_eq!(builtin.by_text("not even a code"), None);
    assert_eq!(
        builtin.by_text("h7/plugin_error").unwrap().code,
        PLUGIN_ERROR
    );
}

#[test]
fn spec_errors_fill_the_next_step_or_leave_it_out() {
    let filled = FIRST[0].error("it broke", &[("thing", "x")]);
    assert_eq!(filled.code(), "h7/test_cov_dup");
    assert_eq!(filled.message(), "it broke");
    assert_eq!(filled.next_step(), Some("do x"));
    assert_eq!(filled.render(), "it broke: h7/test_cov_dup\n  next:   do x");
    let bare = SECOND[0].error("it broke", &[]);
    assert_eq!(bare.next_step(), None);
    assert_eq!(bare.render(), "it broke: h7/test_cov_dup");
}

/// A typed error with a two-level source chain.
#[derive(Debug, thiserror::Error)]
#[error("outer")]
struct Outer(#[source] Middle);

#[derive(Debug, thiserror::Error)]
#[error("middle")]
struct Middle(#[source] std::io::Error);

impl Coded for Outer {
    fn code(&self) -> Code {
        PLUGIN_ERROR
    }
}

#[test]
fn a_coded_error_keeps_its_whole_chain_and_default_next_step() {
    let e = Outer(Middle(std::io::Error::other("disk")));
    assert_eq!(Coded::next_step(&e), None);
    let h7: H7Error = e.into();
    assert_eq!(h7.cause_text().as_deref(), Some("middle: disk"));
    assert_eq!(h7.next_step(), None);
    assert_eq!(
        h7.render(),
        "outer: h7/plugin_error\n  cause:  middle: disk"
    );
    // The cause is kept as text: one source, no deeper chain.
    let source = h7.source().unwrap();
    assert_eq!(source.to_string(), "middle: disk");
    assert!(source.source().is_none());
}

#[test]
fn with_source_and_with_cause_replace_each_other() {
    let e = H7Error::new(PLUGIN_ERROR, "stopped")
        .with_cause("first")
        .with_source(Middle(std::io::Error::other("io")));
    assert_eq!(e.cause_text().as_deref(), Some("middle: io"));
    let e = e.with_cause("text again");
    assert_eq!(e.cause_text().as_deref(), Some("text again"));
    assert_eq!(e.source().unwrap().to_string(), "text again");
}

#[test]
fn h7_errors_are_miette_diagnostics_with_code_and_help() {
    let e = H7Error::new(PLUGIN_ERROR, "stopped").with_next("reload it");
    assert_eq!(
        Diagnostic::code(&e).map(|c| c.to_string()).as_deref(),
        Some("h7/plugin_error")
    );
    assert_eq!(
        Diagnostic::help(&e).map(|h| h.to_string()).as_deref(),
        Some("reload it")
    );
    let bare = H7Error::new(PLUGIN_ERROR, "stopped");
    assert!(Diagnostic::help(&bare).is_none());
    // Its Display already ends with the code, so it is not added twice.
    assert_eq!(
        render_diagnostic(&e),
        "stopped: h7/plugin_error\n  next:   reload it"
    );
}

/// A diagnostic whose message may already end with its code.
#[derive(Debug)]
struct Foreign {
    message: &'static str,
    code: Option<&'static str>,
    help: Option<&'static str>,
}

impl fmt::Display for Foreign {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for Foreign {}

impl Diagnostic for Foreign {
    fn code<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.code.map(|c| Box::new(c) as Box<dyn fmt::Display + 'a>)
    }

    fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.help.map(|h| Box::new(h) as Box<dyn fmt::Display + 'a>)
    }
}

#[test]
fn render_adds_the_code_suffix_only_when_missing() {
    let with_suffix = Foreign {
        message: "stopped: h7/plugin_error",
        code: Some("h7/plugin_error"),
        help: None,
    };
    assert_eq!(render_diagnostic(&with_suffix), "stopped: h7/plugin_error");
    let without = Foreign {
        message: "stopped",
        code: Some("h7/plugin_error"),
        help: Some("reload"),
    };
    assert_eq!(
        render_diagnostic(&without),
        "stopped: h7/plugin_error\n  next:   reload"
    );
    // A message that only contains the code elsewhere still gets it.
    let inside = Foreign {
        message: "h7/plugin_error happened",
        code: Some("h7/plugin_error"),
        help: None,
    };
    assert_eq!(
        render_diagnostic(&inside),
        "h7/plugin_error happened: h7/plugin_error"
    );
    let no_code = Foreign {
        message: "stopped",
        code: None,
        help: Some("  "),
    };
    assert_eq!(render_diagnostic(&no_code), "stopped");
}

/// Prints through the handler without installing it as the hook.
struct ViaHandler<'a>(&'a dyn Diagnostic);

impl fmt::Debug for ViaHandler<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        H7Handler.debug(self.0, f)
    }
}

#[test]
fn the_handler_prints_the_rendered_form() {
    let e = H7Error::new(PLUGIN_ERROR, "stopped")
        .with_cause("a\nb")
        .with_next("reload");
    assert_eq!(format!("{:?}", ViaHandler(&e)), e.render());
    assert_eq!(
        format!("{:?}", ViaHandler(&e)),
        "stopped: h7/plugin_error\n  cause:  a\n          b\n  next:   reload"
    );
}

#[test]
fn render_parts_trims_and_skips_blank_parts() {
    assert_eq!(render_parts("head  ", None, None), "head");
    assert_eq!(render_parts("head", Some(""), Some("\n")), "head");
    assert_eq!(
        render_parts("head", Some("one  \ntwo"), None),
        "head\n  cause:  one\n          two"
    );
    assert_eq!(
        render_parts("head", Some("x\n\ny"), Some("go")),
        "head\n  cause:  x\n\n          y\n  next:   go"
    );
}
