//! Word wrapping of styled lines to a width.

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

/// Wraps `line` to `width` columns, at spaces where it can. The line's
/// own style is kept on every piece. Tabs become spaces and other control
/// characters are dropped, so nothing reaches the terminal as a command.
pub fn wrap(line: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    wrap_indented(line, width, 0)
}

/// Like [`wrap`], but when the line has a gutter (a first span followed by
/// more), the rows after the first are indented to line up after it.
pub fn wrap_hanging(line: &Line<'_>, width: usize) -> Vec<Line<'static>> {
    let hang = match &line.spans[..] {
        [gutter, _, ..] => gutter.width().min(width / 2),
        _ => 0,
    };
    wrap_indented(line, width, hang)
}

fn wrap_indented(line: &Line<'_>, width: usize, hang: usize) -> Vec<Line<'static>> {
    let width = width.max(1);
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|span| {
            span.content.chars().flat_map(move |c| {
                let c = match c {
                    '\t' => "    ",
                    c if c.is_control() => "",
                    _ => return vec![(c, span.style)],
                };
                c.chars().map(|c| (c, span.style)).collect()
            })
        })
        .collect();
    let mut rows = Vec::new();
    let mut start = 0;
    while start < cells.len() {
        let indent = if rows.is_empty() { 0 } else { hang };
        let width = width.saturating_sub(indent).max(1);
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
        let mut next = end;
        if end < cells.len() && cells[end].0 == ' ' {
            next = end + 1; // the row ends right before a space
        } else if end < cells.len()
            && let Some(space) = last_space.filter(|&s| s > start)
        {
            end = space + 1;
            next = end;
        }
        if end == start {
            end += 1; // a character wider than the width
            next = end;
        }
        let mut piece = row(&cells[start..end], line.style);
        if indent > 0 {
            piece.spans.insert(0, Span::raw(" ".repeat(indent)));
        }
        rows.push(piece);
        start = next;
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

    #[test]
    fn hanging_rows_line_up_after_the_gutter() {
        let line = Line::from(vec![Span::raw("• "), Span::raw("one two three")]);
        assert_eq!(texts(&wrap_hanging(&line, 9)), ["• one two", "  three"]);
        assert_eq!(texts(&wrap(&Line::raw("a\tb\x1b[0m"), 20)), ["a    b[0m"]);
    }
}
