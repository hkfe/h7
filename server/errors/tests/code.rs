#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_errors::Code;

const PLUGIN_ERROR: Code = Code::new("h7/plugin_error");

#[test]
fn a_const_code_reads_back() {
    assert_eq!(PLUGIN_ERROR.as_str(), "h7/plugin_error");
    assert_eq!(PLUGIN_ERROR.to_string(), "h7/plugin_error");
}

#[test]
fn good_codes_parse() {
    for text in ["h7/internal", "h7/plugin_error", "h7/i2_fallback"] {
        assert!(Code::parse(text).is_ok(), "{text}");
    }
}

#[test]
fn bad_codes_are_refused() {
    for text in [
        "",
        "h7/",
        "plugin_error",
        "h7/Plugin",
        "h7/plugin-error",
        "h7/_x",
        "h7/x_",
        "h7/a__b",
        "h7/9lives",
        "h8/x",
        "h7/x y",
    ] {
        assert!(Code::parse(text).is_err(), "{text}");
    }
}

#[test]
fn a_code_equals_its_text() {
    assert_eq!(PLUGIN_ERROR, "h7/plugin_error");
    assert!(PLUGIN_ERROR != "h7/internal");
}

#[test]
fn codes_are_capped_at_64_bytes() {
    // Literals, not `Box::leak`: a leaked box is a real leak under LSan
    // (devtools/sanitizers/run.sh asan), and `Code::parse` needs `'static`.
    const AT_CAP: &str = "h7/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const OVER_CAP: &str = "h7/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let (at_cap, over_cap) = (AT_CAP, OVER_CAP);
    assert_eq!(at_cap.len(), 64);
    assert_eq!(over_cap.len(), 65);
    assert!(Code::parse(at_cap).is_ok());
    assert!(Code::parse(over_cap).is_err());
}
