#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_commands::parse::{Line, ParseError, parse};

#[test]
fn names_parse_with_or_without_the_slash_in_any_case() {
    assert_eq!(parse("/help"), Ok(Line::Help));
    assert_eq!(parse("  /Quit  "), Ok(Line::Quit));
    assert_eq!(parse("version"), Ok(Line::Version));
    assert_eq!(parse("/VERSION"), Ok(Line::Version));
}

#[test]
fn other_lines_are_coded() {
    assert_eq!(parse(""), Err(ParseError::Empty));
    assert_eq!(parse("   "), Err(ParseError::Empty));
    assert_eq!(parse("/"), Err(ParseError::NotACommand));
    assert_eq!(
        parse("/compact now"),
        Err(ParseError::Unknown("compact".into()))
    );
    assert_eq!(parse("/help me"), Err(ParseError::Usage("/help")));
    assert_eq!(parse("/quit now"), Err(ParseError::Usage("/quit")));
}

#[test]
fn parse_errors_map_to_schema_codes() {
    assert_eq!(
        parse("/nope").unwrap_err().into_error().code(),
        "h7/command_unknown"
    );
    assert_eq!(
        parse("").unwrap_err().into_error().code(),
        "h7/command_usage"
    );
    assert_eq!(
        parse("/version x").unwrap_err().into_error().code(),
        "h7/command_usage"
    );
    let text = parse("/nope").unwrap_err().into_error().to_string();
    assert_eq!(text, "/nope is not a built-in command");
}
