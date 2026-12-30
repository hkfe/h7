#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{
    BUILTIN, Class, Code, ErrorSpec, Fixer, Registry, RegistryError, Retry, Severity, Show, global,
    install,
};

static EXTRA: &[ErrorSpec] = &[ErrorSpec {
    code: Code::new("h7/test_extra"),
    area: "test",
    title: "Extra",
    message: "",
    next: "nothing",
    fix: "",
    doc: "A test error.",
    class: Class::Info,
    severity: Severity::Info,
    fixer: Fixer::Nobody,
    retry: Retry::No,
    show: Show::Message,
    caller_fault: false,
    link: None,
    once: &[],
    fields: &[],
    since: "0.6.0",
    deprecated: None,
    replaces: &[],
}];

#[test]
fn global_is_builtin_until_installed_then_fixed() {
    assert_eq!(global().len(), BUILTIN.len());
    install(Registry::from_parts(&[BUILTIN, EXTRA]).unwrap()).unwrap();
    assert!(global().by_text("h7/test_extra").is_some());
    assert_eq!(
        install(Registry::builtin()),
        Err(RegistryError::AlreadyInstalled)
    );
}
