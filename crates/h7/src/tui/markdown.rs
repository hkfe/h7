//! A small Markdown renderer: headings, lists, quotes, code blocks,
//! `code`, **bold** and *italic*. Anything else is shown as written.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::theme::Theme;

pub fn render(text: &str, theme: &Theme) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw in text.lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            if in_code {
                let lang = trimmed.trim_start_matches('`').trim();
                lines.push(Line::styled(format!("  ┌ {lang}"), theme.dim()));
            } else {
                lines.push(Line::styled("  └", theme.dim()));
            }
            continue;
        }
        if in_code {
            lines.push(Line::from(vec![
                Span::styled("  │ ", theme.dim()),
                Span::styled(raw.to_string(), Style::new().fg(theme.code)),
            ]));
            continue;
        }
        lines.push(block_line(raw, theme));
    }
    lines
}

fn block_line(raw: &str, theme: &Theme) -> Line<'static> {
    let trimmed = raw.trim_start();
    let indent = &raw[..raw.len() - trimmed.len()];
    if let Some(level) = heading_level(trimmed) {
        let text = trimmed[level..].trim();
        let style = theme.accent().add_modifier(Modifier::BOLD);
        return Line::from(inline(text, style, theme));
    }
    if let Some(rest) = trimmed.strip_prefix("> ") {
        let mut spans = vec![Span::styled("▎ ", theme.dim())];
        spans.extend(inline(rest, theme.dim(), theme));
        return Line::from(spans);
    }
    for bullet in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(bullet) {
            let mut spans = vec![Span::raw(format!("{indent}• "))];
            spans.extend(inline(rest, Style::new(), theme));
            return Line::from(spans);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn blocks_render_with_markers_replaced() {
        let lines = render(
            "# Title\n- one\n> quoted\n```rust\nlet x = 1;\n```\nplain",
            &Theme::DARK,
        );
        assert_eq!(
            texts(&lines),
            [
                "Title",
                "• one",
                "▎ quoted",
                "  ┌ rust",
                "  │ let x = 1;",
                "  └",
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
}
