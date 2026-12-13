//! Word wrapping of styled lines to a width.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Wraps `line` to `width` columns, at spaces where it can. The line's
/// own style is kept on every piece.
pub fn wrap(line: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|span| span.content.chars().map(move |c| (c, span.style)))
        .collect();
    let mut rows = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let mut used = 0;
        let mut end = start;
        let mut last_space = None;
        while end < cells.len() {
            let w = cells[end].0.width().unwrap_or(0);
            if used + w > width {
                break;
            }
            if cells[end].0 == ' ' {
                last_space = Some(end);
            }
            used += w;
            end += 1;
        }
        if end < cells.len()
            && let Some(space) = last_space.filter(|&s| s > start)
        {
            end = space + 1;
        }
        if end == start {
            end += 1; // a character wider than the width
        }
        rows.push(row(&cells[start..end], line.style));
        start = end;
    }
    if rows.is_empty() {
        rows.push(Line::default().style(line.style));
    }
    rows
}

fn row(cells: &[(char, Style)], style: Style) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut text = String::new();
    let mut current = cells.first().map(|c| c.1).unwrap_or_default();
    for &(c, s) in cells {
        if s != current {
            spans.push(Span::styled(std::mem::take(&mut text), current));
            current = s;
        }
        text.push(c);
    }
    spans.push(Span::styled(text, current));
    Line::from(spans).style(style)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(lines: &[Line<'_>]) -> Vec<String> {
        lines.iter().map(|l| l.to_string()).collect()
    }

    #[test]
    fn wraps_at_spaces_and_keeps_styles() {
        let bold = Style::new().bold();
        let line = Line::from(vec![Span::raw("hello "), Span::styled("big world", bold)]);
        let rows = wrap(&line, 10);
        assert_eq!(texts(&rows), ["hello big ", "world"]);
        assert_eq!(rows[1].spans[0].style, bold);
    }

    #[test]
    fn breaks_long_words_and_keeps_empty_lines() {
        assert_eq!(
            texts(&wrap(&Line::raw("abcdefgh"), 3)),
            ["abc", "def", "gh"]
        );
        assert_eq!(wrap(&Line::raw(""), 3).len(), 1);
    }
}
