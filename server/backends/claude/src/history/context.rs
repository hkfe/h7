//! The `<context>` blocks H7 puts before a message for its context chips
//! (h7-core's `chips::with_context` writes them). Read here so a stored
//! chat's title and a transcript show what the user typed, not a block.

const OPEN: &str = "<context source=\"";
const CLOSE: &str = "</context>";

/// The sources of the `<context>` blocks a message starts with, and the
/// text after them.
pub fn split_context(text: &str) -> (Vec<String>, &str) {
    let mut sources = Vec::new();
    let mut rest = text;
    while let Some(after) = rest.strip_prefix(OPEN) {
        let Some((source, body)) = after.split_once("\">\n") else {
            break;
        };
        if source.contains('"') || source.contains('\n') {
            break;
        }
        let end = format!("\n{CLOSE}\n\n");
        let Some(at) = body.find(&end) else {
            break;
        };
        sources.push(unescape_attr(source));
        rest = &body[at + end.len()..];
    }
    (sources, rest)
}

fn unescape_attr(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_blocks_are_split_and_their_sources_unescaped() {
        let text = "<context source=\"a &quot;b&quot; &lt;c&gt; &amp;lt;\">\nbody\n</context>\n\n\
                    <context source=\"e\">\nmore\n</context>\n\nhello";
        let (sources, rest) = split_context(text);
        assert_eq!(sources, ["a \"b\" <c> &lt;", "e"]);
        assert_eq!(rest, "hello");
    }

    #[test]
    fn a_malformed_context_block_is_left_as_typed() {
        for text in [
            "plain",
            "<context source=\"a\">\nbody",
            "<context source=\"a\nb\">\nbody\n</context>\n\nhi",
            "<context source=\"a\"b\">\nbody\n</context>\n\nhi",
            "<context source=\"a\">\nbody\n</context>\nhi",
        ] {
            assert_eq!(split_context(text), (Vec::new(), text), "{text:?}");
        }
        // A good block, then a bad one: the good one is split off.
        let text = "<context source=\"a\">\nx\n</context>\n\n<context source=\"b\">\ny";
        assert_eq!(
            split_context(text),
            (vec!["a".to_string()], "<context source=\"b\">\ny")
        );
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::{cases, text};
    use proptest::prelude::*;

    // As h7-core's `chips::with_context` writes a block.
    fn escape_attr(text: &str) -> String {
        text.replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    fn escape_close(body: &str) -> String {
        let mut out = String::new();
        let mut rest = body;
        while let Some(at) = rest.to_ascii_lowercase().find("</context") {
            out.push_str(&rest[..at]);
            out.push_str("&lt;");
            rest = &rest[at + 1..];
        }
        out.push_str(rest);
        out
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        fn splitting_never_panics_and_leaves_a_suffix(s in text()) {
            let (_, rest) = split_context(&s);
            prop_assert!(s.ends_with(rest));
        }

        #[test]
        fn splitting_any_string_never_panics(s in any::<String>()) {
            let (_, rest) = split_context(&s);
            prop_assert!(s.ends_with(rest));
        }

        // What `with_context` writes reads back as its sources and text.
        #[test]
        fn written_blocks_read_back(
            chips in prop::collection::vec(("[^\n]{0,12}|(&|\"|<|>|;|amp|quot|lt|gt){0,6}", text()), 0..4),
            typed in "[^<].{0,20}|",
        ) {
            let mut message = String::new();
            for (source, body) in &chips {
                message.push_str("<context source=\"");
                message.push_str(&escape_attr(source));
                message.push_str("\">\n");
                message.push_str(&escape_close(body));
                message.push_str("\n</context>\n\n");
            }
            message.push_str(&typed);
            let (sources, rest) = split_context(&message);
            let want: Vec<String> = chips.iter().map(|(s, _)| s.clone()).collect();
            prop_assert_eq!(sources, want);
            prop_assert_eq!(rest, typed.as_str());
        }
    }
}
