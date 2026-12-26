//! The surrogate repair applied to JSON written by JavaScript.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_contract::lenient::lenient;
use serde_json::Value;

#[test]
fn lenient_repairs_only_lone_surrogates() {
    // (input, output, the text the input reads as inside a JSON string)
    let cases: &[(&str, &str, Option<&str>)] = &[
        // Pairs, other escapes and escaped backslashes are left alone.
        (
            r"\ud83d\ude00 \uD83D\uDE00",
            r"\ud83d\ude00 \uD83D\uDE00",
            Some("\u{1f600} \u{1f600}"),
        ),
        (
            r#"😀 \\ud83d \"é"#,
            r#"😀 \\ud83d \"é"#,
            Some("\u{1f600} \\ud83d \"\u{e9}"),
        ),
        ("plain", "plain", Some("plain")),
        (r"\u0041\n", r"\u0041\n", Some("A\n")),
        (r"\\ud83d", r"\\ud83d", None),
        (r"\udZZZ", r"\udZZZ", None),
        // A high surrogate without its low half is lone.
        (r"a\ud83d", r"a\ufffd", Some("a\u{fffd}")),
        (r"\ud83dA", r"\ufffdA", Some("\u{fffd}A")),
        (r"\ud83d😀", r"\ufffd😀", Some("\u{fffd}\u{1f600}")),
        (r"\ud83d\u0041", r"\ufffd\u0041", Some("\u{fffd}A")),
        (r"\ud83d\n", r"\ufffd\n", Some("\u{fffd}\n")),
        (r"\ud83dXude00", r"\ufffdXude00", None),
        (r"\ud83d\\ude00", r"\ufffd\\ude00", Some("\u{fffd}\\ude00")),
        (r"\ud83d\ud83d\ude00", r"\ufffd\ud83d\ude00", None),
        (r"\ud83d\ude0", r"\ufffd\ude0", None),
        // A lone low surrogate is replaced wherever it is.
        (r"\uDE00b", r"\ufffdb", Some("\u{fffd}b")),
        (r"\ude00", r"\ufffd", None),
        (r"\uDFFFz", r"\ufffdz", None),
        (r"a\udc00", r"a\ufffd", None),
        // Surrogates after a pair are still seen.
        (
            r"\ud83d\ude00\ud83d",
            r"\ud83d\ude00\ufffd",
            Some("\u{1f600}\u{fffd}"),
        ),
        // Short escapes and bad `\u` escapes are stepped over.
        (r"\n\ud83d", r"\n\ufffd", None),
        (r"\uZZZZ\ud83d", r"\uZZZZ\ufffd", None),
        (r"ab\u12\ud83d", r"ab\u12\ufffd", None),
        (r"\ud83d\ud83d", r"\ufffd\ufffd", None),
        (r"\udead\ud83dx", r"\ufffd\ufffdx", None),
        // A trailing backslash or `\u` ends the line safely.
        (r"\ud83d\", r"\ufffd\", None),
        (r"\ud83d\u", r"\ufffd\u", None),
    ];
    for &(input, output, text) in cases {
        assert_eq!(lenient(input), output, "{input}");
        if let Some(text) = text {
            let line = format!(r#"{{"t":"{input}"}}"#);
            let value: Value = serde_json::from_str(&lenient(&line)).unwrap();
            assert_eq!(value["t"].as_str(), Some(text), "{input}");
        }
    }
}
