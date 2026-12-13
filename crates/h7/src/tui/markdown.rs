//! A small Markdown renderer, one source line at a time so a streaming
//! answer can be shown as it comes: headings, lists, quotes, fenced code
//! with light highlighting, `code`, **bold** and *italic*. Anything else is
//! shown as written.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::theme::Theme;

/// The renderer's state between lines: inside a code fence or not.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Markdown {
    /// The fence's language while inside one.
    code: Option<String>,
}

impl Markdown {
    /// Renders one source line. `None` for lines that show nothing (fences).
    pub fn line(&mut self, raw: &str, theme: &Theme) -> Option<Line<'static>> {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            self.code = match self.code {
                Some(_) => None,
                None => Some(trimmed.trim_start_matches(['`', '~']).trim().to_lowercase()),
            };
            return None;
        }
        Some(match &self.code {
            Some(lang) => code_line(raw, lang, theme),
            None => block_line(raw, theme),
        })
    }
}

/// A whole text, rendered.
#[cfg(test)]
pub fn render(text: &str, theme: &Theme) -> Vec<Line<'static>> {
    let mut markdown = Markdown::default();
    text.lines()
        .filter_map(|line| markdown.line(line, theme))
        .collect()
}

fn block_line(raw: &str, theme: &Theme) -> Line<'static> {
    let trimmed = raw.trim_start();
    let indent = &raw[..raw.len() - trimmed.len()];
    if let Some(level) = heading_level(trimmed) {
        let text = trimmed[level..].trim();
        return Line::from(inline(text, theme.bold(), theme));
    }
    if let Some(rest) = trimmed.strip_prefix('>') {
        let quote = theme.dim().add_modifier(Modifier::ITALIC);
        let mut spans = vec![Span::styled("▌ ", theme.dim())];
        spans.extend(inline(rest.trim_start(), quote, theme));
        return Line::from(spans);
    }
    if let Some(marker) = list_marker(trimmed) {
        let mut spans = vec![
            Span::raw(indent.to_string()),
            Span::styled(marker.to_string(), theme.dim()),
        ];
        spans.extend(inline(&trimmed[marker.len()..], Style::new(), theme));
        return Line::from(spans);
    }
    let mut spans = vec![Span::raw(indent.to_string())];
    spans.extend(inline(trimmed, Style::new(), theme));
    Line::from(spans)
}

fn heading_level(line: &str) -> Option<usize> {
    let level = line.chars().take_while(|&c| c == '#').count();
    (1..=6)
        .contains(&level)
        .then_some(level)
        .filter(|&l| line[l..].starts_with(' '))
}

/// `- `, `* `, `+ ` or `12. ` at the start of a line.
fn list_marker(line: &str) -> Option<&str> {
    if ["- ", "* ", "+ "].iter().any(|m| line.starts_with(m)) {
        return Some(&line[..2]);
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    (digits > 0 && line[digits..].starts_with(". ")).then(|| &line[..digits + 2])
}

/// Inline `code`, **bold** and *italic* on top of `base`.
fn inline(text: &str, base: Style, theme: &Theme) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let next = ["`", "**", "*"]
            .iter()
            .filter_map(|m| rest.find(m).map(|at| (at, *m)))
            .min_by_key(|&(at, m)| (at, usize::MAX - m.len()));
        let Some((at, marker)) = next else { break };
        let after = &rest[at + marker.len()..];
        let Some(end) = after.find(marker).filter(|&e| e > 0) else {
            spans.push(Span::styled(rest[..at + marker.len()].to_string(), base));
            rest = after;
            continue;
        };
        if at > 0 {
            spans.push(Span::styled(rest[..at].to_string(), base));
        }
        let inner = after[..end].to_string();
        let style = match marker {
            "`" => base.fg(theme.code),
            "**" => base.add_modifier(Modifier::BOLD),
            _ => base.add_modifier(Modifier::ITALIC),
        };
        spans.push(Span::styled(inner, style));
        rest = &after[end + marker.len()..];
    }
    if !rest.is_empty() {
        spans.push(Span::styled(rest.to_string(), base));
    }
    spans
}

const KEYWORDS: &[&str] = &[
    "as",
    "async",
    "await",
    "break",
    "case",
    "catch",
    "class",
    "const",
    "continue",
    "def",
    "do",
    "elif",
    "else",
    "enum",
    "export",
    "extends",
    "false",
    "fi",
    "fn",
    "for",
    "from",
    "func",
    "function",
    "if",
    "impl",
    "import",
    "in",
    "interface",
    "let",
    "local",
    "loop",
    "match",
    "mod",
    "mut",
    "new",
    "nil",
    "None",
    "null",
    "pub",
    "return",
    "self",
    "Self",
    "static",
    "struct",
    "super",
    "switch",
    "then",
    "this",
    "throw",
    "trait",
    "true",
    "True",
    "False",
    "try",
    "type",
    "use",
    "var",
    "where",
    "while",
    "with",
    "yield",
];

/// One line of a fenced block, lightly highlighted: comments, strings and
/// keywords; `+`/`-` lines of a diff.
fn code_line(raw: &str, lang: &str, theme: &Theme) -> Line<'static> {
    let comment = theme.dim().add_modifier(Modifier::ITALIC);
    if lang == "diff" {
        let style = match raw.chars().next() {
            Some('+') => Style::new().fg(theme.added),
            Some('-') => Style::new().fg(theme.removed),
            Some('@') => theme.dim(),
            _ => Style::new(),
        };
        return Line::from(vec![Span::raw("  "), Span::styled(raw.to_string(), style)]);
    }
    let hash_comments = matches!(
        lang,
        "sh" | "bash"
            | "zsh"
            | "shell"
            | "console"
            | "python"
            | "py"
            | "ruby"
            | "rb"
            | "yaml"
            | "yml"
            | "toml"
            | "powershell"
            | "ps1"
            | "pwsh"
            | "r"
            | "perl"
            | "make"
            | "makefile"
            | "dockerfile"
            | "nix"
            | "conf"
            | "ini"
    );
    let dash_comments = matches!(lang, "lua" | "luau" | "sql" | "haskell" | "hs");
    let mut spans = vec![Span::raw("  ")];
    let chars: Vec<char> = raw.chars().collect();
    let mut word = String::new();
    let flush = |word: &mut String, spans: &mut Vec<Span<'static>>| {
        if word.is_empty() {
            return;
        }
        let style = if KEYWORDS.contains(&word.as_str()) {
            Style::new().fg(theme.keyword)
        } else {
            Style::new()
        };
        spans.push(Span::styled(std::mem::take(word), style));
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let rest: String = chars[i..].iter().collect();
        let starts_comment = rest.starts_with("//")
            || (hash_comments && c == '#')
            || (dash_comments && rest.starts_with("--"));
        if starts_comment {
            flush(&mut word, &mut spans);
            spans.push(Span::styled(rest, comment));
            break;
        }
        if c == '"' || (c == '\'' && lang != "rust" && lang != "rs") || c == '`' {
            flush(&mut word, &mut spans);
            let end = chars[i + 1..]
                .iter()
                .position(|&d| d == c)
                .map_or(chars.len(), |p| i + 1 + p + 1);
            let text: String = chars[i..end].iter().collect();
            spans.push(Span::styled(text, Style::new().fg(theme.string)));
            i = end;
            continue;
        }
        if c.is_alphanumeric() || c == '_' {
            word.push(c);
        } else {
            flush(&mut word, &mut spans);
            spans.push(Span::raw(c.to_string()));
        }
        i += 1;
    }
    flush(&mut word, &mut spans);
    merge(spans)
}

/// Joins neighbouring spans of the same style.
fn merge(spans: Vec<Span<'static>>) -> Line<'static> {
    let mut merged: Vec<Span<'static>> = Vec::new();
    for span in spans {
        match merged.last_mut() {
            Some(last) if last.style == span.style => {
                last.content = format!("{}{}", last.content, span.content).into()
            }
            _ => merged.push(span),
        }
    }
    Line::from(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn blocks_render_with_markers_replaced() {
        let lines = render(
            "# Title\n- one\n2. two\n> quoted\n```rust\nlet x = 1;\n```\nplain",
            &Theme::DARK,
        );
        assert_eq!(
            texts(&lines),
            [
                "Title",
                "- one",
                "2. two",
                "▌ quoted",
                "  let x = 1;",
                "plain"
            ]
        );
    }

    #[test]
    fn inline_code_bold_and_italic_are_styled() {
        let spans = inline("a `b` **c** *d* e*", Style::new(), &Theme::DARK);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "a b c d e*");
        assert_eq!(spans[1].style.fg, Some(Theme::DARK.code));
        assert!(spans[3].style.add_modifier.contains(Modifier::BOLD));
        assert!(spans[5].style.add_modifier.contains(Modifier::ITALIC));
    }

    #[test]
    fn code_is_lightly_highlighted() {
        let theme = Theme::DARK;
        let line = code_line(r#"let s = "hi"; // note"#, "rust", &theme);
        let styled: Vec<(String, Option<_>)> = line
            .spans
            .iter()
            .map(|s| (s.content.to_string(), s.style.fg))
            .collect();
        assert_eq!(styled[1], ("let".into(), Some(theme.keyword)));
        assert!(styled.contains(&("\"hi\"".into(), Some(theme.string))));
        assert_eq!(styled.last().unwrap().0, "// note");
        let diff = code_line("+added", "diff", &theme);
        assert_eq!(diff.spans[1].style.fg, Some(theme.added));
    }

    #[test]
    fn the_fence_state_carries_across_lines() {
        let mut md = Markdown::default();
        assert_eq!(md.line("```", &Theme::DARK), None);
        let code = md.line("# not a heading", &Theme::DARK).unwrap();
        assert_eq!(code.to_string(), "  # not a heading");
        assert_eq!(md.line("```", &Theme::DARK), None);
        let heading = md.line("# heading", &Theme::DARK).unwrap();
        assert_eq!(heading.to_string(), "heading");
    }
}
