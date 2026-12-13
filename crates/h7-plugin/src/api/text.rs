//! `h7.text.html_to_text` (GAP-12 of the v1 plugins design): a page as readable text, natively.
//! Headings, lists, quotes, tables and code survive as light Markdown (`<pre>` fenced with ```);
//! scripts, styles and a page's chrome (navigation, footers, forms, buttons) go.
//! Pure Rust (html2text over html5ever), no network, no grant: it only transforms a string.
//! The work runs on a blocking thread, so a large page never holds up the plugin's thread.

use std::rc::Rc;

use html2text::render::{TaggedLine, TextDecorator};
use mlua::{Lua, Table, Value};

use super::{ApiContext, host_async_reply};
use crate::error::{ErrorCode, HostError};
use crate::limits::{TEXT_HTML_MAX_BYTES, TEXT_MAX_WIDTH, TEXT_MIN_WIDTH};

pub(crate) const FEATURES: &[&str] = &["text"];

/// What `html_to_text` returns: the text and the page's `<title>`, if it has one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HtmlText {
    pub text: String,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HtmlOptions {
    /// Lines are wrapped at this many columns; `None`: never wrapped.
    pub width: Option<usize>,
    /// Links as `[text](url)`; `false`: their text only.
    pub links: bool,
}

impl Default for HtmlOptions {
    fn default() -> Self {
        Self {
            width: None,
            links: true,
        }
    }
}

/// The width used when lines are not wrapped: wide enough that no paragraph is.
const NO_WRAP: usize = 1_000_000;

/// What a page's chrome is: never part of what it says.
const HIDDEN: &str = "nav, footer, aside, button, form, noscript, svg, iframe, template, dialog \
                      { display: none }";

pub(crate) fn html_to_text(html: &[u8], opts: HtmlOptions) -> Result<HtmlText, HostError> {
    if html.len() > TEXT_HTML_MAX_BYTES {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("h7.text.html_to_text: the HTML is larger than {TEXT_HTML_MAX_BYTES} bytes"),
        ));
    }
    let failed = |error: html2text::Error| {
        HostError::invalid_argument(format!("h7.text.html_to_text: {error}"))
    };
    let width = opts.width.unwrap_or(NO_WRAP);
    let lines = html2text::config::with_decorator(Markdown::new(opts.links))
        .add_agent_css(HIDDEN)
        .map_err(failed)?
        .link_footnotes(false)
        .no_link_wrapping()
        .no_table_borders()
        .allow_width_overflow()
        .lines_from_read(html, width)
        .map_err(failed)?;
    let lines: Vec<(String, bool)> = lines
        .iter()
        .map(|line| {
            let mut text = String::new();
            let mut pre = false;
            for part in line.tagged_strings() {
                text.push_str(&part.s);
                pre |= part.tag.iter().any(|preformatted| *preformatted);
            }
            (text, pre)
        })
        .collect();
    Ok(HtmlText {
        text: tidy(&lines),
        title: title(html),
    })
}

/// Lines without trailing spaces, at most one blank line in a row, none at the ends;
/// preformatted runs fenced with ``` and kept as they are, blank lines included.
fn tidy(lines: &[(String, bool)]) -> String {
    let mut out = String::new();
    let mut blank = 0;
    let mut in_code = false;
    for (i, (line, pre)) in lines.iter().enumerate() {
        let line = line.trim_end();
        // A blank line between two preformatted ones is part of the block.
        let pre = *pre
            || (in_code
                && line.is_empty()
                && lines[i + 1..]
                    .iter()
                    .find(|(l, _)| !l.trim().is_empty())
                    .is_some_and(|(_, p)| *p));
        if in_code && !pre {
            out.push_str("\n```");
            in_code = false;
        }
        if pre {
            if !in_code {
                if !out.is_empty() {
                    out.push_str("\n\n");
                }
                out.push_str("```");
                in_code = true;
                blank = 0;
            }
            out.push('\n');
            out.push_str(line);
            continue;
        }
        if line.is_empty() {
            blank += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blank > 0 || out.ends_with("```") {
                "\n\n"
            } else {
                "\n"
            });
        }
        blank = 0;
        out.push_str(line);
    }
    if in_code {
        out.push_str("\n```");
    }
    out
}

/// The text of the first `<title>`, entities decoded and spaces collapsed.
fn title(html: &[u8]) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = find(&lower, b"<title", 0)?;
    let open_end = start + find(&lower[start..], b">", 0)? + 1;
    let close = open_end + find(&lower[open_end..], b"</title", 0)?;
    let inner = String::from_utf8_lossy(&html[open_end..close]);
    // The title is text, not markup: escape it and let the parser decode its entities.
    let escaped = inner.replace('<', "&lt;").replace('>', "&gt;");
    let decoded = html2text::config::with_decorator(Markdown::new(false))
        .allow_width_overflow()
        .string_from_read(format!("<p>{escaped}</p>").as_bytes(), NO_WRAP)
        .ok()?;
    let title = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    (!title.is_empty()).then_some(title)
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|at| at + from)
}

/// Light Markdown: `[text](url)` links (or just their text), `**strong**`, `*em*`, `` `code` ``,
/// `#` headings, `>` quotes, `-` and `1.` list items.
#[derive(Clone, Debug)]
struct Markdown {
    links: bool,
    /// The URLs of the links open now, innermost last: the end of a link needs its URL.
    open: Vec<String>,
}

impl Markdown {
    fn new(links: bool) -> Self {
        Self {
            links,
            open: Vec::new(),
        }
    }

    fn keeps(url: &str) -> bool {
        !url.is_empty() && !url.starts_with('#') && !url.starts_with("javascript:")
    }
}

/// The annotation is whether the text is preformatted (from `<pre>`).
impl TextDecorator for Markdown {
    type Annotation = bool;

    fn decorate_link_start(&mut self, url: &str) -> (String, bool) {
        self.open.push(url.to_owned());
        let shown = self.links && Self::keeps(url);
        (if shown { "[".into() } else { String::new() }, false)
    }

    fn decorate_link_end(&mut self) -> String {
        match self.open.pop() {
            Some(url) if self.links && Self::keeps(&url) => format!("]({url})"),
            _ => String::new(),
        }
    }

    fn decorate_em_start(&self) -> (String, bool) {
        ("*".into(), false)
    }

    fn decorate_em_end(&self) -> String {
        "*".into()
    }

    fn decorate_strong_start(&self) -> (String, bool) {
        ("**".into(), false)
    }

    fn decorate_strong_end(&self) -> String {
        "**".into()
    }

    fn decorate_strikeout_start(&self) -> (String, bool) {
        ("~~".into(), false)
    }

    fn decorate_strikeout_end(&self) -> String {
        "~~".into()
    }

    fn decorate_code_start(&self) -> (String, bool) {
        ("`".into(), false)
    }

    fn decorate_code_end(&self) -> String {
        "`".into()
    }

    fn decorate_preformat_first(&self) -> bool {
        true
    }

    fn decorate_preformat_cont(&self) -> bool {
        true
    }

    fn decorate_image(&mut self, _src: &str, title: &str) -> (String, bool) {
        let shown = if title.is_empty() {
            String::new()
        } else {
            format!("[image: {title}]")
        };
        (shown, false)
    }

    fn header_prefix(&self, level: usize) -> String {
        "#".repeat(level) + " "
    }

    fn quote_prefix(&self) -> String {
        "> ".into()
    }

    fn unordered_item_prefix(&self) -> String {
        "- ".into()
    }

    fn ordered_item_prefix(&self, i: i64) -> String {
        format!("{i}. ")
    }

    fn make_subblock_decorator(&self) -> Self {
        Self::new(self.links)
    }

    fn finalise(&mut self, _urls: Vec<String>) -> Vec<TaggedLine<bool>> {
        Vec::new()
    }
}

fn options(value: &Value) -> Result<HtmlOptions, HostError> {
    let mut opts = HtmlOptions::default();
    let table = match value {
        Value::Nil => return Ok(opts),
        Value::Table(table) => table,
        other => {
            return Err(HostError::invalid_argument(format!(
                "h7.text.html_to_text: the options must be a table, got {}",
                other.type_name()
            )));
        }
    };
    match table.raw_get::<Value>("width") {
        Ok(Value::Nil) => {}
        Ok(Value::Integer(n)) if (TEXT_MIN_WIDTH as i64..=TEXT_MAX_WIDTH as i64).contains(&n) => {
            // In range, so it fits a usize.
            opts.width = usize::try_from(n).ok();
        }
        Ok(Value::Number(n))
            if n.fract() == 0.0 && (TEXT_MIN_WIDTH as f64..=TEXT_MAX_WIDTH as f64).contains(&n) =>
        {
            // A whole number in range: the cast is exact.
            opts.width = Some(n as usize);
        }
        _ => {
            return Err(HostError::invalid_argument(format!(
                "h7.text.html_to_text: width must be a whole number from {TEXT_MIN_WIDTH} to {TEXT_MAX_WIDTH}"
            )));
        }
    }
    match table.raw_get::<Value>("links") {
        Ok(Value::Nil) => {}
        Ok(Value::Boolean(links)) => opts.links = links,
        _ => {
            return Err(HostError::invalid_argument(
                "h7.text.html_to_text: links must be a boolean",
            ));
        }
    }
    Ok(opts)
}

pub(super) fn install(lua: &Lua, raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    raw.set(
        "text_html_to_text",
        host_async_reply(lua, move |_lua, (html, opts): (Value, Value)| {
            let prepared = match (&html, options(&opts)) {
                (Value::String(html), Ok(opts)) => Ok((html.as_bytes().to_vec(), opts)),
                (Value::String(_), Err(error)) => Err(error),
                (other, _) => Err(HostError::invalid_argument(format!(
                    "h7.text.html_to_text: the HTML must be a string, got {}",
                    other.type_name()
                ))),
            };
            async move {
                let (html, opts) = prepared?;
                let page = tokio::task::spawn_blocking(move || html_to_text(&html, opts))
                    .await
                    .map_err(|error| HostError::new(ErrorCode::Internal, error.to_string()))??;
                // The glue makes `{ text, title }` of the two values.
                Ok((page.text, page.title))
            }
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_util::{TestState, on_plugin_thread};
    use std::time::Duration;

    fn convert(html: &str) -> HtmlText {
        html_to_text(html.as_bytes(), HtmlOptions::default()).unwrap()
    }

    #[test]
    fn a_page_becomes_light_markdown() {
        let page = convert(
            r##"<html><head><title> Tom &amp; Jerry </title><style>p { color: red }</style>
            <script>alert("x")</script></head><body>
            <h1>Intro</h1><p>Some <b>bold</b>, <em>soft</em> and <code>code</code>
            with <a href="https://example.com/a">a link</a> and <a href="#top">an anchor</a>.</p>
            <ul><li>one</li><li>two</li></ul><ol><li>first</li></ol>
            <nav><a href="/home">Home</a> | <a href="/about">About</a></nav>
            <table><tr><th>Name</th><th>Size</th></tr><tr><td>alpha</td><td>12</td></tr></table>
            <blockquote>quoted</blockquote><pre>let x = 1;

let y = 2;</pre><p>after</p><footer>Copyright</footer><button>Accept</button></body></html>"##,
        );
        assert_eq!(page.title.as_deref(), Some("Tom & Jerry"));
        let text = page.text;
        assert!(text.starts_with("# Intro\n\n"), "{text}");
        assert!(
            text.contains("Some **bold**, *soft* and `code` with [a link](https://example.com/a) and an anchor."),
            "{text}"
        );
        assert!(text.contains("- one\n- two"), "{text}");
        assert!(text.contains("1. first"), "{text}");
        assert!(text.contains("> quoted"), "{text}");
        assert!(
            text.contains("```\nlet x = 1;\n\nlet y = 2;\n```\n\nafter"),
            "{text}"
        );
        assert!(
            text.contains("Name") && text.contains("alpha") && text.contains("12"),
            "{text}"
        );
        assert!(!text.contains('─') && !text.contains('│'), "{text}");
        for chrome in ["Home", "About", "Copyright", "Accept"] {
            assert!(!text.contains(chrome), "{chrome}: {text}");
        }
        assert!(!text.contains("alert") && !text.contains("color"), "{text}");
        assert!(!text.contains("\n\n\n"), "{text}");
    }

    #[test]
    fn links_can_be_dropped_and_lines_wrapped() {
        let html = r#"<p><a href="https://example.com">docs</a> are words words words words words words</p>"#;
        let opts = HtmlOptions {
            width: Some(20),
            links: false,
        };
        let page = html_to_text(html.as_bytes(), opts).unwrap();
        assert!(!page.text.contains("example.com"), "{}", page.text);
        assert!(
            page.text.lines().all(|l| l.chars().count() <= 20),
            "{}",
            page.text
        );
        assert!(page.text.starts_with("docs are"), "{}", page.text);
        assert_eq!(page.title, None);
    }

    #[test]
    fn a_page_too_large_is_refused() {
        let html = vec![b'a'; TEXT_HTML_MAX_BYTES + 1];
        let error = html_to_text(&html, HtmlOptions::default()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Limit);
    }

    #[test]
    fn plugins_call_it_through_h7_text() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"
                    local page = h7.text.html_to_text("<title>T</title><h2>Hi</h2><p>there</p>")
                    local wrapped = h7.text.html_to_text("<p>a b c d e f g h i j k l m n o p q r s t u v w x y z</p>", { width = 20, links = false })
                    local ok, e = pcall(h7.text.html_to_text, 42)
                    local ok2, e2 = pcall(h7.text.html_to_text, "<p>x</p>", { width = 3 })
                    return page.title .. "|" .. page.text .. "|" .. tostring(#wrapped.text > 20 and string.find(wrapped.text, "\n") ~= nil)
                        .. "|" .. e.code .. "|" .. e2.code .. "|" .. tostring(h7.has("text"))"#,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            assert_eq!(
                out.into_iter().next().unwrap().to_string().unwrap(),
                "T|## Hi\n\nthere|true|invalid_argument|invalid_argument|true"
            );
        });
    }
}
