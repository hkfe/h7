#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::{Class, H7Error, PluginCode, PluginCodeError, Retry, codes};

#[test]
fn a_plugin_code_reads_back_its_parts() {
    let code = PluginCode::parse("git-sync/no_repo").unwrap();
    assert_eq!(code.plugin(), "git-sync");
    assert_eq!(code.name(), "no_repo");
    assert_eq!(code.as_str(), "git-sync/no_repo");
    assert_eq!(code.to_string(), "git-sync/no_repo");
    assert_eq!(PluginCode::new("git-sync", "no_repo").unwrap(), code);
}

#[test]
fn bad_plugin_codes_are_refused() {
    for text in [
        "",
        "no_repo",
        "/no_repo",
        "git/",
        "h7/no_repo",
        "Git/no_repo",
        "git/No_repo",
        "git/no-repo",
        "git_sync/x/y",
        "git/no repo",
        "g\u{ee}t/x",
    ] {
        let err = PluginCode::parse(text).unwrap_err();
        assert_eq!(
            err,
            PluginCodeError {
                text: text.to_string()
            },
            "{text}"
        );
    }
}

#[test]
fn a_plugin_error_carries_its_code_and_class() {
    let code = PluginCode::parse("github/rate_limited").unwrap();
    let err = H7Error::plugin(
        code.clone(),
        Class::Network,
        Retry::Yes,
        "GitHub said to wait 30 s",
    )
    .with_next("try again in a minute");
    assert_eq!(err.plugin_code(), Some(&code));
    assert_eq!(err.plugin_class(), Some((Class::Network, Retry::Yes)));
    assert_eq!(err.code_text(), "github/rate_limited");
    // Code that only knows h7/ codes sees the one that stands for a
    // plugin's failure.
    assert_eq!(err.code(), codes::PLUGIN_ERROR);
    assert_eq!(
        err.to_string(),
        "GitHub said to wait 30 s: github/rate_limited"
    );
    assert_eq!(
        err.render(),
        "GitHub said to wait 30 s: github/rate_limited\n  next:   try again in a minute"
    );
    let shown = miette::Diagnostic::code(&err).unwrap().to_string();
    assert_eq!(shown, "github/rate_limited");
}

#[test]
fn a_core_error_has_no_plugin_code() {
    let err = H7Error::new(codes::DENIED, "no");
    assert_eq!(err.plugin_code(), None);
    assert_eq!(err.plugin_class(), None);
    assert_eq!(err.code_text(), "h7/denied");
}
