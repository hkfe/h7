//! JSON written by JavaScript, read by serde_json.

use std::borrow::Cow;

/// `line` with every `\u` escape of a lone UTF-16 surrogate made `�`.
/// JavaScript's `JSON.stringify` writes a lone surrogate (a string cut
/// inside an emoji) as such an escape, and serde_json rejects the whole
/// line for it. Pairs, other escapes and an escaped backslash before a
/// `u` are left as they are.
pub fn lenient(line: &str) -> Cow<'_, str> {
    if !line.contains("\\ud") && !line.contains("\\uD") {
        return Cow::Borrowed(line);
    }
    let bytes = line.as_bytes();
    let mut out: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) != Some(&b'u') {
            // `\\`, `\"`, `\n`...: the next byte is not an escape's start.
            i += 2;
            continue;
        }
        let Some(unit) = hex4(bytes, i + 2) else {
            i += 2;
            continue;
        };
        let lone = match unit {
            0xD800..=0xDBFF => {
                let paired = bytes.get(i + 6) == Some(&b'\\')
                    && bytes.get(i + 7) == Some(&b'u')
                    && hex4(bytes, i + 8).is_some_and(|low| (0xDC00..=0xDFFF).contains(&low));
                if paired {
                    i += 12;
                    continue;
                }
                true
            }
            0xDC00..=0xDFFF => true,
            _ => false,
        };
        if lone {
            let out = out.get_or_insert_with(|| String::with_capacity(line.len()));
            out.push_str(&line[copied..i]);
            out.push_str("\\ufffd");
            copied = i + 6;
        }
        i += 6;
    }
    match out {
        None => Cow::Borrowed(line),
        Some(mut out) => {
            out.push_str(&line[copied..]);
            Cow::Owned(out)
        }
    }
}

/// The four hex digits at `at`, if there are four.
fn hex4(bytes: &[u8], at: usize) -> Option<u32> {
    let digits = bytes.get(at..at + 4)?;
    if !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u32::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::Value;

    fn text(line: &str) -> String {
        let value: Value = serde_json::from_str(&lenient(line)).unwrap();
        value["t"].as_str().unwrap().to_owned()
    }

    #[test]
    fn a_lone_surrogate_becomes_a_replacement_character() {
        // serde_json alone rejects these lines.
        assert!(serde_json::from_str::<Value>(r#"{"t":"a\ud83d"}"#).is_err());
        assert_eq!(text(r#"{"t":"a\ud83d"}"#), "a\u{fffd}");
        assert_eq!(text(r#"{"t":"\uDE00b"}"#), "\u{fffd}b");
        assert_eq!(text(r#"{"t":"\ud83dA"}"#), "\u{fffd}A");
        assert_eq!(text(r#"{"t":"\ud83d😀"}"#), "\u{fffd}\u{1f600}");
    }

    #[test]
    fn pairs_other_escapes_and_escaped_backslashes_are_left_alone() {
        let line = r#"{"t":"😀 \\ud83d \"é"}"#;
        assert!(matches!(lenient(line), Cow::Borrowed(_)));
        assert_eq!(text(line), "\u{1f600} \\ud83d \"\u{e9}");
        assert!(matches!(lenient(r#"{"t":"plain"}"#), Cow::Borrowed(_)));
    }
}
