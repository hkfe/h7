#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{BUILTIN, Code, ErrorSpec, Registry, RegistryError, global, install};

static EXTRA: &[ErrorSpec] = &[ErrorSpec {
    code: Code::new("h7/test_extra"),
    title: "Extra",
    next: "nothing",
    doc: "A test error.",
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
