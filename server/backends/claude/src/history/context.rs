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
